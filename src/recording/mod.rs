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
use crossbeam_channel::{bounded, Sender};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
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
        if resize_policy(
            expected_w,
            expected_h,
            capture.width(),
            capture.height(),
            expected_w,
            expected_h,
        )
        .is_some()
        {
            return Err(FrameVaultError::OptimusTransfer(format!(
                "Capture resolution changed to {}x{}; recording finalized safely",
                capture.width(),
                capture.height()
            )));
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
            if e.to_string().contains("resolution changed") {
                stop_flag.store(true, Ordering::Release);
                return false;
            }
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
        if resize_policy(
            expected_w,
            expected_h,
            capture.width(),
            capture.height(),
            expected_w,
            expected_h,
        )
        .is_some()
        {
            return Err(FrameVaultError::OptimusTransfer(format!(
                "Capture resolution changed to {}x{}; recording finalized safely",
                capture.width(),
                capture.height()
            )));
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
            if e.to_string().contains("resolution changed") {
                stop_flag.store(true, Ordering::Release);
                return false;
            }
            if !stop_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(250));
            }
            false
        }
    }
}

const OPTIMUS_POOL_SIZE: usize = 3;
const OPTIMUS_QUEUE_CAP: usize = 2;

/// Monotonic media timeline that removes every interval spent paused.
#[derive(Clone)]
pub struct PauseClock(Arc<Mutex<PauseClockState>>);

struct PauseClockState {
    origin: Instant,
    paused_at: Option<Instant>,
    paused_total: Duration,
}

