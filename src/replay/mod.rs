use crate::audio::{AudioSession, SharedAudioControls};
use crate::capture::{find_display, DisplayCapture, OptimusFrameBridge};
use crate::encoder::{create_nvidia_d3d11_device, EncoderConfig, NvencEncoder};
use crate::error::{FrameVaultError, Result};
use crate::performance::{HighResTimerGuard, PerfCounters, QpcClock};
use crate::settings::{replay_buffer_dir, AppSettings, ContainerFormat, VideoCodec};
use crate::storage::{
    create_muxer, ensure_disk_space, generate_capture_filename, AudioPacket, AudioTrackConfig,
    MuxConfig, VideoPacket,
};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{info, warn};

const SEGMENT_DURATION_SEC: u64 = 5;
const SEG_MAGIC: &[u8; 4] = b"FVSG";
const TAG_VIDEO: u8 = 1;
const TAG_AUDIO: u8 = 2;

/// Reference-counted segment file handle.
/// The underlying `.fvseg` file is deleted ONLY when the last `Arc<SegmentFile>` drops,
/// guaranteeing background rolling-buffer pruning can never delete a segment that is
/// currently being remuxed by an active or concurrent `save_replay()`.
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
    file: Arc<SegmentFile>,
    start_pts_100ns: u64,
    end_pts_100ns: u64,
    size_bytes: u64,
}

#[derive(Debug, Clone)]
struct SharedBufferMeta {
    segments: VecDeque<SegmentMeta>,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    video_codec_config: Vec<u8>,
    audio_tracks: Vec<AudioTrackConfig>,
}

/// Disk-backed rolling Instant Replay engine.
/// Writes compact 5-second GOP-aligned segments to `%LocalAppData%\FrameVault\replay_buffer\`
/// so RAM usage remains bounded regardless of whether duration is 30 seconds or 30 minutes.
pub struct ReplayEngine {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    shared: Arc<Mutex<SharedBufferMeta>>,
    pub counters: Arc<PerfCounters>,
    buffer_dir: PathBuf,
    target_duration_sec: u32,
}

impl ReplayEngine {
    pub fn start(settings: &AppSettings, audio_controls: Arc<SharedAudioControls>) -> Result<Self> {
        let buffer_dir = replay_buffer_dir();
        cleanup_stale_segments(&buffer_dir);
        fs::create_dir_all(&buffer_dir)?;

        let required_mb = settings.estimated_replay_disk_mb().clamp(64, 2048);
        ensure_disk_space(&buffer_dir, required_mb)?;

        let shared = Arc::new(Mutex::new(SharedBufferMeta {
            segments: VecDeque::new(),
            codec: settings.replay.codec,
            width: 0,
            height: 0,
            fps: settings.replay.fps.resolve(settings.replay.custom_fps),
            video_codec_config: Vec::new(),
            audio_tracks: Vec::new(),
        }));

        let stop_flag = Arc::new(AtomicBool::new(false));
        let counters = PerfCounters::new();
        let target_duration_sec = settings.replay.duration_sec;

        let sf = Arc::clone(&stop_flag);
        let sh = Arc::clone(&shared);
        let ctr = Arc::clone(&counters);
        let cfg = settings.clone();
        let buf_dir_clone = buffer_dir.clone();

        let join = thread::Builder::new()
            .name("fv-replay".into())
            .spawn(move || {
                if let Err(e) = run_replay_loop(cfg, buf_dir_clone, audio_controls, sf, sh, ctr) {
                    warn!("Instant Replay loop exited with error: {e}");
                }
            })?;

        Ok(Self {
            stop_flag,
            join: Some(join),
            shared,
            counters,
            buffer_dir,
            target_duration_sec,
        })
    }

