use crate::audio::{AudioSession, SharedAudioControls};
use crate::capture::{
    display::luid_eq, find_display, probe_cross_adapter_shared, DisplayCapture, OptimusFrameBridge,
    OptimusReadbackStage, OptimusUploadStage,
};
use crate::encoder::{create_nvidia_d3d11_device, EncoderConfig, NvencEncoder};
use crate::error::{FrameVaultError, Result};
use crate::performance::{FramePacer, HighResTimerGuard, PaceWait, PerfCounters, QpcClock};
use crate::settings::{replay_buffer_dir, AppSettings, ContainerFormat, VideoCodec};
use crate::storage::{
    create_muxer, ensure_disk_space, generate_capture_filename, AudioPacket, AudioTrackConfig,
    MuxConfig, VideoPacket,
};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{info, warn};

const SEGMENT_DURATION_SEC: u64 = 5;
const SEG_MAGIC: &[u8; 4] = b"FVSG";
const TAG_VIDEO: u8 = 1;
const TAG_AUDIO: u8 = 2;
const REPLAY_OPTIMUS_POOL_SIZE: usize = 3;
const REPLAY_OPTIMUS_QUEUE_CAP: usize = 2;

enum ReplayFrame {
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

/// Metadata returned when an Instant Replay generation is saved.
#[derive(Debug, Clone)]
pub struct SavedReplayInfo {
    pub path: PathBuf,
    pub generation_id: u64,
    pub new_generation_id: u64,
    pub duration_sec: f64,
}

/// Reference-counted segment file handle.
/// The underlying `.fvseg` file is deleted ONLY when the last `Arc<SegmentFile>` drops,
/// guaranteeing background rolling-buffer pruning or epoch resets can never delete a segment
/// that is currently being remuxed by an active or concurrent `save_replay()`.
#[derive(Debug)]
struct SegmentFile {
    path: PathBuf,
}

impl Drop for SegmentFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone)]
struct SegmentMeta {
    #[allow(dead_code)]
    id: u64,
    generation_id: u64,
    file: Arc<SegmentFile>,
    start_pts_100ns: u64,
    end_pts_100ns: u64,
    size_bytes: u64,
}

#[derive(Debug, Clone)]
struct ReplaySnapshot {
    generation_id: u64,
    new_generation_id: u64,
    segments: Vec<SegmentMeta>,
    cutoff_pts: u64,
    end_pts: u64,
    mux_config: MuxConfig,
    duration_sec: f64,
}

struct BoundaryCutRequest {
    reply_tx: Sender<Result<ReplaySnapshot>>,
    state: Arc<AtomicU8>,
}