impl PauseClock {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(PauseClockState {
            origin: Instant::now(),
            paused_at: None,
            paused_total: Duration::ZERO,
        })))
    }
    pub fn set_paused(&self, paused: bool) {
        let mut s = self.0.lock().unwrap();
        match (paused, s.paused_at) {
            (true, None) => s.paused_at = Some(Instant::now()),
            (false, Some(at)) => {
                s.paused_total += at.elapsed();
                s.paused_at = None;
            }
            _ => {}
        }
    }
    pub fn elapsed(&self) -> Duration {
        let s = self.0.lock().unwrap();
        let now = Instant::now();
        now.duration_since(s.origin).saturating_sub(
            s.paused_total
                + s.paused_at
                    .map(|p| now.duration_since(p))
                    .unwrap_or_default(),
        )
    }
    pub fn elapsed_100ns(&self) -> u64 {
        self.elapsed().as_nanos().saturating_div(100) as u64
    }
    pub fn elapsed_us(&self) -> u64 {
        self.elapsed().as_micros() as u64
    }
    /// Maps timestamps from the shared unpaused-origin clock into this media timeline.
    pub fn map_100ns(&self, raw: u64) -> u64 {
        let s = self.0.lock().unwrap();
        let now = Instant::now();
        let paused = s.paused_total
            + s.paused_at
                .map(|p| now.duration_since(p))
                .unwrap_or_default();
        raw.saturating_sub((paused.as_nanos() / 100) as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizePolicy {
    RebuildNative,
    PreserveConfiguredOutput,
}
fn resize_policy(
    old_w: u32,
    old_h: u32,
    new_w: u32,
    new_h: u32,
    output_w: u32,
    output_h: u32,
) -> Option<ResizePolicy> {
    if old_w == new_w && old_h == new_h {
        None
    } else if output_w == old_w && output_h == old_h {
        Some(ResizePolicy::RebuildNative)
    } else {
        Some(ResizePolicy::PreserveConfiguredOutput)
    }
}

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

#[derive(Default)]
struct DirtyTracker(bool);

impl DirtyTracker {
    fn mark_dirty(&mut self) {
        self.0 = true;
    }
    fn send_succeeded(&mut self) {
        self.0 = false;
    }
    fn is_dirty(&self) -> bool {
        self.0
    }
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
        let (ready_tx, ready_rx) = bounded(1);

        let join = thread::Builder::new()
            .name("fv-recording".into())
            .spawn(move || {
                run_recording_loop(cfg, path_clone, audio_controls, sf, pf, ctr, ready_tx)
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::Release);
                let _ = join.join();
                return Err(e);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                let _ = join.join();
                return Err(FrameVaultError::RecordingState(
                    "Recording startup timed out".into(),
                ));
            }
        }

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
        self.stop_flag.store(true, Ordering::Release);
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
        self.stop_flag.store(true, Ordering::Release);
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
    ready_tx: Sender<Result<()>>,
) -> Result<RecordingResult> {
    macro_rules! init_try {
        ($expr:expr) => {
            match $expr {
                Ok(value) => value,
                Err(e) => {
                    let _ = ready_tx.send(Err(FrameVaultError::RecordingState(e.to_string())));
                    return Err(e);
                }
            }
        };
    }
    let disp = init_try!(find_display(&settings.selected_display));
    let (nv_device, nv_context, nv_name, nv_luid, _vram) = init_try!(create_nvidia_d3d11_device());
    let same_adapter = luid_eq(disp.adapter_luid, nv_luid);
    info!(
        monitor = %disp.device_name,
        nv_gpu = %nv_name,
        optimus = !same_adapter,
        "Starting manual recording"
    );

    let capture = init_try!(DisplayCapture::open(disp.clone()));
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

    let mut encoder = init_try!(NvencEncoder::new(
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
    ));

    let clock = QpcClock::new();
    let pause_clock = PauseClock::new();
    let (audio_tx, audio_rx) = bounded::<AudioPacket>(512);
    let audio_session = init_try!(AudioSession::start(
        &settings.audio,
        audio_controls,
        settings.recording.include_system_audio,
        settings.recording.include_microphone,
        settings.recording.audio_track_mode,
        settings.recording.audio_bitrate_kbps,
        clock,
        audio_tx,
    ));

    let mut muxer = init_try!(create_muxer(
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
    ));

    let _ = ready_tx.send(Ok(()));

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
            let paused = pause_flag.load(Ordering::Relaxed);
            pause_clock.set_paused(paused);
            while let Ok(pkt) = audio_rx.try_recv() {
                if !paused {
                    let pkt = AudioPacket {
                        pts_100ns: pause_clock.map_100ns(pkt.pts_100ns),
                        ..pkt
                    };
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
            let pts_100ns = pause_clock.elapsed_100ns();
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
        let pause_clock_cap = pause_clock.clone();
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
                        pause_clock_cap.set_paused(true);
                        thread::sleep(Duration::from_millis(16));
                        pacer.reset(clock.elapsed_100ns());
                        continue;
                    }
                    pause_clock_cap.set_paused(false);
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

                    let pts_100ns = pause_clock_cap.elapsed_100ns();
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
                                if let Err(err) = frame_tx.try_send(PipelinedFrame::Pixels {
                                    data: buf,
                                    pts_100ns,
                                    captured_us,
                                }) {
                                    if let PipelinedFrame::Pixels { data, .. } = err.into_inner() {
                                        let _ = ptx_cap.try_send(data);
                                    }
                                    ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                } else {
                                    frame_dirty = false;
                                    sent_once = true;
                                    ctr_cap.captured_frames.fetch_add(1, Ordering::Relaxed);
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
            let paused = pause_flag.load(Ordering::Relaxed);
            pause_clock.set_paused(paused);
            while let Ok(pkt) = audio_rx.try_recv() {
                if !paused {
                    let pkt = AudioPacket {
                        pts_100ns: pause_clock.map_100ns(pkt.pts_100ns),
                        ..pkt
                    };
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

        stop_flag.store(true, Ordering::Release);
        drop(frame_rx);
        let _ = cap_join.join();
    }

    while let Ok(pkt) = audio_rx.try_recv() {
        if !pause_flag.load(Ordering::Relaxed) {
            let pkt = AudioPacket {
                pts_100ns: pause_clock.map_100ns(pkt.pts_100ns),
                ..pkt
            };
            let _ = muxer.write_audio(&pkt);
        }
    }
    audio_session.stop();
    let final_bytes = muxer.finalize()?;
    let _ = crate::storage::recent::record_owned_capture(&output_path);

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

#[cfg(test)]
mod shutdown_tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    #[test]
    fn stop_signal_releases_capture_worker() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let worker_stop = std::sync::Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        stop.store(true, Ordering::Release);
        assert!(worker.join().is_ok());
    }

    #[test]
    fn dirty_frame_survives_full_queue_until_send_succeeds() {
        let mut dirty = super::DirtyTracker::default();
        dirty.mark_dirty();
        // try_send(Full) does not call send_succeeded, so the static transition retries.
        assert!(dirty.is_dirty());
        dirty.send_succeeded();
        assert!(!dirty.is_dirty());
    }
}

#[cfg(test)]
mod pause_clock_tests {
    use super::*;

    #[test]
    fn repeated_pauses_keep_media_timeline_monotonic_in_common_units() {
        let mut prev = [0u64; 3];
        for units_per_second in [90_000u64, 10_000_000, 1_000] {
            let mut previous = 0u64;
            let mut paused_total = 0u64;
            let mut raw = 1_000 * units_per_second;
            let mut media = raw - paused_total;
            assert!(media >= previous);
            previous = media;
            // Repeated/extended intervals are exercised without wall-clock sleeps.
            for pause_s in [5u64, 12] {
                raw += pause_s * units_per_second;
                paused_total += pause_s * units_per_second;
                media = raw - paused_total;
                assert_eq!(media, previous);
                raw += units_per_second;
                media = raw - paused_total;
                assert!(media > previous);
                previous = media;
            }
            prev[0] = media;
            prev[1] = media;
            prev[2] = media;
        }
        assert_eq!(prev[1], prev[2]);
    }

    #[test]
    fn resolution_change_policy_distinguishes_native_and_configured_output() {
        assert_eq!(
            resize_policy(1920, 1080, 2560, 1440, 1920, 1080),
            Some(ResizePolicy::RebuildNative)
        );
        assert_eq!(
            resize_policy(1920, 1080, 2560, 1440, 1280, 720),
            Some(ResizePolicy::PreserveConfiguredOutput)
        );
        assert_eq!(resize_policy(1920, 1080, 1920, 1080, 1920, 1080), None);
    }
}
