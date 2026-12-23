use crate::audio::{AudioSession, SharedAudioControls};
use crate::capture::{
    display::luid_eq, find_display, probe_cross_adapter_shared, DisplayCapture, OptimusFrameBridge,
    OptimusReadbackStage, OptimusUploadStage,
};
use crate::encoder::{create_nvidia_d3d11_device, EncoderConfig, NvencEncoder};
use crate::error::{FrameVaultError, Result};
use crate::performance::{FramePacer, HighResTimerGuard, PaceWait, PerfCounters, QpcClock};
use crate::settings::AppSettings;
use crate::storage::{
    create_muxer, ensure_disk_space, generate_capture_filename, AudioPacket, MuxConfig, VideoPacket,
};
use crossbeam_channel::bounded;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{info, warn};

fn recover_recording_readback(
    capture: &mut DisplayCapture,
    readback: &mut OptimusReadbackStage,
    expected_w: u32,
    expected_h: u32,
    stop_flag: &AtomicBool,
) -> bool {
    let result = capture.recover().and_then(|()| {
        if capture.width() != expected_w || capture.height() != expected_h {
            warn!(
                expected_w,
                expected_h,
                width = capture.width(),
                height = capture.height(),
                "Capture dimensions changed during recovery"
            );
        }
        OptimusReadbackStage::new(
            capture.device().clone(),
            capture.context().clone(),
            capture.width(),
            capture.height(),
        )
    });
    match result {
        Ok(stage) => {
            *readback = stage;
            true
        }
        Err(e) => {
            warn!("Capture/readback recovery failed; retrying: {e}");
            if !stop_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(250));
            }
            false
        }
    }
}

fn recover_recording_bridge(
    capture: &mut DisplayCapture,
    bridge: &mut OptimusFrameBridge,
    nv_luid: windows::Win32::Foundation::LUID,
    nv_device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    nv_context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    expected_w: u32,
    expected_h: u32,
    stop_flag: &AtomicBool,
) -> bool {
    let result = capture.recover().and_then(|()| {
        if capture.width() != expected_w || capture.height() != expected_h {
            warn!(
                expected_w,
                expected_h,
                width = capture.width(),
                height = capture.height(),
                "Capture dimensions changed during recovery"
            );
        }
        OptimusFrameBridge::new(
            capture.display.adapter_luid,
            nv_luid,
            capture.device().clone(),
            capture.context().clone(),
            nv_device.clone(),
            nv_context.clone(),
            capture.width(),
            capture.height(),
        )
    });
    match result {
        Ok(new_bridge) => {
            *bridge = new_bridge;
            true
        }
        Err(e) => {
            warn!("Capture/bridge recovery failed; retrying: {e}");
            if !stop_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(250));
            }
            false
        }
    }
}

const OPTIMUS_POOL_SIZE: usize = 3;
const OPTIMUS_QUEUE_CAP: usize = 2;

enum PipelinedFrame {
    Pixels {
        data: Vec<u8>,
        pts_100ns: u64,
        captured_us: u64,
    },
    Static {
        pts_100ns: u64,
        captured_us: u64,
    },
}