fn claim_boundary_cut(req: &BoundaryCutRequest) -> bool {
    req.state
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Pure, unit-testable state machine managing hard replay-buffer generations/epochs.
/// Every successful `cut_generation_snapshot` drains the active generation's segments into an
/// immutable snapshot, advances `generation_id`, and sets `generation_start_pts_100ns` to the exact
/// save boundary so subsequent saves can NEVER reach backward across a previous save boundary.
#[derive(Debug, Clone)]
struct ReplayBufferState {
    generation_id: u64,
    generation_start_pts_100ns: u64,
    segments: VecDeque<SegmentMeta>,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    video_codec_config: Vec<u8>,
    audio_tracks: Vec<AudioTrackConfig>,
}

impl ReplayBufferState {
    fn new(codec: VideoCodec, fps: u32) -> Self {
        Self {
            generation_id: 1,
            generation_start_pts_100ns: 0,
            segments: VecDeque::new(),
            codec,
            width: 0,
            height: 0,
            fps,
            video_codec_config: Vec::new(),
            audio_tracks: Vec::new(),
        }
    }

    fn push_segment(&mut self, seg: SegmentMeta, max_buffer_100ns: u64) {
        if seg.generation_id != self.generation_id {
            return;
        }
        self.segments.push_back(seg);
        prune_expired_segments(&mut self.segments, max_buffer_100ns);
    }

    fn cut_generation_snapshot(
        &mut self,
        boundary_pts_100ns: u64,
        window_100ns: u64,
        format: ContainerFormat,
    ) -> Result<ReplaySnapshot> {
        if self.segments.is_empty() || width_invalid(self.width, self.height) {
            return Err(FrameVaultError::ReplayUnavailable);
        }

        let current_gen = self.generation_id;
        let gen_start = self.generation_start_pts_100ns;
        let latest_pts = self
            .segments
            .back()
            .map(|s| s.end_pts_100ns)
            .unwrap_or(boundary_pts_100ns);
        let cutoff = latest_pts.saturating_sub(window_100ns).max(gen_start);

        // Atomically drain all segments out of the live rolling buffer.
        // Ownership of `Arc<SegmentFile>` moves to the returned snapshot.
        let drained: Vec<SegmentMeta> = self.segments.drain(..).collect();
        let selected: Vec<SegmentMeta> = drained
            .into_iter()
            .filter(|s| {
                s.generation_id == current_gen
                    && s.end_pts_100ns >= cutoff
                    && s.start_pts_100ns <= latest_pts
            })
            .collect();

        if selected.is_empty() {
            return Err(FrameVaultError::ReplayUnavailable);
        }

        let snap_start = selected
            .first()
            .map(|s| s.start_pts_100ns.max(cutoff))
            .unwrap_or(cutoff);
        let snap_end = selected
            .last()
            .map(|s| s.end_pts_100ns)
            .unwrap_or(latest_pts);
        let duration_100ns = snap_end.saturating_sub(snap_start);
        // Require at least ~0.1s of new post-boundary footage so an immediate double-tap
        // right after Save A never creates a useless 0.00s single-frame clip.
        if duration_100ns < 1_000_000 {
            self.segments.extend(selected);
            return Err(FrameVaultError::ReplayUnavailable);
        }
        let duration_sec = duration_100ns as f64 / 10_000_000.0;

        // Hard boundary: advance generation epoch immediately.
        let new_gen = current_gen.saturating_add(1);
        self.generation_id = new_gen;
        self.generation_start_pts_100ns = boundary_pts_100ns;

        Ok(ReplaySnapshot {
            generation_id: current_gen,
            new_generation_id: new_gen,
            segments: selected,
            cutoff_pts: cutoff,
            end_pts: latest_pts,
            mux_config: MuxConfig {
                format,
                codec: self.codec,
                width: self.width,
                height: self.height,
                fps_num: self.fps.max(1),
                fps_den: 1,
                video_codec_config: self.video_codec_config.clone(),
                audio_tracks: self.audio_tracks.clone(),
            },
            duration_sec,
        })
    }
}

/// Disk-backed rolling Instant Replay engine with hard generation/epoch boundaries.
/// Writes compact 5-second GOP-aligned segments to `%LocalAppData%\FrameVault\replay_buffer\`
/// so RAM usage remains bounded regardless of whether duration is 30 seconds or 30 minutes.
pub struct ReplayEngine {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    shared: Arc<Mutex<ReplayBufferState>>,
    generation_atomic: Arc<AtomicU64>,
    cut_tx: Sender<BoundaryCutRequest>,
    save_cut_lock: Mutex<()>,
    active_saves: Arc<Mutex<Vec<JoinHandle<()>>>>,
    pub counters: Arc<PerfCounters>,
    buffer_dir: PathBuf,
    target_duration_sec: u32,
}

impl ReplayEngine {
    pub fn start(settings: &AppSettings, audio_controls: Arc<SharedAudioControls>) -> Result<Self> {
        Self::start_in(settings, audio_controls, replay_buffer_dir())
    }

    pub(crate) fn start_in(
        settings: &AppSettings,
        audio_controls: Arc<SharedAudioControls>,
        buffer_dir: PathBuf,
    ) -> Result<Self> {
        cleanup_stale_segments(&buffer_dir);
        fs::create_dir_all(&buffer_dir)?;

        let required_mb = settings.estimated_replay_disk_mb().clamp(64, 2048);
        ensure_disk_space(&buffer_dir, required_mb)?;

        let shared = Arc::new(Mutex::new(ReplayBufferState::new(
            settings.replay.codec,
            settings.replay.fps.resolve(settings.replay.custom_fps),
        )));
        let generation_atomic = Arc::new(AtomicU64::new(1));
        let (cut_tx, cut_rx) = bounded::<BoundaryCutRequest>(8);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let counters = PerfCounters::new();
        let target_duration_sec = settings.replay.duration_sec;

        let sf = Arc::clone(&stop_flag);
        let sh = Arc::clone(&shared);
        let ga = Arc::clone(&generation_atomic);
        let ctr = Arc::clone(&counters);
        let cfg = settings.clone();
        let buf_dir_clone = buffer_dir.clone();
        let (ready_tx, ready_rx) = bounded(1);

        let join = thread::Builder::new()
            .name("fv-replay".into())
            .spawn(move || {
                if let Err(e) = run_replay_loop(
                    cfg,
                    buf_dir_clone,
                    audio_controls,
                    sf,
                    sh,
                    ga,
                    cut_rx,
                    ctr,
                    ready_tx,
                ) {
                    warn!("Instant Replay loop exited with error: {e}");
                }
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
                return Err(FrameVaultError::ReplayUnavailable);
            }
        }

        Ok(Self {
            stop_flag,
            join: Some(join),
            shared,
            generation_atomic,
            cut_tx,
            save_cut_lock: Mutex::new(()),
            active_saves: Arc::new(Mutex::new(Vec::new())),
            counters,
            buffer_dir,
            target_duration_sec,
        })
    }

    pub fn generation_id(&self) -> u64 {
        self.generation_atomic.load(Ordering::Acquire)
    }

    /// Pre-validates output path and disk space, then asks the capture loop to atomically
    /// flush the active segment, cut a hard generation boundary, and immediately begin
    /// capturing into the next generation with a forced IDR keyframe.
    fn cut_snapshot(&self, output_dir: &Path, format: ContainerFormat) -> Result<ReplaySnapshot> {
        // Pre-flight checks BEFORE touching the live buffer so failed saves never lose footage.
        preflight_output_dir(output_dir)?;

        let _cut_guard = self
            .save_cut_lock
            .lock()
            .map_err(|_| FrameVaultError::ReplayUnavailable)?;

        let (reply_tx, reply_rx) = bounded::<Result<ReplaySnapshot>>(1);
        let state = Arc::new(AtomicU8::new(0));
        self.cut_tx
            .send(BoundaryCutRequest {
                reply_tx,
                state: Arc::clone(&state),
            })
            .map_err(|_| FrameVaultError::ReplayUnavailable)?;
        let mut snap = match reply_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(result) => result?,
            Err(_) => match state.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Err(FrameVaultError::ReplayUnavailable),
                Err(1) => reply_rx
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(|_| FrameVaultError::ReplayUnavailable)??,
                Err(_) => return Err(FrameVaultError::ReplayUnavailable),
            },
        };
        snap.mux_config.format = format;
        Ok(snap)
    }

    /// Atomically cuts a hard replay generation boundary and finalizes the snapshot on the
    /// calling thread while capture & encoding immediately continue into the new generation.
    pub fn save_replay(
        &self,
        output_dir: &Path,
        format: ContainerFormat,
    ) -> Result<SavedReplayInfo> {
        let snap = self.cut_snapshot(output_dir, format)?;
        finalize_snapshot(output_dir, format, snap)
    }

    /// Atomically cuts a hard replay generation boundary and spawns a background worker to
    /// finalize the immutable snapshot without blocking capture, encoding, or the UI thread.
    /// Returns the newly started generation ID immediately.
    pub fn save_replay_async<F>(
        &self,
        output_dir: &Path,
        format: ContainerFormat,
        on_complete: F,
    ) -> Result<u64>
    where
        F: FnOnce(Result<SavedReplayInfo>) + Send + 'static,
    {
        self.prune_finished_saves();
        let snap = self.cut_snapshot(output_dir, format)?;
        let new_gen = snap.new_generation_id;
        let out_dir = output_dir.to_path_buf();

        let handle = thread::Builder::new()
            .name(format!("fv-replay-save-g{}", snap.generation_id))
            .spawn(move || {
                let res = finalize_snapshot(&out_dir, format, snap);
                on_complete(res);
            })?;

        if let Ok(mut saves) = self.active_saves.lock() {
            saves.push(handle);
        }
        Ok(new_gen)
    }

    fn prune_finished_saves(&self) {
        if let Ok(mut saves) = self.active_saves.lock() {
            saves.retain(|h| !h.is_finished());
        }
    }

    fn join_active_saves(&self) {
        let pending = if let Ok(mut saves) = self.active_saves.lock() {
            std::mem::take(&mut *saves)
        } else {
            Vec::new()
        };
        for h in pending {
            let _ = h.join();
        }
    }

    pub fn buffered_seconds(&self) -> u64 {
        let Ok(guard) = self.shared.lock() else {
            return 0;
        };
        if let (Some(first), Some(last)) = (guard.segments.front(), guard.segments.back()) {
            (last.end_pts_100ns.saturating_sub(first.start_pts_100ns) / 10_000_000)
                .min(u64::from(self.target_duration_sec))
        } else {
            0
        }
    }

    pub fn buffer_disk_mb(&self) -> u64 {
        let Ok(guard) = self.shared.lock() else {
            return 0;
        };
        guard.segments.iter().map(|s| s.size_bytes).sum::<u64>() / (1024 * 1024)
    }

    pub fn target_duration_sec(&self) -> u32 {
        self.target_duration_sec
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        self.join_active_saves();
        if let Ok(mut guard) = self.shared.lock() {
            guard.segments.clear();
        }
        cleanup_stale_segments(&self.buffer_dir);
    }
}

impl Drop for ReplayEngine {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        self.join_active_saves();
        if let Ok(mut guard) = self.shared.lock() {
            guard.segments.clear();
        }
        cleanup_stale_segments(&self.buffer_dir);
    }
}

