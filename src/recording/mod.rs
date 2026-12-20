use crate::audio::{AudioSession, SharedAudioControls};
use crate::capture::{find_display, DisplayCapture, OptimusFrameBridge};
use crate::encoder::{create_nvidia_d3d11_device, EncoderConfig, NvencEncoder};
use crate::error::{FrameVaultError, Result};
use crate::performance::{HighResTimerGuard, PerfCounters, QpcClock};
use crate::settings::AppSettings;
use crate::storage::{
    create_muxer, ensure_disk_space, generate_capture_filename, AudioPacket, MuxConfig, VideoPacket,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub path: PathBuf,
    pub duration_sec: u64,
    pub bytes_written: u64,
    pub captured_frames: u64,
    pub dropped_frames: u64,
}

/// Active manual full-display recording session.
pub struct RecordingSession {
    stop_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<Result<RecordingResult>>>,
    pub output_path: PathBuf,
    pub started_at: Instant,
    pub counters: Arc<PerfCounters>,
}

impl RecordingSession {
    pub fn start(settings: &AppSettings, audio_controls: Arc<SharedAudioControls>) -> Result<Self> {
        let out_dir = PathBuf::from(&settings.recording.save_path);
        std::fs::create_dir_all(&out_dir)?;
        let est_min_mb = settings.estimated_recording_mb_per_min().max(50);
        ensure_disk_space(&out_dir, est_min_mb)?;

        let ext = settings.recording.format.extension();
        let filename = generate_capture_filename("FrameVault_Rec", ext);
        let output_path = out_dir.join(filename);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let pause_flag = Arc::new(AtomicBool::new(false));
        let counters = PerfCounters::new();

        let sf = Arc::clone(&stop_flag);
        let pf = Arc::clone(&pause_flag);
        let ctr = Arc::clone(&counters);
        let cfg = settings.clone();
        let path_clone = output_path.clone();

        let join = thread::Builder::new()
            .name("fv-recording".into())
            .spawn(move || run_recording_loop(cfg, path_clone, audio_controls, sf, pf, ctr))?;

        Ok(Self {
            stop_flag,
            pause_flag,
            join: Some(join),
            output_path,
            started_at: Instant::now(),
            counters,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause_flag.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.pause_flag.load(Ordering::Relaxed)
    }

    pub fn elapsed_sec(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn stop(mut self) -> Result<RecordingResult> {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            match j.join() {
                Ok(r) => r,
                Err(_) => Err(FrameVaultError::RecordingState(
                    "Recording thread panicked".into(),
                )),
            }
        } else {
            Err(FrameVaultError::RecordingState(
                "Recording already stopped".into(),
            ))
        }
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run_recording_loop(
    settings: AppSettings,
    output_path: PathBuf,
    audio_controls: Arc<SharedAudioControls>,
    stop_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    counters: Arc<PerfCounters>,
) -> Result<RecordingResult> {
    let disp = find_display(&settings.selected_display)?;
    let (nv_device, nv_context, nv_name, nv_luid, _vram) = create_nvidia_d3d11_device()?;
    info!(
        monitor = %disp.device_name,
        nv_gpu = %nv_name,
        optimus = !disp.is_nvidia_owned,
        "Starting manual recording"
    );

    let mut capture = DisplayCapture::open(disp.clone())?;
    let in_w = capture.width();
    let in_h = capture.height();

    let (out_w, out_h) = settings.recording.resolution.resolve(
        in_w,
        in_h,
        settings.recording.custom_width,
        settings.recording.custom_height,
    );
    let target_fps = settings
        .recording
        .fps
        .resolve(settings.recording.custom_fps);
    let frame_interval_us = 1_000_000u64 / u64::from(target_fps.max(1));

    let mut bridge = OptimusFrameBridge::new(
        capture.display.adapter_luid,
        nv_luid,
        capture.device().clone(),
        capture.context().clone(),
        nv_device.clone(),
        nv_context.clone(),
        in_w,
        in_h,
    )?;

    let mut encoder = NvencEncoder::new(
        &nv_device,
        &nv_context,
        EncoderConfig {
            codec: settings.recording.codec,
            preset: settings.recording.preset,
            input_width: in_w,
            input_height: in_h,
            width: out_w,
            height: out_h,
            fps: target_fps,
            bitrate_mbps: settings.recording.bitrate_mbps,
            gop_seconds: 2,
        },
    )?;

    let clock = QpcClock::new();
    let (audio_tx, audio_rx) = crossbeam_channel::bounded::<AudioPacket>(512);
    let audio_session = AudioSession::start(
        &settings.audio,
        audio_controls,
        settings.recording.include_system_audio,
        settings.recording.include_microphone,
        settings.recording.audio_track_mode,
        settings.recording.audio_bitrate_kbps,
        clock,
        audio_tx,
    )?;

    let mut muxer = create_muxer(
        &output_path,
        MuxConfig {
            format: settings.recording.format,
            codec: settings.recording.codec,
            width: out_w,
            height: out_h,
            fps_num: target_fps,
            fps_den: 1,
            video_codec_config: encoder.sequence_params().to_vec(),
            audio_tracks: audio_session.track_configs.clone(),
        },
    )?;

    let _timer_guard = HighResTimerGuard::acquire();
    let start = Instant::now();
    let mut next_frame_us = 0u64;
    let mut last_tex_opt = None;
    let mut frame_dirty = false;
    let mut have_encoded_once = false;
    let mut total_bytes = 0u64;
    let mut need_idr = true;

    while !stop_flag.load(Ordering::Relaxed) {
        // Drain queued audio packets non-blockingly.
        while let Ok(pkt) = audio_rx.try_recv() {
            if !pause_flag.load(Ordering::Relaxed) {
                total_bytes += pkt.data.len() as u64;
                let _ = muxer.write_audio(&pkt);
            }
        }

        if pause_flag.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(16));
            next_frame_us = clock.elapsed_us();
            need_idr = true;
            continue;
        }

        let now_us = clock.elapsed_us();
        if now_us < next_frame_us {
            let rem_us = next_frame_us - now_us;
            let wait_ms = (rem_us / 1000).clamp(1, 8) as u32;
            match capture.acquire_frame(wait_ms) {
                Ok(Some(tex)) => {
                    last_tex_opt = Some(tex);
                    frame_dirty = true;
                }
                Ok(None) => {}
                Err(e) if e.is_recoverable_capture_error() => {
                    warn!("Recoverable capture error: {e}; attempting recovery");
                    let _ = capture.recover();
                    last_tex_opt = None;
                    frame_dirty = false;
                    thread::sleep(Duration::from_millis(120));
                    continue;
                }
                Err(e) => {
                    warn!("Capture error: {e}");
                    break;
                }
            }
            continue;
        }

        // Advance frame pacing target.
        next_frame_us = if now_us - next_frame_us > frame_interval_us * 2 {
            let missed = ((now_us - next_frame_us) / frame_interval_us).saturating_sub(1);
            counters.dropped_frames.fetch_add(missed, Ordering::Relaxed);
            now_us + frame_interval_us
        } else {
            next_frame_us + frame_interval_us
        };

        // Acquire latest frame if available.
        match capture.acquire_frame(0) {
            Ok(Some(tex)) => {
                last_tex_opt = Some(tex);
                frame_dirty = true;
            }
            Ok(None) => {}
            Err(e) if e.is_recoverable_capture_error() => {
                warn!("Recoverable capture error: {e}; recovering");
                let _ = capture.recover();
                last_tex_opt = None;
                frame_dirty = false;
                continue;
            }
            Err(_) => {}
        }

        let nv_tex_opt = if frame_dirty || !have_encoded_once {
            if let Some(ref tex) = last_tex_opt {
                match bridge.transfer(tex) {
                    Ok(nv_tex) => {
                        frame_dirty = false;
                        Some(nv_tex)
                    }
                    Err(e) => {
                        warn!("Frame bridge transfer error: {e}");
                        counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
            } else {
                continue;
            }
        } else {
            // Static desktop frame: reuse previously converted NV12 surface on the NVIDIA GPU.
            None
        };

        counters.captured_frames.fetch_add(1, Ordering::Relaxed);
        let pts_100ns = clock.elapsed_100ns();
        match encoder.encode_frame_opt(nv_tex_opt, pts_100ns, need_idr) {
            Ok(Some(pkt)) => {
                have_encoded_once = true;
                need_idr = false;
                counters.encoded_frames.fetch_add(1, Ordering::Relaxed);
                total_bytes += pkt.data.len() as u64;
                counters.bytes_written.store(total_bytes, Ordering::Relaxed);
                if let Err(e) = muxer.write_video(&VideoPacket {
                    data: pkt.data,
                    pts_100ns: pkt.pts_100ns,
                    dts_100ns: pkt.pts_100ns,
                    is_keyframe: pkt.is_keyframe,
                }) {
                    warn!("Mux write failed: {e}");
                    break;
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!("NVENC encode error: {e}");
                break;
            }
        }
    }

    // Drain any remaining audio packets.
    while let Ok(pkt) = audio_rx.try_recv() {
        let _ = muxer.write_audio(&pkt);
    }
    audio_session.stop();
    let final_bytes = muxer.finalize()?;

    Ok(RecordingResult {
        path: output_path,
        duration_sec: start.elapsed().as_secs(),
        bytes_written: final_bytes,
        captured_frames: counters.captured_frames.load(Ordering::Relaxed),
        dropped_frames: counters.dropped_frames.load(Ordering::Relaxed),
    })
}