#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub path: PathBuf,
    pub duration_sec: u64,
    pub bytes_written: u64,
    pub captured_frames: u64,
    pub dropped_frames: u64,
    pub duplicated_frames: u64,
    pub avg_latency_ms: f64,
    pub max_latency_ms: f64,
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
    let same_adapter = luid_eq(disp.adapter_luid, nv_luid);
    info!(
        monitor = %disp.device_name,
        nv_gpu = %nv_name,
        optimus = !same_adapter,
        "Starting manual recording"
    );

    let capture = DisplayCapture::open(disp.clone())?;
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
    let (audio_tx, audio_rx) = bounded::<AudioPacket>(512);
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
    let mut total_bytes = 0u64;
    let mut need_idr = true;

    if same_adapter {
        // Direct GPU zero-copy path (single thread, lowest possible overhead).
        let mut capture = capture;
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
        let mut pacer = FramePacer::new(target_fps, clock.elapsed_100ns());
        let mut last_tex_opt = None;
        let mut frame_dirty = false;
        let mut have_encoded_once = false;

        while !stop_flag.load(Ordering::Relaxed) {
            while let Ok(pkt) = audio_rx.try_recv() {
                if !pause_flag.load(Ordering::Relaxed) {
                    total_bytes += pkt.data.len() as u64;
                    let _ = muxer.write_audio(&pkt);
                }
            }
            if pause_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(16));
                pacer.reset(clock.elapsed_100ns());
                need_idr = true;
                continue;
            }

            match pacer.pace(&clock) {
                PaceWait::DxgiWaitMs(ms) => {
                    match capture.acquire_frame(ms) {
                        Ok(Some(tex)) => {
                            last_tex_opt = Some(tex);
                            frame_dirty = true;
                        }
                        Ok(None) => {}
                        Err(e) if e.is_recoverable_capture_error() => {
                            let _ = recover_recording_bridge(
                                &mut capture,
                                &mut bridge,
                                nv_luid,
                                &nv_device,
                                &nv_context,
                                in_w,
                                in_h,
                                &stop_flag,
                            );
                            last_tex_opt = None;
                            frame_dirty = false;
                            pacer.reset(clock.elapsed_100ns());
                            thread::sleep(Duration::from_millis(80));
                        }
                        Err(e) => {
                            warn!("Capture error: {e}");
                            break;
                        }
                    }
                    continue;
                }
                PaceWait::WaitedPrecision => {
                    match capture.acquire_frame(0) {
                        Ok(Some(tex)) => {
                            last_tex_opt = Some(tex);
                            frame_dirty = true;
                        }
                        Err(e) if e.is_recoverable_capture_error() => {
                            let _ = recover_recording_bridge(
                                &mut capture,
                                &mut bridge,
                                nv_luid,
                                &nv_device,
                                &nv_context,
                                in_w,
                                in_h,
                                &stop_flag,
                            );
                            last_tex_opt = None;
                            frame_dirty = false;
                            pacer.reset(clock.elapsed_100ns());
                        }
                        _ => {}
                    }
                    continue;
                }
                PaceWait::Ready => {}
            }

            let missed = pacer.advance(clock.elapsed_100ns());
            if missed > 0 {
                counters.dropped_frames.fetch_add(missed, Ordering::Relaxed);
            }

            match capture.acquire_frame(0) {
                Ok(Some(tex)) => {
                    last_tex_opt = Some(tex);
                    frame_dirty = true;
                }
                Err(e) if e.is_recoverable_capture_error() => {
                    let _ = recover_recording_bridge(
                        &mut capture,
                        &mut bridge,
                        nv_luid,
                        &nv_device,
                        &nv_context,
                        in_w,
                        in_h,
                        &stop_flag,
                    );
                    last_tex_opt = None;
                    frame_dirty = false;
                    pacer.reset(clock.elapsed_100ns());
                    continue;
                }
                _ => {}
            }

            let cap_us = clock.elapsed_us();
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
                counters.duplicated_frames.fetch_add(1, Ordering::Relaxed);
                None
            };

            counters.captured_frames.fetch_add(1, Ordering::Relaxed);
            let pts_100ns = clock.elapsed_100ns();
            match encoder.encode_frame_opt(nv_tex_opt, pts_100ns, need_idr) {
                Ok(Some(pkt)) => {
                    have_encoded_once = true;
                    need_idr = false;
                    counters.record_latency_us(clock.elapsed_us().saturating_sub(cap_us));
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
    } else {
        // Pipelined Optimus path: Capture+Readback runs in parallel with Upload+NVENC+Mux.
        let shared_probe = probe_cross_adapter_shared(capture.device(), in_w, in_h);
        info!(
            cross_adapter_shared_supported = shared_probe,
            mode = "PipelinedStaging",
            target_fps,
            "Starting pipelined Optimus recording"
        );

        let mut uploader = OptimusUploadStage::new(nv_device, nv_context, in_w, in_h)?;
        let (frame_tx, frame_rx) = bounded::<PipelinedFrame>(OPTIMUS_QUEUE_CAP);
        let (pool_tx, pool_rx) = bounded::<Vec<u8>>(OPTIMUS_POOL_SIZE);
        let frame_bytes = (in_w as usize) * (in_h as usize) * 4;
        for _ in 0..OPTIMUS_POOL_SIZE {
            let _ = pool_tx.send(vec![0u8; frame_bytes]);
        }

        let sf_cap = Arc::clone(&stop_flag);
        let pf_cap = Arc::clone(&pause_flag);
        let ctr_cap = Arc::clone(&counters);
        let ptx_cap = pool_tx.clone();

        let cap_join = thread::Builder::new()
            .name("fv-rec-cap".into())
            .spawn(move || {
                let mut capture = capture;
                let mut readback = match OptimusReadbackStage::new(
                    capture.device().clone(),
                    capture.context().clone(),
                    in_w,
                    in_h,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        warn!("Optimus readback stage init failed: {e}");
                        return;
                    }
                };
                let mut pacer = FramePacer::new(target_fps, clock.elapsed_100ns());
                let mut last_tex_opt = None;
                let mut frame_dirty = false;
                let mut sent_once = false;

                while !sf_cap.load(Ordering::Relaxed) {
                    if pf_cap.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(16));
                        pacer.reset(clock.elapsed_100ns());
                        continue;
                    }
                    match pacer.pace(&clock) {
                        PaceWait::DxgiWaitMs(ms) => {
                            match capture.acquire_frame(ms) {
                                Ok(Some(tex)) => {
                                    last_tex_opt = Some(tex);
                                    frame_dirty = true;
                                }
                                Ok(None) => {}
                                Err(e) if e.is_recoverable_capture_error() => {
                                    let _ = recover_recording_readback(
                                        &mut capture,
                                        &mut readback,
                                        in_w,
                                        in_h,
                                        &sf_cap,
                                    );
                                    last_tex_opt = None;
                                    frame_dirty = false;
                                    pacer.reset(clock.elapsed_100ns());
                                    thread::sleep(Duration::from_millis(80));
                                }
                                Err(e) => {
                                    warn!("Capture error: {e}");
                                    break;
                                }
                            }
                            continue;
                        }
                        PaceWait::WaitedPrecision => {
                            match capture.acquire_frame(0) {
                                Ok(Some(tex)) => {
                                    last_tex_opt = Some(tex);
                                    frame_dirty = true;
                                }
                                Err(e) if e.is_recoverable_capture_error() => {
                                    let _ = recover_recording_readback(
                                        &mut capture,
                                        &mut readback,
                                        in_w,
                                        in_h,
                                        &sf_cap,
                                    );
                                    last_tex_opt = None;
                                    frame_dirty = false;
                                    pacer.reset(clock.elapsed_100ns());
                                }
                                _ => {}
                            }
                            continue;
                        }
                        PaceWait::Ready => {}
                    }

                    let missed = pacer.advance(clock.elapsed_100ns());
                    if missed > 0 {
                        ctr_cap.dropped_frames.fetch_add(missed, Ordering::Relaxed);
                    }

                    match capture.acquire_frame(0) {
                        Ok(Some(tex)) => {
                            last_tex_opt = Some(tex);
                            frame_dirty = true;
                        }
                        Err(e) if e.is_recoverable_capture_error() => {
                            let _ = recover_recording_readback(
                                &mut capture,
                                &mut readback,
                                in_w,
                                in_h,
                                &sf_cap,
                            );
                            last_tex_opt = None;
                            frame_dirty = false;
                            pacer.reset(clock.elapsed_100ns());
                            continue;
                        }
                        _ => {}
                    }

                    let pts_100ns = clock.elapsed_100ns();
                    let captured_us = clock.elapsed_us();
                    if frame_dirty || !sent_once {
                        let Some(ref tex) = last_tex_opt else {
                            continue;
                        };
                        let Ok(mut buf) = pool_rx.try_recv() else {
                            // Encoder pool full — drop cleanly without unbounded memory growth.
                            ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                            continue;
                        };
                        match readback.readback_into(tex, &mut buf) {
                            Ok(true) => {
                                frame_dirty = false;
                                sent_once = true;
                                ctr_cap.captured_frames.fetch_add(1, Ordering::Relaxed);
                                if let Err(err) = frame_tx.try_send(PipelinedFrame::Pixels {
                                    data: buf,
                                    pts_100ns,
                                    captured_us,
                                }) {
                                    if let PipelinedFrame::Pixels { data, .. } = err.into_inner() {
                                        let _ = ptx_cap.try_send(data);
                                    }
                                    ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            Ok(false) => {
                                let _ = ptx_cap.try_send(buf);
                            }
                            Err(e) => {
                                warn!("Readback error: {e}");
                                let _ = ptx_cap.try_send(buf);
                                ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    } else {
                        ctr_cap.captured_frames.fetch_add(1, Ordering::Relaxed);
                        ctr_cap.duplicated_frames.fetch_add(1, Ordering::Relaxed);
                        let _ = frame_tx.try_send(PipelinedFrame::Static {
                            pts_100ns,
                            captured_us,
                        });
                    }
                }
            })?;

        let mut have_encoded_once = false;
        while !stop_flag.load(Ordering::Relaxed) {
            while let Ok(pkt) = audio_rx.try_recv() {
                if !pause_flag.load(Ordering::Relaxed) {
                    total_bytes += pkt.data.len() as u64;
                    let _ = muxer.write_audio(&pkt);
                }
            }
            if pause_flag.load(Ordering::Relaxed) {
                need_idr = true;
                thread::sleep(Duration::from_millis(8));
                continue;
            }

            let frame = match frame_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(f) => f,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            };

            let (pts_100ns, captured_us, encode_res) = match frame {
                PipelinedFrame::Pixels {
                    data,
                    pts_100ns,
                    captured_us,
                } => {
                    let tex_res = uploader.upload(&data);
                    let _ = pool_tx.try_send(data);
                    match tex_res {
                        Ok(tex) => {
                            let res = encoder.encode_frame_opt(Some(tex), pts_100ns, need_idr);
                            (pts_100ns, captured_us, res)
                        }
                        Err(e) => {
                            warn!("Optimus upload error: {e}");
                            counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                PipelinedFrame::Static {
                    pts_100ns,
                    captured_us,
                } => {
                    if !have_encoded_once {
                        continue;
                    }
                    let res = encoder.encode_frame_opt(None, pts_100ns, need_idr);
                    (pts_100ns, captured_us, res)
                }
            };
            let _ = pts_100ns;

            match encode_res {
                Ok(Some(pkt)) => {
                    have_encoded_once = true;
                    need_idr = false;
                    counters.record_latency_us(clock.elapsed_us().saturating_sub(captured_us));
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

        drop(frame_rx);
        let _ = cap_join.join();
    }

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
        duplicated_frames: counters.duplicated_frames.load(Ordering::Relaxed),
        avg_latency_ms: counters.avg_latency_ms(),
        max_latency_ms: counters.max_latency_ms(),
    })
}