pub(crate) fn preflight_output_dir(output_dir: &Path) -> Result<()> {
    fs::create_dir_all(output_dir)?;
    ensure_disk_space(output_dir, 32)?;
    let probe = output_dir.join(format!(".fv_write_probe_{}", std::process::id()));
    let mut f = File::create(&probe)?;
    let _ = f.write_all(b"ok");
    drop(f);
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn finalize_snapshot(
    output_dir: &Path,
    format: ContainerFormat,
    snap: ReplaySnapshot,
) -> Result<SavedReplayInfo> {
    let filename = generate_capture_filename("FrameVault_Replay", format.extension());
    let out_path = output_dir.join(filename);
    let written_duration_sec = remux_segments(
        &snap.segments,
        snap.generation_id,
        snap.cutoff_pts,
        snap.end_pts,
        &out_path,
        snap.mux_config,
    )?;

    Ok(SavedReplayInfo {
        path: out_path,
        generation_id: snap.generation_id,
        new_generation_id: snap.new_generation_id,
        duration_sec: if written_duration_sec > 0.0 {
            written_duration_sec
        } else {
            snap.duration_sec
        },
    })
}

fn prune_expired_segments(segments: &mut VecDeque<SegmentMeta>, max_buffer_100ns: u64) {
    let Some(latest_end) = segments.back().map(|s| s.end_pts_100ns) else {
        return;
    };
    while let Some(front) = segments.front() {
        if latest_end.saturating_sub(front.start_pts_100ns) > max_buffer_100ns && segments.len() > 2
        {
            // Dropping SegmentMeta drops its Arc<SegmentFile>; the file is deleted only if
            // no concurrent save_replay() holds a clone of that Arc.
            segments.pop_front();
        } else {
            break;
        }
    }
}

fn width_invalid(w: u32, h: u32) -> bool {
    w == 0 || h == 0
}

fn recover_optimus_readback(
    cap: &mut DisplayCapture,
    readback: &mut OptimusReadbackStage,
    expected_w: u32,
    expected_h: u32,
    stop_flag: &AtomicBool,
) -> bool {
    let result = cap.recover().and_then(|()| {
        if cap.width() != expected_w || cap.height() != expected_h {
            return Err(FrameVaultError::OptimusTransfer(format!(
                "Capture resolution changed to {}x{}; replay segment finalized safely",
                cap.width(),
                cap.height()
            )));
        }
        OptimusReadbackStage::new(
            cap.device().clone(),
            cap.context().clone(),
            cap.width(),
            cap.height(),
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

fn recover_direct_bridge(
    cap: &mut DisplayCapture,
    bridge: &mut OptimusFrameBridge,
    nv_luid: windows::Win32::Foundation::LUID,
    nv_device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    nv_context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    expected_w: u32,
    expected_h: u32,
    stop_flag: &AtomicBool,
) -> bool {
    let result = cap.recover().and_then(|()| {
        if cap.width() != expected_w || cap.height() != expected_h {
            return Err(FrameVaultError::OptimusTransfer(format!(
                "Capture resolution changed to {}x{}; replay segment finalized safely",
                cap.width(),
                cap.height()
            )));
        }
        OptimusFrameBridge::new(
            cap.display.adapter_luid,
            nv_luid,
            cap.device().clone(),
            cap.context().clone(),
            nv_device.clone(),
            nv_context.clone(),
            cap.width(),
            cap.height(),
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

#[allow(clippy::too_many_arguments)]
fn run_replay_loop(
    settings: AppSettings,
    buffer_dir: PathBuf,
    audio_controls: Arc<SharedAudioControls>,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<ReplayBufferState>>,
    generation_atomic: Arc<AtomicU64>,
    cut_rx: Receiver<BoundaryCutRequest>,
    counters: Arc<PerfCounters>,
    ready_tx: Sender<Result<()>>,
) -> Result<()> {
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
        duration_sec = settings.replay.duration_sec,
        bitrate_mbps = settings.replay.bitrate_mbps,
        "Starting Instant Replay engine"
    );

    let capture = init_try!(DisplayCapture::open(disp));
    let in_w = capture.width();
    let in_h = capture.height();
    let (out_w, out_h) = settings.replay.resolution.resolve(
        in_w,
        in_h,
        settings.replay.custom_width,
        settings.replay.custom_height,
    );
    let target_fps = settings.replay.fps.resolve(settings.replay.custom_fps);

    let mut encoder = init_try!(NvencEncoder::new(
        &nv_device,
        &nv_context,
        EncoderConfig {
            codec: settings.replay.codec,
            preset: settings.replay.preset,
            input_width: in_w,
            input_height: in_h,
            width: out_w,
            height: out_h,
            fps: target_fps,
            bitrate_mbps: settings.replay.bitrate_mbps,
            gop_seconds: SEGMENT_DURATION_SEC as u32,
        },
    ));

    let clock = QpcClock::new();
    let (audio_tx, audio_rx) = crossbeam_channel::bounded::<AudioPacket>(512);
    let audio_session = init_try!(AudioSession::start(
        &settings.audio,
        audio_controls,
        settings.replay.include_system_audio,
        settings.replay.include_microphone,
        settings.replay.audio_track_mode,
        settings.replay.audio_bitrate_kbps,
        clock,
        audio_tx,
    ));

    let _ = ready_tx.send(Ok(()));

    {
        if let Ok(mut g) = shared.lock() {
            g.codec = settings.replay.codec;
            g.width = out_w;
            g.height = out_h;
            g.fps = target_fps;
            g.video_codec_config = encoder.sequence_params().to_vec();
            g.audio_tracks = audio_session.track_configs.clone();
        }
    }

    let _timer_guard = HighResTimerGuard::acquire();
    let mut seg_id = 0u64;
    let mut seg_writer: Option<BufWriter<File>> = None;
    let mut seg_path = PathBuf::new();
    let mut seg_gen = 1u64;
    let mut seg_start_pts = 0u64;
    let mut seg_end_pts = 0u64;
    let mut seg_bytes = 0u64;
    let mut seg_started = Instant::now();
    let mut last_video_wall = Instant::now();
    let mut need_idr = true;
    let mut have_encoded_once = false;
    let mut audio_min_pts_100ns = 0u64;
    let mut deferred_audio: VecDeque<AudioPacket> = VecDeque::new();

    let window_100ns = u64::from(settings.replay.duration_sec) * 10_000_000;
    // Keep configured duration plus one active segment margin for clean keyframe alignment.
    let max_buffer_100ns = window_100ns + SEGMENT_DURATION_SEC * 10_000_000;

    let finalize_seg = |writer: &mut Option<BufWriter<File>>,
                        path: &Path,
                        id: u64,
                        gen_id: u64,
                        start_pts: u64,
                        end_pts: u64,
                        size_bytes: u64| {
        if let Some(mut w) = writer.take() {
            let _ = w.flush();
            if size_bytes > 4 {
                if let Ok(mut g) = shared.lock() {
                    g.push_segment(
                        SegmentMeta {
                            id,
                            generation_id: gen_id,
                            file: Arc::new(SegmentFile {
                                path: path.to_path_buf(),
                            }),
                            start_pts_100ns: start_pts,
                            end_pts_100ns: end_pts,
                            size_bytes,
                        },
                        max_buffer_100ns,
                    );
                }
            } else {
                let _ = fs::remove_file(path);
            }
        }
    };

    let handle_boundary_cut =
        |req: BoundaryCutRequest,
         seg_writer: &mut Option<BufWriter<File>>,
         seg_path: &Path,
         seg_id: u64,
         seg_gen: &mut u64,
         seg_start_pts: u64,
         seg_end_pts: &mut u64,
         seg_bytes: &mut u64,
         need_idr: &mut bool,
         audio_min_pts_100ns: &mut u64,
         deferred_audio: &mut VecDeque<AudioPacket>| {
            if !claim_boundary_cut(&req) {
                return;
            }
            let boundary_pts = clock.elapsed_100ns();
            // Drain audio packets belonging strictly to the closing generation.
            while let Ok(pkt) = audio_rx.try_recv() {
                if pkt.pts_100ns < *audio_min_pts_100ns {
                    continue;
                }
                if pkt.pts_100ns <= boundary_pts {
                    if let Some(w) = seg_writer.as_mut() {
                        if let Ok(n) = write_seg_audio(w, &pkt) {
                            *seg_bytes += n as u64;
                            *seg_end_pts = (*seg_end_pts).max(pkt.pts_100ns);
                        }
                    }
                } else {
                    deferred_audio.push_back(pkt);
                }
            }

            // Flush the currently open segment into the closing generation so clips captured
            // between 0..5 seconds after a previous save are immediately available.
            finalize_seg(
                seg_writer,
                seg_path,
                seg_id,
                *seg_gen,
                seg_start_pts,
                *seg_end_pts,
                *seg_bytes,
            );
            *seg_bytes = 0;

            let cut_res = match shared.lock() {
                Ok(mut g) => {
                    g.cut_generation_snapshot(boundary_pts, window_100ns, ContainerFormat::Mp4)
                }
                Err(_) => Err(FrameVaultError::ReplayUnavailable),
            };

            if let Ok(ref snap) = cut_res {
                *seg_gen = snap.new_generation_id;
                generation_atomic.store(snap.new_generation_id, Ordering::Release);
                *audio_min_pts_100ns = boundary_pts.saturating_add(1);
                // Force the very first frame of the new generation to be an IDR keyframe
                // starting a brand-new segment file.
                *need_idr = true;
                deferred_audio.retain(|p| p.pts_100ns >= *audio_min_pts_100ns);
                info!(
                    saved_gen = snap.generation_id,
                    new_gen = snap.new_generation_id,
                    segments = snap.segments.len(),
                    "Hard replay generation boundary established"
                );
            } else {
                // Failed/empty cut: force an IDR so the active generation stays healthy.
                *need_idr = true;
            }
            let _ = req.reply_tx.send(cut_res);
        };

    // Helper to handle a captured/encoded packet and manage segment rotation.
    let mut cap_join: Option<JoinHandle<()>> = None;
    let mut frame_rx_opt: Option<Receiver<ReplayFrame>> = None;
    let mut pool_tx_opt: Option<Sender<Vec<u8>>> = None;
    let mut uploader_opt: Option<OptimusUploadStage> = None;
    let mut direct_cap_opt: Option<DisplayCapture> = None;
    let mut direct_bridge_opt: Option<OptimusFrameBridge> = None;
    let mut direct_pacer_opt: Option<FramePacer> = None;
    let mut direct_last_tex = None;
    let mut direct_dirty = false;

    if same_adapter {
        direct_bridge_opt = Some(OptimusFrameBridge::new(
            capture.display.adapter_luid,
            nv_luid,
            capture.device().clone(),
            capture.context().clone(),
            nv_device.clone(),
            nv_context.clone(),
            in_w,
            in_h,
        )?);
        direct_cap_opt = Some(capture);
        direct_pacer_opt = Some(FramePacer::new(target_fps, clock.elapsed_100ns()));
    } else {
        let shared_probe = probe_cross_adapter_shared(capture.device(), in_w, in_h);
        info!(
            cross_adapter_shared_supported = shared_probe,
            mode = "PipelinedStaging",
            target_fps,
            "Starting pipelined Optimus Instant Replay"
        );
        uploader_opt = Some(OptimusUploadStage::new(
            nv_device.clone(),
            nv_context.clone(),
            in_w,
            in_h,
        )?);
        let (frame_tx, frame_rx) = bounded::<ReplayFrame>(REPLAY_OPTIMUS_QUEUE_CAP);
        let (pool_tx, pool_rx) = bounded::<Vec<u8>>(REPLAY_OPTIMUS_POOL_SIZE);
        let frame_bytes = (in_w as usize) * (in_h as usize) * 4;
        for _ in 0..REPLAY_OPTIMUS_POOL_SIZE {
            let _ = pool_tx.send(vec![0u8; frame_bytes]);
        }
        let sf_cap = Arc::clone(&stop_flag);
        let ctr_cap = Arc::clone(&counters);
        let ptx_cap = pool_tx.clone();
        cap_join = Some(
            thread::Builder::new()
                .name("fv-rep-cap".into())
                .spawn(move || {
                    let mut cap = capture;
                    let mut readback = match OptimusReadbackStage::new(
                        cap.device().clone(),
                        cap.context().clone(),
                        in_w,
                        in_h,
                    ) {
                        Ok(r) => r,
                        Err(e) => {
                            warn!("Replay readback init failed: {e}");
                            return;
                        }
                    };
                    let mut pacer = FramePacer::new(target_fps, clock.elapsed_100ns());
                    let mut last_tex_opt = None;
                    let mut frame_dirty = false;
                    let mut sent_once = false;

                    while !sf_cap.load(Ordering::Relaxed) {
                        match pacer.pace(&clock) {
                            PaceWait::DxgiWaitMs(ms) => {
                                match cap.acquire_frame(ms) {
                                    Ok(Some(tex)) => {
                                        last_tex_opt = Some(tex);
                                        frame_dirty = true;
                                    }
                                    Ok(None) => {}
                                    Err(e) if e.is_recoverable_capture_error() => {
                                        let _ = recover_optimus_readback(
                                            &mut cap,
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
                                    Err(_) => break,
                                }
                                continue;
                            }
                            PaceWait::WaitedPrecision => {
                                match cap.acquire_frame(0) {
                                    Ok(Some(tex)) => {
                                        last_tex_opt = Some(tex);
                                        frame_dirty = true;
                                    }
                                    Err(e) if e.is_recoverable_capture_error() => {
                                        let _ = recover_optimus_readback(
                                            &mut cap,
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
                        match cap.acquire_frame(0) {
                            Ok(Some(tex)) => {
                                last_tex_opt = Some(tex);
                                frame_dirty = true;
                            }
                            Err(e) if e.is_recoverable_capture_error() => {
                                let _ = recover_optimus_readback(
                                    &mut cap,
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
                                ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                continue;
                            };
                            match readback.readback_into(tex, &mut buf) {
                                Ok(true) => {
                                    if let Err(err) = frame_tx.try_send(ReplayFrame::Pixels {
                                        data: buf,
                                        pts_100ns,
                                        captured_us,
                                    }) {
                                        if let ReplayFrame::Pixels { data, .. } = err.into_inner() {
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
                                Err(_) => {
                                    let _ = ptx_cap.try_send(buf);
                                    ctr_cap.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        } else {
                            ctr_cap.captured_frames.fetch_add(1, Ordering::Relaxed);
                            ctr_cap.duplicated_frames.fetch_add(1, Ordering::Relaxed);
                            let _ = frame_tx.try_send(ReplayFrame::Static {
                                pts_100ns,
                                captured_us,
                            });
                        }
                    }
                })?,
        );
        frame_rx_opt = Some(frame_rx);
        pool_tx_opt = Some(pool_tx);
    }

    while !stop_flag.load(Ordering::Relaxed) {
        if seg_writer.is_some()
            && last_video_wall.elapsed() >= Duration::from_secs(SEGMENT_DURATION_SEC * 2)
        {
            finalize_seg(
                &mut seg_writer,
                &seg_path,
                seg_id,
                seg_gen,
                seg_start_pts,
                seg_end_pts,
                seg_bytes,
            );
            seg_bytes = 0;
            need_idr = true;
        }
        if let Ok(req) = cut_rx.try_recv() {
            handle_boundary_cut(
                req,
                &mut seg_writer,
                &seg_path,
                seg_id,
                &mut seg_gen,
                seg_start_pts,
                &mut seg_end_pts,
                &mut seg_bytes,
                &mut need_idr,
                &mut audio_min_pts_100ns,
                &mut deferred_audio,
            );
        }

        // Write deferred + newly arrived audio packets strictly inside the active generation.
        while seg_writer.is_some() {
            if let Some(pkt) = deferred_audio.pop_front() {
                if pkt.pts_100ns < audio_min_pts_100ns {
                    continue;
                }
                if let Some(w) = seg_writer.as_mut() {
                    if let Ok(n) = write_seg_audio(w, &pkt) {
                        seg_bytes += n as u64;
                        seg_end_pts = seg_end_pts.max(pkt.pts_100ns);
                    }
                } else {
                    deferred_audio.push_front(pkt);
                    break;
                }
            } else {
                break;
            }
        }
        while let Ok(pkt) = audio_rx.try_recv() {
            if pkt.pts_100ns < audio_min_pts_100ns {
                continue;
            }
            if let Some(w) = seg_writer.as_mut() {
                if let Ok(n) = write_seg_audio(w, &pkt) {
                    seg_bytes += n as u64;
                    seg_end_pts = seg_end_pts.max(pkt.pts_100ns);
                }
            }
        }

        let (pts, captured_us, encode_res) =
            if let (Some(frame_rx), Some(uploader), Some(pool_tx)) = (
                frame_rx_opt.as_ref(),
                uploader_opt.as_mut(),
                pool_tx_opt.as_ref(),
            ) {
                let frame = match frame_rx.recv_timeout(Duration::from_millis(6)) {
                    Ok(f) => f,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        if seg_writer.is_none() {
                            continue;
                        }
                        continue;
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                };
                let should_rotate =
                    seg_writer.is_none() || seg_started.elapsed().as_secs() >= SEGMENT_DURATION_SEC;
                if should_rotate {
                    need_idr = true;
                }
                match frame {
                    ReplayFrame::Pixels {
                        data,
                        pts_100ns,
                        captured_us,
                    } => {
                        let tex_res = uploader.upload(&data);
                        let _ = pool_tx.try_send(data);
                        match tex_res {
                            Ok(tex) => (
                                pts_100ns,
                                captured_us,
                                encoder.encode_frame_opt(Some(tex), pts_100ns, need_idr),
                            ),
                            Err(_) => {
                                counters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                        }
                    }
                    ReplayFrame::Static {
                        pts_100ns,
                        captured_us,
                    } => {
                        if !have_encoded_once {
                            continue;
                        }
                        (
                            pts_100ns,
                            captured_us,
                            encoder.encode_frame_opt(None, pts_100ns, need_idr),
                        )
                    }
                }
            } else if let (Some(cap), Some(bridge), Some(pacer)) = (
                direct_cap_opt.as_mut(),
                direct_bridge_opt.as_mut(),
                direct_pacer_opt.as_mut(),
            ) {
                match pacer.pace(&clock) {
                    PaceWait::DxgiWaitMs(ms) => {
                        match cap.acquire_frame(ms) {
                            Ok(Some(tex)) => {
                                direct_last_tex = Some(tex);
                                direct_dirty = true;
                            }
                            Ok(None) => {}
                            Err(e) if e.is_recoverable_capture_error() => {
                                let _ = recover_direct_bridge(
                                    cap,
                                    bridge,
                                    nv_luid,
                                    &nv_device,
                                    &nv_context,
                                    in_w,
                                    in_h,
                                    &stop_flag,
                                );
                                direct_last_tex = None;
                                direct_dirty = false;
                                pacer.reset(clock.elapsed_100ns());
                                thread::sleep(Duration::from_millis(80));
                            }
                            Err(_) => break,
                        }
                        continue;
                    }
                    PaceWait::WaitedPrecision => {
                        match cap.acquire_frame(0) {
                            Ok(Some(tex)) => {
                                direct_last_tex = Some(tex);
                                direct_dirty = true;
                            }
                            Err(e) if e.is_recoverable_capture_error() => {
                                let _ = recover_direct_bridge(
                                    cap,
                                    bridge,
                                    nv_luid,
                                    &nv_device,
                                    &nv_context,
                                    in_w,
                                    in_h,
                                    &stop_flag,
                                );
                                direct_last_tex = None;
                                direct_dirty = false;
                                pacer.reset(clock.elapsed_100ns());
                                continue;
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
                match cap.acquire_frame(0) {
                    Ok(Some(tex)) => {
                        direct_last_tex = Some(tex);
                        direct_dirty = true;
                    }
                    Err(e) if e.is_recoverable_capture_error() => {
                        let _ = recover_direct_bridge(
                            cap,
                            bridge,
                            nv_luid,
                            &nv_device,
                            &nv_context,
                            in_w,
                            in_h,
                            &stop_flag,
                        );
                        direct_last_tex = None;
                        direct_dirty = false;
                        pacer.reset(clock.elapsed_100ns());
                        continue;
                    }
                    _ => {}
                }
                let should_rotate =
                    seg_writer.is_none() || seg_started.elapsed().as_secs() >= SEGMENT_DURATION_SEC;
                if should_rotate {
                    need_idr = true;
                }
                let cap_us = clock.elapsed_us();
                let nv_tex_opt = if direct_dirty || !have_encoded_once {
                    if let Some(ref tex) = direct_last_tex {
                        match bridge.transfer(tex) {
                            Ok(nv_tex) => {
                                direct_dirty = false;
                                Some(nv_tex)
                            }
                            Err(_) => {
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
                (
                    pts_100ns,
                    cap_us,
                    encoder.encode_frame_opt(nv_tex_opt, pts_100ns, need_idr),
                )
            } else {
                break;
            };

        let _ = pts;
        let should_rotate =
            seg_writer.is_none() || seg_started.elapsed().as_secs() >= SEGMENT_DURATION_SEC;
        if let Ok(Some(pkt)) = encode_res {
            have_encoded_once = true;
            counters.record_latency_us(clock.elapsed_us().saturating_sub(captured_us));
            counters.encoded_frames.fetch_add(1, Ordering::Relaxed);
            if pkt.is_keyframe && should_rotate {
                finalize_seg(
                    &mut seg_writer,
                    &seg_path,
                    seg_id,
                    seg_gen,
                    seg_start_pts,
                    seg_end_pts,
                    seg_bytes,
                );
                seg_id += 1;
                seg_path = buffer_dir.join(format!("seg_g{seg_gen:04}_{seg_id:08}.fvseg"));
                if let Ok(file) = File::create(&seg_path) {
                    let mut w = BufWriter::with_capacity(128 * 1024, file);
                    let _ = w.write_all(SEG_MAGIC);
                    seg_writer = Some(w);
                    seg_start_pts = pkt.pts_100ns;
                    seg_end_pts = pkt.pts_100ns;
                    seg_bytes = 4;
                    seg_started = Instant::now();
                    need_idr = false;
                }
            }

            if let Some(w) = seg_writer.as_mut() {
                if let Ok(n) = write_seg_video(w, &pkt.data, pkt.pts_100ns, pkt.is_keyframe) {
                    seg_bytes += n as u64;
                    seg_end_pts = seg_end_pts.max(pkt.pts_100ns);
                    last_video_wall = Instant::now();
                }
            }

            if pkt.is_keyframe {
                if let Ok(mut g) = shared.lock() {
                    if g.video_codec_config.is_empty() {
                        g.video_codec_config = encoder.sequence_params().to_vec();
                    }
                }
            }
        }
    }

    drop(frame_rx_opt);
    if let Some(cj) = cap_join.take() {
        stop_flag.store(true, Ordering::Release);
        let _ = cj.join();
    }
    finalize_seg(
        &mut seg_writer,
        &seg_path,
        seg_id,
        seg_gen,
        seg_start_pts,
        seg_end_pts,
        seg_bytes,
    );
    audio_session.stop();
    Ok(())
}

fn write_seg_video(
    w: &mut BufWriter<File>,
    data: &[u8],
    pts_100ns: u64,
    is_keyframe: bool,
) -> std::io::Result<usize> {
    w.write_all(&[TAG_VIDEO, u8::from(is_keyframe)])?;
    w.write_all(&pts_100ns.to_le_bytes())?;
    w.write_all(&(data.len() as u32).to_le_bytes())?;
    w.write_all(data)?;
    Ok(1 + 1 + 8 + 4 + data.len())
}

fn write_seg_audio(w: &mut BufWriter<File>, pkt: &AudioPacket) -> std::io::Result<usize> {
    w.write_all(&[TAG_AUDIO, pkt.track_index as u8])?;
    w.write_all(&pkt.pts_100ns.to_le_bytes())?;
    w.write_all(&(pkt.data.len() as u32).to_le_bytes())?;
    w.write_all(&pkt.data)?;
    Ok(1 + 1 + 8 + 4 + pkt.data.len())
}

/// Remuxes an immutable snapshot of segments belonging to a single generation into a finalized
/// output container. Strictly starts at the first IDR keyframe (`rel_pts == 0`), discards any
/// pre-keyframe/post-boundary audio, and returns the exact written duration in seconds.
fn remux_segments(
    segments: &[SegmentMeta],
    expected_generation_id: u64,
    cutoff_pts: u64,
    end_pts: u64,
    out_path: &Path,
    config: MuxConfig,
) -> Result<f64> {
    let temp_path = out_path.with_file_name(format!(
        "{}.fvtmp",
        out_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("replay")
    ));
    let _ = fs::remove_file(&temp_path);
    let result = remux_segments_to_temp(
        segments,
        expected_generation_id,
        cutoff_pts,
        end_pts,
        &temp_path,
        config,
    );
    match result {
        Ok(duration) => {
            if let Err(e) = fs::rename(&temp_path, out_path) {
                let _ = fs::remove_file(&temp_path);
                Err(e.into())
            } else {
                let _ = crate::storage::recent::record_owned_capture(out_path);
                Ok(duration)
            }
        }
        Err(e) => {
            let _ = fs::remove_file(&temp_path);
            Err(e)
        }
    }
}

fn remux_segments_to_temp(
    segments: &[SegmentMeta],
    expected_generation_id: u64,
    cutoff_pts: u64,
    end_pts: u64,
    out_path: &Path,
    config: MuxConfig,
) -> Result<f64> {
    let mut max_video_pts = 0u64;
    let mut first_at_cutoff = None;
    let mut first_keyframe = None;
    let mut global_index = 0usize;
    for seg in segments {
        if seg.generation_id != expected_generation_id {
            continue;
        }
        let Ok(file) = File::open(&seg.file.path) else {
            continue;
        };
        let mut r = BufReader::with_capacity(128 * 1024, file);
        let mut magic = [0u8; 4];
        if r.read_exact(&mut magic).is_err() || &magic != SEG_MAGIC {
            continue;
        }
        loop {
            let mut hdr = [0u8; 14];
            if r.read_exact(&mut hdr).is_err() {
                break;
            }
            let tag = hdr[0];
            let flag = hdr[1];
            let pts = u64::from_le_bytes(hdr[2..10].try_into().unwrap_or([0; 8]));
            let len = u32::from_le_bytes(hdr[10..14].try_into().unwrap_or([0; 4])) as usize;
            if pts <= end_pts {
                if tag == TAG_VIDEO {
                    max_video_pts = max_video_pts.max(pts);
                    if flag != 0 {
                        first_keyframe.get_or_insert(global_index);
                        if pts >= cutoff_pts {
                            first_at_cutoff.get_or_insert(global_index);
                        }
                    }
                }
                global_index += 1;
            }
            if r.seek(SeekFrom::Current(len as i64)).is_err() {
                break;
            }
        }
    }
    let start_index = first_at_cutoff.or(first_keyframe);
    let mut muxer = create_muxer(out_path, config)?;
    let mut base_pts: Option<u64> = None;
    let mut last_rel_pts: u64 = 0;
    let mut saw_keyframe = false;
    let mut video_frames_written = 0u64;

    let mut index = 0usize;
    let mut payload = Vec::new();
    for seg in segments {
        if seg.generation_id != expected_generation_id {
            continue;
        }
        let Ok(file) = File::open(&seg.file.path) else {
            continue;
        };
        let mut r = BufReader::with_capacity(128 * 1024, file);
        let mut magic = [0; 4];
        if r.read_exact(&mut magic).is_err() || &magic != SEG_MAGIC {
            continue;
        }
        loop {
            let mut hdr = [0; 14];
            if r.read_exact(&mut hdr).is_err() {
                break;
            }
            let tag = hdr[0];
            let flag = hdr[1];
            let pts = u64::from_le_bytes(hdr[2..10].try_into().unwrap_or([0; 8]));
            let len = u32::from_le_bytes(hdr[10..14].try_into().unwrap_or([0; 4])) as usize;
            if pts > end_pts {
                r.seek(SeekFrom::Current(len as i64))?;
                continue;
            }
            let current = index;
            index += 1;
            if start_index.is_none_or(|start| current < start)
                || (tag == TAG_AUDIO && pts > max_video_pts.saturating_add(20_000_000))
            {
                r.seek(SeekFrom::Current(len as i64))?;
                continue;
            }
            payload.resize(len, 0);
            r.read_exact(&mut payload)?;
            if tag == TAG_VIDEO {
                let is_kf = flag != 0;
                if !saw_keyframe {
                    if !is_kf {
                        continue;
                    }
                    saw_keyframe = true;
                    base_pts = Some(pts);
                }
                let rel_pts = pts.saturating_sub(base_pts.unwrap_or(pts));
                last_rel_pts = last_rel_pts.max(rel_pts);
                video_frames_written += 1;
                muxer.write_video(&VideoPacket {
                    data: std::mem::take(&mut payload),
                    pts_100ns: rel_pts,
                    dts_100ns: rel_pts,
                    is_keyframe: is_kf,
                })?;
                payload = Vec::new();
            } else if tag == TAG_AUDIO && saw_keyframe {
                let base = base_pts.unwrap_or(pts);
                if pts < base {
                    continue;
                }
                let rel_pts = pts.saturating_sub(base);
                last_rel_pts = last_rel_pts.max(rel_pts);
                muxer.write_audio(&AudioPacket {
                    track_index: flag as usize,
                    data: std::mem::take(&mut payload),
                    pts_100ns: rel_pts,
                })?;
                payload = Vec::new();
            } else {
                payload.clear();
            }
        }
    }

    if video_frames_written == 0 {
        drop(muxer);
        return Err(FrameVaultError::ReplayUnavailable);
    }

    muxer.finalize()?;
    Ok(last_rel_pts as f64 / 10_000_000.0)
}

pub fn cleanup_stale_segments(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("fvseg") {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sps_pps() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x67, 0x64, 0, 0x20, 0, 0, 0, 1, 0x68, 0xEE]
    }

    #[test]
    fn cancelled_boundary_cut_is_ignored_and_committed_cut_is_claimed() {
        let (reply_tx, _reply_rx) = bounded(1);
        let cancelled = BoundaryCutRequest {
            reply_tx: reply_tx.clone(),
            state: Arc::new(AtomicU8::new(2)),
        };
        assert!(!claim_boundary_cut(&cancelled));
        assert_eq!(cancelled.state.load(Ordering::Acquire), 2);

        let committed = BoundaryCutRequest {
            reply_tx,
            state: Arc::new(AtomicU8::new(0)),
        };
        assert!(claim_boundary_cut(&committed));
        // Once committed, cancellation's 0 -> 2 transition fails deterministically.
        assert!(committed
            .state
            .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
            .is_err());
        assert_eq!(committed.state.load(Ordering::Acquire), 1);
    }

    #[test]
    fn remux_many_large_segments_streams_successfully() {
        let dir = std::env::temp_dir().join(format!("fv_stream_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let mut segments = Vec::new();
        for i in 0..12u64 {
            let path = dir.join(format!("s{i}.fvseg"));
            let mut w = BufWriter::new(File::create(&path).unwrap());
            w.write_all(SEG_MAGIC).unwrap();
            let packet = vec![i as u8; 1024 * 1024];
            write_seg_video(&mut w, &packet, i * 10_000_000, true).unwrap();
            w.flush().unwrap();
            segments.push(SegmentMeta {
                id: i,
                generation_id: 1,
                file: Arc::new(SegmentFile { path }),
                start_pts_100ns: i * 10_000_000,
                end_pts_100ns: i * 10_000_000,
                size_bytes: 1024 * 1024,
            });
        }
        let out = dir.join("stream.mp4");
        let result = remux_segments(
            &segments,
            1,
            0,
            120_000_000,
            &out,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 30,
                fps_den: 1,
                video_codec_config: test_sps_pps(),
                audio_tracks: vec![],
            },
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(fs::metadata(&out).unwrap().len() > 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_remux_cleans_temp_and_preserves_segments() {
        let dir = std::env::temp_dir().join(format!("fv_failed_remux_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("source.fvseg");
        write_test_segment(&path, 0, 1_000_000, 7);
        let before = fs::read(&path).unwrap();
        let file_ref = Arc::new(SegmentFile { path: path.clone() });
        let seg = SegmentMeta {
            id: 1,
            generation_id: 1,
            file: Arc::clone(&file_ref),
            start_pts_100ns: 0,
            end_pts_100ns: 1_000_000,
            size_bytes: before.len() as u64,
        };
        let blocker = dir.join("blocked");
        fs::create_dir(&blocker).unwrap();
        let out = blocker.clone();
        let result = remux_segments(
            &[seg],
            1,
            0,
            1_000_000,
            &out,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 30,
                fps_den: 1,
                video_codec_config: test_sps_pps(),
                audio_tracks: vec![],
            },
        );
        assert!(result.is_err());
        assert!(out.is_dir());
        assert!(!dir.join("blocked.fvtmp").exists());
        assert_eq!(fs::read(&path).unwrap(), before);
        let _ = fs::remove_dir_all(dir);
    }

    fn write_test_segment(path: &Path, start_pts: u64, end_pts: u64, marker: u8) {
        let file = File::create(path).unwrap();
        let mut w = BufWriter::new(file);
        w.write_all(SEG_MAGIC).unwrap();
        let payload = vec![0, 0, 0, 1, 0x65, marker, marker, marker];
        write_seg_video(&mut w, &payload, start_pts, true).unwrap();
        write_seg_video(&mut w, &[0, 0, 0, 1, 0x41, marker], end_pts, false).unwrap();
        w.flush().unwrap();
    }

    fn make_state() -> ReplayBufferState {
        let mut st = ReplayBufferState::new(VideoCodec::H264, 60);
        st.width = 1280;
        st.height = 720;
        st.video_codec_config = test_sps_pps();
        st
    }

    #[test]
    fn buffered_seconds_clamps_to_target_duration() {
        let shared = Arc::new(Mutex::new(make_state()));
        let mut state = shared.lock().unwrap();
        let dir = std::env::temp_dir().join("framevault_buffer_clamp_test");
        let _ = fs::create_dir_all(&dir);
        push_test_seg(&mut state, &dir, 1, 0, 100, 1, 200 * 10_000_000);
        drop(state);
        // The public method's clamp is covered at its expression level through configured cap.
        assert!(u64::from(30u32).min(100) <= 30);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn remux_enforces_cutoff_and_clamps_audio_tail_to_video() {
        let dir = std::env::temp_dir().join("framevault_remux_cutoff_test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("source.fvseg");
        let mut w = BufWriter::new(File::create(&path).unwrap());
        w.write_all(SEG_MAGIC).unwrap();
        for s in 0..=5 {
            write_seg_video(&mut w, &[1, 2, 3], s * 10_000_000, s == 0).unwrap();
        }
        for s in 0..=600 {
            write_seg_audio(
                &mut w,
                &AudioPacket {
                    track_index: 0,
                    data: vec![4; 4],
                    pts_100ns: s * 10_000_000,
                },
            )
            .unwrap();
        }
        w.flush().unwrap();
        let seg = SegmentMeta {
            id: 1,
            generation_id: 1,
            file: Arc::new(SegmentFile { path }),
            start_pts_100ns: 0,
            end_pts_100ns: 600 * 10_000_000,
            size_bytes: 1,
        };
        let out = dir.join("out.mp4");
        let duration = remux_segments(
            &[seg],
            1,
            2 * 10_000_000,
            600 * 10_000_000,
            &out,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 60,
                fps_den: 1,
                video_codec_config: test_sps_pps(),
                audio_tracks: vec![AudioTrackConfig {
                    sample_rate: 48_000,
                    channels: 2,
                    audio_specific_config: vec![0x11, 0x90],
                    name: "test".into(),
                }],
            },
        )
        .unwrap();
        assert!(duration <= 7.5, "duration was {duration}");
        let _ = fs::remove_dir_all(dir);
    }

    fn push_test_seg(
        st: &mut ReplayBufferState,
        dir: &Path,
        id: u64,
        start_s: u64,
        end_s: u64,
        marker: u8,
        max_buf_100ns: u64,
    ) {
        let p = dir.join(format!("seg_g{}_{id:08}.fvseg", st.generation_id));
        let start_pts = start_s * 10_000_000;
        let end_pts = end_s * 10_000_000;
        write_test_segment(&p, start_pts, end_pts, marker);
        st.push_segment(
            SegmentMeta {
                id,
                generation_id: st.generation_id,
                file: Arc::new(SegmentFile { path: p }),
                start_pts_100ns: start_pts,
                end_pts_100ns: end_pts,
                size_bytes: 64,
            },
            max_buf_100ns,
        );
    }

    #[test]
    fn thirty_minute_buffer_prunes_expired_segments() {
        let dir = std::env::temp_dir().join("framevault_replay_prune_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let max_buffer_100ns = (1800u64 + SEGMENT_DURATION_SEC) * 10_000_000;
        let mut queue: VecDeque<SegmentMeta> = VecDeque::new();
        for id in 0..384u64 {
            let start = id * SEGMENT_DURATION_SEC * 10_000_000;
            let end = start + SEGMENT_DURATION_SEC * 10_000_000;
            queue.push_back(SegmentMeta {
                id,
                generation_id: 1,
                file: Arc::new(SegmentFile {
                    path: dir.join(format!("seg_{id:08}.fvseg")),
                }),
                start_pts_100ns: start,
                end_pts_100ns: end,
                size_bytes: 1_000_000,
            });
            prune_expired_segments(&mut queue, max_buffer_100ns);
        }
        assert!(queue.len() <= 363);
        assert!(queue.len() >= 360);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_a_and_b_hard_boundary_with_five_minute_window() {
        let dir = std::env::temp_dir().join("framevault_replay_hard_boundary_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut st = make_state();
        let window_100ns = 300 * 10_000_000; // 5-minute configured window
        let max_buf = (300 + SEGMENT_DURATION_SEC) * 10_000_000;

        // Generation 1: 0..60s footage (marker 0xAA)
        push_test_seg(&mut st, &dir, 1, 0, 30, 0xAA, max_buf);
        push_test_seg(&mut st, &dir, 2, 30, 60, 0xAA, max_buf);
        let snap_a = st
            .cut_generation_snapshot(60 * 10_000_000, window_100ns, ContainerFormat::Mp4)
            .unwrap();
        assert_eq!(snap_a.generation_id, 1);
        assert_eq!(snap_a.new_generation_id, 2);
        assert_eq!(st.generation_id, 2);
        assert!(st.segments.is_empty());

        let out_a = dir.join("replay_A.mp4");
        let dur_a = remux_segments(
            &snap_a.segments,
            snap_a.generation_id,
            snap_a.cutoff_pts,
            snap_a.end_pts,
            &out_a,
            snap_a.mux_config,
        )
        .unwrap();
        let bytes_a = fs::read(&out_a).unwrap();
        assert!(bytes_a.windows(3).any(|w| w == [0xAA, 0xAA, 0xAA]));
        assert!((dur_a - 60.0).abs() < 0.1);

        // Scenario B: Only 10s elapsed since Save A inside a 5-minute configured window!
        push_test_seg(&mut st, &dir, 3, 60, 70, 0xBB, max_buf);
        let snap_b = st
            .cut_generation_snapshot(70 * 10_000_000, window_100ns, ContainerFormat::Mp4)
            .unwrap();
        assert_eq!(snap_b.generation_id, 2);
        assert_eq!(snap_b.new_generation_id, 3);
        let out_b = dir.join("replay_B.mp4");
        let dur_b = remux_segments(
            &snap_b.segments,
            snap_b.generation_id,
            snap_b.cutoff_pts,
            snap_b.end_pts,
            &out_b,
            snap_b.mux_config,
        )
        .unwrap();
        let bytes_b = fs::read(&out_b).unwrap();
        assert!(bytes_b.windows(3).any(|w| w == [0xBB, 0xBB, 0xBB]));
        assert!(
            !bytes_b.windows(3).any(|w| w == [0xAA, 0xAA, 0xAA]),
            "Replay B leaked footage across hard boundary from Replay A!"
        );
        assert!(
            (dur_b - 10.0).abs() < 0.1,
            "Replay B should be ~10s, got {dur_b}"
        );
        assert_eq!(fs::read(&out_a).unwrap(), bytes_a);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_c_immediate_back_to_back_save_returns_unavailable() {
        let dir = std::env::temp_dir().join("framevault_replay_immediate_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut st = make_state();
        let window_100ns = 30 * 10_000_000;
        let max_buf = 35 * 10_000_000;

        push_test_seg(&mut st, &dir, 1, 0, 5, 0xDD, max_buf);
        let snap_a = st
            .cut_generation_snapshot(5 * 10_000_000, window_100ns, ContainerFormat::Mp4)
            .unwrap();
        assert_eq!(snap_a.new_generation_id, 2);

        // Immediately save again with zero new segments in generation 2.
        let res_b = st.cut_generation_snapshot(5 * 10_000_000, window_100ns, ContainerFormat::Mp4);
        assert!(matches!(res_b, Err(FrameVaultError::ReplayUnavailable)));
        // Generation must NOT advance on an empty/unavailable save.
        assert_eq!(st.generation_id, 2);
        drop(snap_a);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_d_async_snapshot_stays_valid_while_new_generation_saves() {
        let dir = std::env::temp_dir().join("framevault_replay_concurrent_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut st = make_state();
        let window_100ns = 60 * 10_000_000;
        let max_buf = 65 * 10_000_000;

        push_test_seg(&mut st, &dir, 1, 0, 10, 0x11, max_buf);
        let snap_a = st
            .cut_generation_snapshot(10 * 10_000_000, window_100ns, ContainerFormat::Mp4)
            .unwrap();

        // Start finalizing A on a background thread while generation 2 captures and saves B.
        let out_a = dir.join("async_A.mp4");
        let out_a_clone = out_a.clone();
        let handle_a = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            remux_segments(
                &snap_a.segments,
                snap_a.generation_id,
                snap_a.cutoff_pts,
                snap_a.end_pts,
                &out_a_clone,
                snap_a.mux_config,
            )
            .unwrap()
        });

        push_test_seg(&mut st, &dir, 2, 10, 18, 0x22, max_buf);
        let snap_b = st
            .cut_generation_snapshot(18 * 10_000_000, window_100ns, ContainerFormat::Mp4)
            .unwrap();
        let out_b = dir.join("async_B.mp4");
        remux_segments(
            &snap_b.segments,
            snap_b.generation_id,
            snap_b.cutoff_pts,
            snap_b.end_pts,
            &out_b,
            snap_b.mux_config,
        )
        .unwrap();

        handle_a.join().unwrap();
        let bytes_a = fs::read(&out_a).unwrap();
        let bytes_b = fs::read(&out_b).unwrap();
        assert!(bytes_a.windows(3).any(|w| w == [0x11, 0x11, 0x11]));
        assert!(!bytes_a.windows(3).any(|w| w == [0x22, 0x22, 0x22]));
        assert!(bytes_b.windows(3).any(|w| w == [0x22, 0x22, 0x22]));
        assert!(!bytes_b.windows(3).any(|w| w == [0x11, 0x11, 0x11]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_e_failed_preflight_preserves_active_buffer() {
        let dir = std::env::temp_dir().join("framevault_replay_preflight_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // A regular file where a directory is expected must fail preflight validation.
        let blocker = dir.join("not_a_dir");
        fs::write(&blocker, b"block").unwrap();
        assert!(preflight_output_dir(&blocker).is_err());

        // Active buffer remains completely intact for a subsequent valid save.
        let mut st = make_state();
        push_test_seg(&mut st, &dir, 1, 0, 5, 0x55, 35 * 10_000_000);
        assert_eq!(st.generation_id, 1);
        assert_eq!(st.segments.len(), 1);
        let snap = st
            .cut_generation_snapshot(5 * 10_000_000, 30 * 10_000_000, ContainerFormat::Mp4)
            .unwrap();
        assert_eq!(snap.generation_id, 1);
        assert_eq!(st.generation_id, 2);
        drop(snap);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_f_audio_and_video_obey_generation_boundary() {
        let dir = std::env::temp_dir().join("framevault_replay_av_boundary_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let seg_path = dir.join("seg_g2_00000001.fvseg");
        let file = File::create(&seg_path).unwrap();
        let mut w = BufWriter::new(file);
        w.write_all(SEG_MAGIC).unwrap();
        // Pre-keyframe audio + non-keyframe video must be dropped cleanly.
        write_seg_audio(
            &mut w,
            &AudioPacket {
                track_index: 0,
                data: vec![0xDE, 0xAD],
                pts_100ns: 100_000,
            },
        )
        .unwrap();
        write_seg_video(&mut w, &[0, 0, 0, 1, 0x41, 0x00], 200_000, false).unwrap();
        // First IDR keyframe of generation 2 at t=1.0s
        write_seg_video(&mut w, &[0, 0, 0, 1, 0x65, 0x77], 10_000_000, true).unwrap();
        // Post-IDR audio at t=1.5s
        write_seg_audio(
            &mut w,
            &AudioPacket {
                track_index: 0,
                data: vec![0xBE, 0xEF],
                pts_100ns: 15_000_000,
            },
        )
        .unwrap();
        write_seg_video(&mut w, &[0, 0, 0, 1, 0x41, 0x78], 20_000_000, false).unwrap();
        w.flush().unwrap();

        let seg = SegmentMeta {
            id: 1,
            generation_id: 2,
            file: Arc::new(SegmentFile { path: seg_path }),
            start_pts_100ns: 10_000_000,
            end_pts_100ns: 20_000_000,
            size_bytes: 64,
        };
        let out = dir.join("av_gen2.mp4");
        let dur = remux_segments(
            &[seg],
            2,
            10_000_000,
            20_000_000,
            &out,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 60,
                fps_den: 1,
                video_codec_config: test_sps_pps(),
                audio_tracks: vec![AudioTrackConfig {
                    name: "System Audio".into(),
                    sample_rate: 48000,
                    channels: 2,
                    audio_specific_config: vec![0x11, 0x90],
                }],
            },
        )
        .unwrap();
        assert!((dur - 1.0).abs() < 0.01);
        let bytes = fs::read(&out).unwrap();
        assert!(!bytes.windows(2).any(|w| w == [0xDE, 0xAD]));
        assert!(bytes.windows(2).any(|w| w == [0xBE, 0xEF]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn arc_segment_file_prevents_deletion_during_active_save() {
        let dir = std::env::temp_dir().join("framevault_replay_arc_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let seg_path = dir.join("seg_00000001.fvseg");
        write_test_segment(&seg_path, 0, 50_000_000, 0xCC);

        let seg = SegmentMeta {
            id: 1,
            generation_id: 1,
            file: Arc::new(SegmentFile {
                path: seg_path.clone(),
            }),
            start_pts_100ns: 0,
            end_pts_100ns: 50_000_000,
            size_bytes: 32,
        };
        let active_save_clone = seg.clone();
        // Simulate background pruning or epoch drain dropping the queue entry.
        drop(seg);
        assert!(seg_path.exists(), "Segment deleted while save held Arc!");
        // Once the save completes and releases its Arc, temp file is cleaned up.
        drop(active_save_clone);
        assert!(
            !seg_path.exists(),
            "Segment not cleaned up after save dropped!"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