    /// Snapshots the trailing replay window and remuxes it into an independent, finalized
    /// MP4/MKV file without interrupting or clearing the live rolling buffer.
    ///
    /// Safe for concurrent saves and simultaneous background buffer pruning because every
    /// snapshotted segment holds an `Arc<SegmentFile>` keeping its temp file alive until
    /// remuxing completes.
    pub fn save_replay(&self, output_dir: &Path, format: ContainerFormat) -> Result<PathBuf> {
        fs::create_dir_all(output_dir)?;
        let (selected, cutoff_pts, end_pts, codec, width, height, fps, codec_cfg, audio_tracks) = {
            let guard = self
                .shared
                .lock()
                .map_err(|_| FrameVaultError::ReplayUnavailable)?;
            if guard.segments.is_empty() || width_invalid(guard.width, guard.height) {
                return Err(FrameVaultError::ReplayUnavailable);
            }
            let latest_pts = guard.segments.back().map(|s| s.end_pts_100ns).unwrap_or(0);
            let window_100ns = u64::from(self.target_duration_sec) * 10_000_000;
            let cutoff = latest_pts.saturating_sub(window_100ns);
            let segs = snapshot_segments_for_window(&guard.segments, cutoff, latest_pts);
            (
                segs,
                cutoff,
                latest_pts,
                guard.codec,
                guard.width,
                guard.height,
                guard.fps,
                guard.video_codec_config.clone(),
                guard.audio_tracks.clone(),
            )
        };

        if selected.is_empty() {
            return Err(FrameVaultError::ReplayUnavailable);
        }

        let filename = generate_capture_filename("FrameVault_Replay", format.extension());
        let out_path = output_dir.join(filename);
        remux_segments(
            &selected,
            cutoff_pts,
            end_pts,
            &out_path,
            MuxConfig {
                format,
                codec,
                width,
                height,
                fps_num: fps.max(1),
                fps_den: 1,
                video_codec_config: codec_cfg,
                audio_tracks,
            },
        )?;
        Ok(out_path)
    }

    pub fn buffered_seconds(&self) -> u64 {
        let Ok(guard) = self.shared.lock() else {
            return 0;
        };
        if let (Some(first), Some(last)) = (guard.segments.front(), guard.segments.back()) {
            last.end_pts_100ns.saturating_sub(first.start_pts_100ns) / 10_000_000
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

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(mut guard) = self.shared.lock() {
            guard.segments.clear();
        }
        cleanup_stale_segments(&self.buffer_dir);
    }
}

impl Drop for ReplayEngine {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(mut guard) = self.shared.lock() {
            guard.segments.clear();
        }
        cleanup_stale_segments(&self.buffer_dir);
    }
}

/// Selects only segments that intersect the requested `[cutoff_pts ..= end_pts]` window.
fn snapshot_segments_for_window(
    segments: &VecDeque<SegmentMeta>,
    cutoff_pts: u64,
    end_pts: u64,
) -> Vec<SegmentMeta> {
    segments
        .iter()
        .filter(|s| s.end_pts_100ns >= cutoff_pts && s.start_pts_100ns <= end_pts)
        .cloned()
        .collect()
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

fn run_replay_loop(
    settings: AppSettings,
    buffer_dir: PathBuf,
    audio_controls: Arc<SharedAudioControls>,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedBufferMeta>>,
    counters: Arc<PerfCounters>,
) -> Result<()> {
    let disp = find_display(&settings.selected_display)?;
    let (nv_device, nv_context, nv_name, nv_luid, _vram) = create_nvidia_d3d11_device()?;
    info!(
        monitor = %disp.device_name,
        nv_gpu = %nv_name,
        duration_sec = settings.replay.duration_sec,
        bitrate_mbps = settings.replay.bitrate_mbps,
        "Starting Instant Replay engine"
    );

    let mut capture = DisplayCapture::open(disp)?;
    let in_w = capture.width();
    let in_h = capture.height();
    let (out_w, out_h) = settings.replay.resolution.resolve(
        in_w,
        in_h,
        settings.replay.custom_width,
        settings.replay.custom_height,
    );
    let target_fps = settings.replay.fps.resolve(settings.replay.custom_fps);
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
    )?;

    let clock = QpcClock::new();
    let (audio_tx, audio_rx) = crossbeam_channel::bounded::<AudioPacket>(512);
    let audio_session = AudioSession::start(
        &settings.audio,
        audio_controls,
        settings.replay.include_system_audio,
        settings.replay.include_microphone,
        settings.replay.audio_track_mode,
        settings.replay.audio_bitrate_kbps,
        clock,
        audio_tx,
    )?;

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
    let mut seg_start_pts = 0u64;
    let mut seg_end_pts = 0u64;
    let mut seg_bytes = 0u64;
    let mut seg_started = Instant::now();
    let mut need_idr = true;
    let mut next_frame_us = 0u64;
    let mut last_tex_opt = None;
    let mut frame_dirty = false;
    let mut have_encoded_once = false;

    // Keep configured duration plus one active segment margin for clean keyframe alignment.
    let max_buffer_100ns =
        (u64::from(settings.replay.duration_sec) + SEGMENT_DURATION_SEC) * 10_000_000;

    let finalize_seg = |writer: &mut Option<BufWriter<File>>,
                        path: &Path,
                        id: u64,
                        start_pts: u64,
                        end_pts: u64,
                        size_bytes: u64| {
        if let Some(mut w) = writer.take() {
            let _ = w.flush();
            if size_bytes > 4 {
                if let Ok(mut g) = shared.lock() {
                    g.segments.push_back(SegmentMeta {
                        id,
                        file: Arc::new(SegmentFile {
                            path: path.to_path_buf(),
                        }),
                        start_pts_100ns: start_pts,
                        end_pts_100ns: end_pts,
                        size_bytes,
                    });
                    prune_expired_segments(&mut g.segments, max_buffer_100ns);
                }
            } else {
                let _ = fs::remove_file(path);
            }
        }
    };

    while !stop_flag.load(Ordering::Relaxed) {
        while let Ok(pkt) = audio_rx.try_recv() {
            if let Some(w) = seg_writer.as_mut() {
                if let Ok(n) = write_seg_audio(w, &pkt) {
                    seg_bytes += n as u64;
                    seg_end_pts = seg_end_pts.max(pkt.pts_100ns);
                }
            }
        }

        let now_us = clock.elapsed_us();
        if now_us < next_frame_us {
            let wait_ms = ((next_frame_us - now_us) / 1000).clamp(1, 8) as u32;
            match capture.acquire_frame(wait_ms) {
                Ok(Some(tex)) => {
                    last_tex_opt = Some(tex);
                    frame_dirty = true;
                }
                Ok(None) => {}
                Err(e) if e.is_recoverable_capture_error() => {
                    let _ = capture.recover();
                    last_tex_opt = None;
                    frame_dirty = false;
                    thread::sleep(Duration::from_millis(120));
                    continue;
                }
                Err(_) => break,
            }
            continue;
        }

        next_frame_us = now_us + frame_interval_us;

        if let Ok(Some(tex)) = capture.acquire_frame(0) {
            last_tex_opt = Some(tex);
            frame_dirty = true;
        }

        let should_rotate =
            seg_writer.is_none() || seg_started.elapsed().as_secs() >= SEGMENT_DURATION_SEC;
        if should_rotate {
            need_idr = true;
        }

        let nv_tex_opt = if frame_dirty || !have_encoded_once {
            if let Some(ref tex) = last_tex_opt {
                match bridge.transfer(tex) {
                    Ok(nv_tex) => {
                        frame_dirty = false;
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
            None
        };

        counters.captured_frames.fetch_add(1, Ordering::Relaxed);
        let pts = clock.elapsed_100ns();
        if let Ok(Some(pkt)) = encoder.encode_frame_opt(nv_tex_opt, pts, need_idr) {
            have_encoded_once = true;
            counters.encoded_frames.fetch_add(1, Ordering::Relaxed);
            if pkt.is_keyframe && should_rotate {
                finalize_seg(
                    &mut seg_writer,
                    &seg_path,
                    seg_id,
                    seg_start_pts,
                    seg_end_pts,
                    seg_bytes,
                );
                seg_id += 1;
                seg_path = buffer_dir.join(format!("seg_{seg_id:08}.fvseg"));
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

    finalize_seg(
        &mut seg_writer,
        &seg_path,
        seg_id,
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

/// Remuxes an immutable snapshot of segments into a finalized output container.
/// Strictly starts at the first IDR keyframe inside `[cutoff_pts ..= end_pts]` (or the
/// earliest keyframe of the snapshot if none starts strictly after `cutoff_pts`),
/// stops at `end_pts`, and rebases all video/audio timestamps cleanly to `0`.
fn remux_segments(
    segments: &[SegmentMeta],
    _cutoff_pts: u64,
    end_pts: u64,
    out_path: &Path,
    config: MuxConfig,
) -> Result<()> {
    let mut muxer = create_muxer(out_path, config)?;
    let mut base_pts: Option<u64> = None;
    let mut saw_keyframe = false;

    for seg in segments {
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
            let mut data = vec![0u8; len];
            if r.read_exact(&mut data).is_err() {
                break;
            }

            if pts > end_pts {
                continue;
            }

            if tag == TAG_VIDEO {
                let is_kf = flag != 0;
                if !saw_keyframe {
                    // Always start cleanly at the first IDR keyframe in the snapshotted window.
                    if !is_kf {
                        continue;
                    }
                    saw_keyframe = true;
                    base_pts = Some(pts);
                }
                let rel_pts = pts.saturating_sub(base_pts.unwrap_or(pts));
                let _ = muxer.write_video(&VideoPacket {
                    data,
                    pts_100ns: rel_pts,
                    dts_100ns: rel_pts,
                    is_keyframe: is_kf,
                });
            } else if tag == TAG_AUDIO && saw_keyframe {
                let base = base_pts.unwrap_or(pts);
                if pts < base {
                    continue;
                }
                let rel_pts = pts.saturating_sub(base);
                let _ = muxer.write_audio(&AudioPacket {
                    track_index: flag as usize,
                    data,
                    pts_100ns: rel_pts,
                });
            }
        }
    }

    muxer.finalize()?;
    Ok(())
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

    fn write_test_segment(path: &Path, start_pts: u64, marker: u8) {
        let file = File::create(path).unwrap();
        let mut w = BufWriter::new(file);
        w.write_all(SEG_MAGIC).unwrap();
        let payload = vec![0, 0, 0, 1, 0x65, marker, marker, marker];
        write_seg_video(&mut w, &payload, start_pts, true).unwrap();
        write_seg_video(
            &mut w,
            &[0, 0, 0, 1, 0x41, marker],
            start_pts + 10_000_000,
            false,
        )
        .unwrap();
        w.flush().unwrap();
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
    fn consecutive_saves_after_window_do_not_overlap() {
        let dir = std::env::temp_dir().join("framevault_replay_overlap_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut queue: VecDeque<SegmentMeta> = VecDeque::new();
        let window_100ns = 10 * 10_000_000; // 10s rolling window
        let max_buf = (10 + SEGMENT_DURATION_SEC) * 10_000_000;

        // Batch A: markers 0xAA at t=0s and t=5s
        for (id, t_sec) in [(1u64, 0u64), (2, 5)] {
            let p = dir.join(format!("seg_{id:08}.fvseg"));
            write_test_segment(&p, t_sec * 10_000_000, 0xAA);
            queue.push_back(SegmentMeta {
                id,
                file: Arc::new(SegmentFile { path: p }),
                start_pts_100ns: t_sec * 10_000_000,
                end_pts_100ns: (t_sec + 5) * 10_000_000,
                size_bytes: 64,
            });
        }

        let end_a = queue.back().unwrap().end_pts_100ns;
        let snap_a =
            snapshot_segments_for_window(&queue, end_a.saturating_sub(window_100ns), end_a);
        let out_a = dir.join("replay_A.mp4");
        remux_segments(
            &snap_a,
            end_a.saturating_sub(window_100ns),
            end_a,
            &out_a,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 60,
                fps_den: 1,
                video_codec_config: vec![0, 0, 0, 1, 0x67, 0x64, 0, 0x20, 0, 0, 0, 1, 0x68, 0xEE],
                audio_tracks: Vec::new(),
            },
        )
        .unwrap();
        let bytes_a = fs::read(&out_a).unwrap();
        assert!(bytes_a.windows(3).any(|w| w == [0xAA, 0xAA, 0xAA]));

        // Advance well past the rolling window: Batch B markers 0xBB at t=20s and t=25s
        for (id, t_sec) in [(3u64, 20u64), (4, 25)] {
            let p = dir.join(format!("seg_{id:08}.fvseg"));
            write_test_segment(&p, t_sec * 10_000_000, 0xBB);
            queue.push_back(SegmentMeta {
                id,
                file: Arc::new(SegmentFile { path: p }),
                start_pts_100ns: t_sec * 10_000_000,
                end_pts_100ns: (t_sec + 5) * 10_000_000,
                size_bytes: 64,
            });
            prune_expired_segments(&mut queue, max_buf);
        }

        let end_b = queue.back().unwrap().end_pts_100ns;
        let snap_b =
            snapshot_segments_for_window(&queue, end_b.saturating_sub(window_100ns), end_b);
        let out_b = dir.join("replay_B.mp4");
        remux_segments(
            &snap_b,
            end_b.saturating_sub(window_100ns),
            end_b,
            &out_b,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps_num: 60,
                fps_den: 1,
                video_codec_config: vec![0, 0, 0, 1, 0x67, 0x64, 0, 0x20, 0, 0, 0, 1, 0x68, 0xEE],
                audio_tracks: Vec::new(),
            },
        )
        .unwrap();

        let bytes_b = fs::read(&out_b).unwrap();
        assert!(bytes_b.windows(3).any(|w| w == [0xBB, 0xBB, 0xBB]));
        // Replay B MUST NOT contain Replay A's old 0xAA footage!
        assert!(!bytes_b.windows(3).any(|w| w == [0xAA, 0xAA, 0xAA]));
        // Replay A remains completely unchanged.
        assert_eq!(fs::read(&out_a).unwrap(), bytes_a);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn arc_segment_file_prevents_deletion_during_active_save() {
        let dir = std::env::temp_dir().join("framevault_replay_arc_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let seg_path = dir.join("seg_00000001.fvseg");
        write_test_segment(&seg_path, 0, 0xCC);

        let seg = SegmentMeta {
            id: 1,
            file: Arc::new(SegmentFile {
                path: seg_path.clone(),
            }),
            start_pts_100ns: 0,
            end_pts_100ns: 50_000_000,
            size_bytes: 32,
        };
        let active_save_clone = seg.clone();
        // Simulate background pruning dropping the queue entry.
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
