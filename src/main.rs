#![cfg_attr(
    all(not(debug_assertions), not(feature = "console")),
    windows_subsystem = "windows"
)]

mod app;
mod audio;
mod capture;
mod encoder;
mod error;
mod performance;
mod recording;
mod replay;
mod screenshot;
mod settings;
mod shortcuts;
mod storage;
mod tray;
mod ui;

use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--diagnose") {
        attach_parent_console();
        run_diagnose();
        return;
    }

    if args.iter().any(|a| a == "--self-test") {
        attach_parent_console();
        init_console_tracing();
        run_self_test();
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--capture-ui") {
        let out_dir = args
            .get(pos + 1)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("docs/screenshots"));
        if let Err(err) = ui::capture_ui_screenshots(&out_dir) {
            eprintln!("UI capture failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--benchmark-highfps") {
        attach_parent_console();
        init_console_tracing();
        run_benchmark_highfps();
        return;
    }

    if args.iter().any(|a| a == "--benchmark") {
        attach_parent_console();
        init_console_tracing();
        run_benchmark();
        return;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter("framevault=info")
        .with_ansi(false)
        .try_init();

    let _single_instance = match acquire_single_instance() {
        Some(guard) => guard,
        None => {
            restore_existing_window();
            return;
        }
    };

    let start_minimized = args.iter().any(|a| a == "--minimized");
    if let Err(err) = ui::run_gui(start_minimized) {
        eprintln!("FrameVault fatal UI error: {err}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
struct InstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn acquire_single_instance() -> Option<InstanceGuard> {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\FrameVault_SingleInstance_Mutex")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = windows::Win32::Foundation::CloseHandle(h);
            return None;
        }
        Some(InstanceGuard(h))
    }
}

#[cfg(windows)]
fn restore_existing_window() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("FrameVaultMainWindow"), None) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn init_console_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("framevault=info")
        .try_init();
}

#[cfg(windows)]
fn attach_parent_console() {
    extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

fn query_nvidia_driver_version() -> String {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=driver_version", "--format=csv,noheader"])
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout);
            if let Some(line) = s.lines().next() {
                let t = line.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
    }
    "Unknown (nvidia-smi unavailable)".to_string()
}

fn run_diagnose() {
    println!("=== FRAMEVAULT HARDWARE DIAGNOSTICS (v1.0.0) ===");
    let driver = query_nvidia_driver_version();

    let (status_str, gpu_line, api_line, h264, hevc, av1, vram_mb) =
        match encoder::detect_capabilities() {
            Ok(c) => (
                "SUPPORTED",
                c.adapter_name.clone(),
                format!("v{}", c.api_version_string()),
                c.supports_h264,
                c.supports_hevc,
                c.supports_av1,
                c.vram_mb,
            ),
            Err(e) => (
                "UNSUPPORTED",
                format!("Unavailable ({e})"),
                "N/A".to_string(),
                false,
                false,
                false,
                0,
            ),
        };

    println!("Compatibility Status : {status_str}");
    println!("NVIDIA GPU Model     : {gpu_line}");
    if vram_mb > 0 {
        println!("Dedicated VRAM       : {vram_mb} MB");
    }
    println!("NVIDIA Driver        : {driver}");
    println!("NVENC API            : {api_line}");
    println!("Codec H.264          : {}", if h264 { "Yes" } else { "No" });
    println!("Codec HEVC (H.265)   : {}", if hevc { "Yes" } else { "No" });
    println!("Codec AV1            : {}", if av1 { "Yes" } else { "No" });

    let mut optimus = false;
    println!("\nDisplays:");
    match capture::enumerate_displays() {
        Ok(displays) => {
            for d in &displays {
                if !d.is_nvidia_owned {
                    optimus = true;
                }
                println!(
                    "  - {} | {}x{} @ {} Hz | adapter='{}' | nvidia_owned={}",
                    d.device_name,
                    d.width,
                    d.height,
                    d.refresh_hz,
                    d.adapter_name,
                    d.is_nvidia_owned
                );
            }
        }
        Err(e) => println!("  [ERR] Failed to enumerate displays: {e}"),
    }

    let outs = audio::enumerate_output_devices();
    let ins = audio::enumerate_input_devices();
    println!(
        "\nAudio Devices: {} output(s), {} input(s)",
        outs.len(),
        ins.len()
    );

    println!("\n--- Copy & paste to submit hardware report ---");
    println!(
        "| `{gpu_line}` | `{driver}` | `{api_line}` | `{}` | `{}` | `{}` | `{}` | `{status_str}` |",
        if h264 { "Yes" } else { "No" },
        if hevc { "Yes" } else { "No" },
        if av1 { "Yes" } else { "No" },
        if optimus {
            "Optimus Hybrid"
        } else {
            "Direct dGPU"
        }
    );
    println!("=== DIAGNOSTICS COMPLETE ===");
}

fn run_self_test() {
    println!("=== FRAMEVAULT HARDWARE SELF-TEST ===");

    // 1. Displays & Optimus detection
    match capture::enumerate_displays() {
        Ok(displays) => {
            println!("[OK] Detected {} display(s):", displays.len());
            for d in &displays {
                println!(
                    "     - {} | {}x{} @ {} Hz | adapter='{}' (vendor=0x{:04X}, nvidia_owned={})",
                    d.device_name,
                    d.width,
                    d.height,
                    d.refresh_hz,
                    d.adapter_name,
                    d.adapter_vendor_id,
                    d.is_nvidia_owned
                );
            }
        }
        Err(e) => println!("[FAIL] Display enumeration failed: {e}"),
    }

    // 2. NVENC detection
    let caps = match encoder::detect_capabilities() {
        Ok(c) => {
            println!("[OK] NVENC GPU detected: {}", c.adapter_name);
            println!(
                "     VRAM={} MB | API=v{} | H.264={} | HEVC={} | AV1={}",
                c.vram_mb,
                c.api_version_string(),
                c.supports_h264,
                c.supports_hevc,
                c.supports_av1
            );
            Some(c)
        }
        Err(e) => {
            println!("[FAIL] NVENC detection failed: {e}");
            None
        }
    };

    // 3. Audio devices
    let outs = audio::enumerate_output_devices();
    let ins = audio::enumerate_input_devices();
    println!(
        "[OK] Audio devices: {} output(s), {} input(s)",
        outs.len(),
        ins.len()
    );

    // 4. Screenshot test
    let test_dir = std::env::temp_dir().join("framevault_selftest");
    let _ = std::fs::remove_dir_all(&test_dir);
    let _ = std::fs::create_dir_all(&test_dir);
    match screenshot::capture_screenshot("", &test_dir) {
        Ok(p) => {
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            println!("[OK] Screenshot captured: {} ({} bytes)", p.display(), sz);
        }
        Err(e) => println!("[FAIL] Screenshot capture failed: {e}"),
    }

    // 5. Manual recording test (2s, H.264 MP4 @ custom 4 Mbps) + Media Foundation video+audio playback check
    let mut cfg = settings::AppSettings::default();
    cfg.recording.save_path = test_dir.to_string_lossy().to_string();
    cfg.recording.resolution = settings::ResolutionPreset::P1080;
    cfg.recording.fps = settings::FpsPreset::F60;
    cfg.recording.bitrate_mbps = 4;
    cfg.recording.codec = settings::VideoCodec::H264;
    cfg.recording.format = settings::ContainerFormat::Mp4;
    let controls = audio::SharedAudioControls::from_settings(&cfg.audio);
    match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
        Ok(sess) => {
            std::thread::sleep(Duration::from_secs(2));
            match sess.stop() {
                Ok(res) => {
                    println!(
                        "[OK] Recording (MP4/H.264 @ 4 Mbps): {} | {}s | {} bytes | captured={} dropped={}",
                        res.path.display(),
                        res.duration_sec,
                        res.bytes_written,
                        res.captured_frames,
                        res.dropped_frames
                    );
                    match storage::verify::verify_media_file(&res.path) {
                        Ok(v) => println!(
                            "[OK] Playback verify (H.264 MP4): {}x{}, video={} sample(s), audio={} sample(s)",
                            v.width, v.height, v.samples_read, v.audio_samples_read
                        ),
                        Err(e) => println!("[FAIL] Playback verify (H.264 MP4): {e}"),
                    }
                }
                Err(e) => println!("[FAIL] Recording finalize failed: {e}"),
            }
        }
        Err(e) => println!("[FAIL] Recording start failed: {e}"),
    }

    // 6. MKV recording test (2s, HEVC MKV @ custom 8 Mbps)
    cfg.recording.bitrate_mbps = 8;
    cfg.recording.codec = settings::VideoCodec::Hevc;
    cfg.recording.format = settings::ContainerFormat::Mkv;
    match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
        Ok(sess) => {
            std::thread::sleep(Duration::from_secs(2));
            match sess.stop() {
                Ok(res) => println!(
                    "[OK] Recording (MKV/HEVC @ 8 Mbps): {} | {}s | {} bytes | captured={} dropped={}",
                    res.path.display(),
                    res.duration_sec,
                    res.bytes_written,
                    res.captured_frames,
                    res.dropped_frames
                ),
                Err(e) => println!("[FAIL] MKV finalize failed: {e}"),
            }
        }
        Err(e) => println!("[FAIL] MKV start failed: {e}"),
    }

    // 7. AV1 MP4 recording test (when supported, @ custom 6 Mbps)
    if caps.as_ref().is_some_and(|c| c.supports_av1) {
        cfg.recording.bitrate_mbps = 6;
        cfg.recording.codec = settings::VideoCodec::Av1;
        cfg.recording.format = settings::ContainerFormat::Mp4;
        match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
            Ok(sess) => {
                std::thread::sleep(Duration::from_secs(2));
                match sess.stop() {
                    Ok(res) => println!(
                        "[OK] Recording (MP4/AV1 @ 6 Mbps): {} | {}s | {} bytes | captured={} dropped={}",
                        res.path.display(),
                        res.duration_sec,
                        res.bytes_written,
                        res.captured_frames,
                        res.dropped_frames
                    ),
                    Err(e) => println!("[FAIL] AV1 finalize failed: {e}"),
                }
            }
            Err(e) => println!("[FAIL] AV1 start failed: {e}"),
        }
    }

    // 8. Instant Replay HARD BOUNDARY hardware tests (300s / 5-min configured duration)
    //    A: buffer ~6s -> Save A (MP4)
    //    B: immediate Save B right after A -> MUST return ReplayUnavailable (no stale footage)
    //    C: wait ~10s -> Save C (MP4) -> MUST be ~10s, distinct from A, A unchanged, gen advanced
    //    D: async save while capture continues -> wait ~6s -> Save D (MKV)
    cfg.replay.enabled = true;
    cfg.replay.duration_sec = 300;
    cfg.replay.resolution = settings::ResolutionPreset::P1080;
    cfg.replay.fps = settings::FpsPreset::F60;
    cfg.replay.bitrate_mbps = 12;
    cfg.replay.codec = settings::VideoCodec::H264;
    match replay::ReplayEngine::start(&cfg, controls) {
        Ok(engine) => {
            std::thread::sleep(Duration::from_secs(6));
            let res_a = engine.save_replay(&test_dir, settings::ContainerFormat::Mp4);
            let mut size_a_before = 0u64;
            match &res_a {
                Ok(info) => {
                    size_a_before = std::fs::metadata(&info.path).map(|m| m.len()).unwrap_or(0);
                    println!(
                        "[OK] Replay A saved: {} | gen {}->{} | dur={:.2}s | {size_a_before} bytes",
                        info.path.display(),
                        info.generation_id,
                        info.new_generation_id,
                        info.duration_sec
                    );
                }
                Err(e) => println!("[FAIL] Replay A save failed: {e}"),
            }

            // Immediate back-to-back Save B: must NOT leak old footage across boundary.
            match engine.save_replay(&test_dir, settings::ContainerFormat::Mp4) {
                Err(error::FrameVaultError::ReplayUnavailable) => {
                    println!(
                        "[OK] Replay B immediate save cleanly rejected (ReplayUnavailable, gen={})",
                        engine.generation_id()
                    );
                }
                Ok(info) => println!(
                    "[FAIL] Replay B immediate save unexpectedly succeeded: {} (dur={:.2}s)",
                    info.path.display(),
                    info.duration_sec
                ),
                Err(e) => println!("[FAIL] Replay B returned unexpected error: {e}"),
            }

            // Scenario B: wait ~10s inside a 300s (5-min) configured window -> Save C.
            std::thread::sleep(Duration::from_secs(10));
            let res_c = engine.save_replay(&test_dir, settings::ContainerFormat::Mp4);
            match (&res_a, &res_c) {
                (Ok(ia), Ok(ic)) => {
                    let size_a_after = std::fs::metadata(&ia.path).map(|m| m.len()).unwrap_or(0);
                    let size_c = std::fs::metadata(&ic.path).map(|m| m.len()).unwrap_or(0);
                    let distinct = ia.path != ic.path;
                    let a_unchanged = size_a_before == size_a_after;
                    let gen_advanced = ic.generation_id == ia.new_generation_id;
                    println!(
                        "[OK] Replay C saved: {} | gen {}->{} | dur={:.2}s | {size_c} bytes | distinct={distinct} | A_unchanged={a_unchanged} | gen_advanced={gen_advanced}",
                        ic.path.display(),
                        ic.generation_id,
                        ic.new_generation_id,
                        ic.duration_sec
                    );
                    if let Ok(va) = storage::verify::verify_media_file(&ia.path) {
                        println!(
                            "[OK] Playback verify (Replay A): {}x{}, video={}, audio={}",
                            va.width, va.height, va.samples_read, va.audio_samples_read
                        );
                    }
                    if let Ok(vc) = storage::verify::verify_media_file(&ic.path) {
                        println!(
                            "[OK] Playback verify (Replay C): {}x{}, video={}, audio={}",
                            vc.width, vc.height, vc.samples_read, vc.audio_samples_read
                        );
                    }
                }
                (_, Err(e)) => println!("[FAIL] Replay C save failed: {e}"),
                _ => {}
            }

            // Scenario D: async save while capture continues into the next generation.
            std::thread::sleep(Duration::from_secs(6));
            let (done_tx, done_rx) = crossbeam_channel::bounded(1);
            match engine.save_replay_async(&test_dir, settings::ContainerFormat::Mkv, move |r| {
                let _ = done_tx.send(r);
            }) {
                Ok(new_gen) => {
                    println!("[OK] Replay D async cut returned immediately (new_gen={new_gen})");
                    match done_rx.recv_timeout(Duration::from_secs(10)) {
                        Ok(Ok(id)) => {
                            let sz = std::fs::metadata(&id.path).map(|m| m.len()).unwrap_or(0);
                            println!(
                                "[OK] Replay D async finalized: {} | gen {}->{} | dur={:.2}s | {sz} bytes",
                                id.path.display(),
                                id.generation_id,
                                id.new_generation_id,
                                id.duration_sec
                            );
                        }
                        Ok(Err(e)) => println!("[FAIL] Replay D async finalize failed: {e}"),
                        Err(_) => println!("[FAIL] Replay D async finalize timed out"),
                    }
                }
                Err(e) => println!("[FAIL] Replay D async cut failed: {e}"),
            }

            engine.stop();
        }
        Err(e) => println!("[FAIL] Instant Replay start failed: {e}"),
    }

    // 9. Notification popup geometry verification against real monitor work area & DPI
    ui::notify::show_notification(
        ui::notify::NotifyKind::Success,
        "Instant Replay Saved",
        "FrameVault_Replay_2026-12-20_23-59-59_001.mp4 — New replay buffer started",
    );
    std::thread::sleep(Duration::from_millis(350));
    match ui::notify::verify_current_toast_geometry() {
        Some((wr, work, dpi)) => {
            let inside = wr.left >= work.left
                && wr.top >= work.top
                && wr.right <= work.right
                && wr.bottom <= work.bottom;
            let status = if inside { "OK" } else { "FAIL" };
            println!(
                "[{status}] Notification geometry: toast=({},{}..{},{}) size={}x{} | work=({},{}..{},{}) | dpi={dpi} | inside_work_area={inside}",
                wr.left,
                wr.top,
                wr.right,
                wr.bottom,
                wr.right - wr.left,
                wr.bottom - wr.top,
                work.left,
                work.top,
                work.right,
                work.bottom
            );
        }
        None => println!("[FAIL] Notification geometry could not be queried"),
    }

    let _ = std::fs::remove_dir_all(&test_dir);
    println!("=== SELF-TEST COMPLETE ===");
}

fn run_benchmark() {
    println!("=== FRAMEVAULT PERFORMANCE BENCHMARK ===");
    let nv_luid = encoder::detect_capabilities().ok().map(|c| c.adapter_luid);
    let gpu_mon = performance::GpuMonitor::start(nv_luid);
    let mut sampler = performance::ProcessSampler::new();
    std::thread::sleep(Duration::from_millis(1200));
    let idle = sampler.sample();
    let idle_gpu = gpu_mon.snapshot();
    println!(
        "IDLE: RAM={:.2} MB | CPU={:.2}% | NVML_GPU={:?}% | PDH_3D={:?}% (FV={:?}%) | NVENC={:?}% | DEC={:?}% | VRAM={:?}/{:?} MB",
        idle.working_set_mb,
        idle.cpu_percent,
        idle_gpu.gpu_total_pct,
        idle_gpu.gpu_3d_total_pct.map(|v| (v * 10.0).round() / 10.0),
        idle_gpu.gpu_3d_app_pct.map(|v| (v * 10.0).round() / 10.0),
        idle_gpu.encode_pct,
        idle_gpu.decode_pct,
        idle_gpu.vram_used_mb,
        idle_gpu.vram_total_mb
    );

    let test_dir = std::env::temp_dir().join("framevault_bench");
    let _ = std::fs::remove_dir_all(&test_dir);
    let _ = std::fs::create_dir_all(&test_dir);

    let mut cfg = settings::AppSettings::default();
    cfg.recording.save_path = test_dir.to_string_lossy().to_string();
    cfg.recording.resolution = settings::ResolutionPreset::P1080;
    cfg.recording.fps = settings::FpsPreset::F60;
    cfg.recording.bitrate_mbps = 30;
    cfg.recording.codec = settings::VideoCodec::Hevc;
    cfg.recording.format = settings::ContainerFormat::Mp4;

    let controls = audio::SharedAudioControls::from_settings(&cfg.audio);
    let start = Instant::now();
    match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
        Ok(sess) => {
            let (avg_3d, avg_enc) = sample_nvidia_for_5s();
            let active = sampler.sample();
            let rec_gpu = gpu_mon.snapshot();
            let elapsed = start.elapsed().as_secs_f64();
            match sess.stop() {
                Ok(res) => {
                    let fps = if elapsed > 0.0 {
                        res.captured_frames as f64 / elapsed
                    } else {
                        0.0
                    };
                    println!(
                        "RECORDING (5s 1080p60 HEVC): RAM={:.2} MB | CPU={:.2}% | SMI_3D={} | SMI_ENC={} | NVML_GPU={:?}% | NVML_ENC={:?}% | PDH_3D={:?}% (FV={:?}%) | VRAM={:?}/{:?} MB | captured={} | dropped={} | effective_fps={:.1}",
                        active.working_set_mb,
                        active.cpu_percent,
                        fmt_opt_pct(avg_3d),
                        fmt_opt_pct(avg_enc),
                        rec_gpu.gpu_total_pct,
                        rec_gpu.encode_pct,
                        rec_gpu.gpu_3d_total_pct.map(|v| (v * 10.0).round() / 10.0),
                        rec_gpu.gpu_3d_app_pct.map(|v| (v * 10.0).round() / 10.0),
                        rec_gpu.vram_used_mb,
                        rec_gpu.vram_total_mb,
                        res.captured_frames,
                        res.dropped_frames,
                        fps
                    );
                }
                Err(e) => println!("[FAIL] Benchmark stop failed: {e}"),
            }
        }
        Err(e) => println!("[FAIL] Benchmark start failed: {e}"),
    }

    // Instant Replay 5s benchmark
    cfg.replay.enabled = true;
    cfg.replay.duration_sec = 30;
    cfg.replay.resolution = settings::ResolutionPreset::P1080;
    cfg.replay.fps = settings::FpsPreset::F60;
    cfg.replay.bitrate_mbps = 30;
    cfg.replay.codec = settings::VideoCodec::Hevc;
    match replay::ReplayEngine::start(&cfg, controls) {
        Ok(engine) => {
            let (avg_3d, avg_enc) = sample_nvidia_for_5s();
            let rep_metrics = sampler.sample();
            let rep_gpu = gpu_mon.snapshot();
            let cap = engine
                .counters
                .captured_frames
                .load(std::sync::atomic::Ordering::Relaxed);
            let drp = engine
                .counters
                .dropped_frames
                .load(std::sync::atomic::Ordering::Relaxed);
            println!(
                "INSTANT_REPLAY (5s 1080p60 HEVC): RAM={:.2} MB | CPU={:.2}% | SMI_3D={} | SMI_ENC={} | NVML_GPU={:?}% | NVML_ENC={:?}% | PDH_3D={:?}% (FV={:?}%) | captured={} | dropped={}",
                rep_metrics.working_set_mb,
                rep_metrics.cpu_percent,
                fmt_opt_pct(avg_3d),
                fmt_opt_pct(avg_enc),
                rep_gpu.gpu_total_pct,
                rep_gpu.encode_pct,
                rep_gpu.gpu_3d_total_pct.map(|v| (v * 10.0).round() / 10.0),
                rep_gpu.gpu_3d_app_pct.map(|v| (v * 10.0).round() / 10.0),
                cap,
                drp
            );
            engine.stop();
        }
        Err(e) => println!("[FAIL] Instant Replay benchmark start failed: {e}"),
    }

    let _ = std::fs::remove_dir_all(&test_dir);
    println!("=== BENCHMARK COMPLETE ===");
}

struct Mp4TimingStats {
    video_frames: usize,
    video_dur_s: f64,
    audio_dur_s: f64,
    av_sync_ms: f64,
    avg_fps: f64,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}

fn analyze_mp4_timings(path: &std::path::Path) -> Option<Mp4TimingStats> {
    let data = std::fs::read(path).ok()?;
    // Locate top-level `moov` box.
    let mut pos = 0usize;
    let mut moov: &[u8] = &[];
    while pos + 8 <= data.len() {
        let mut sz = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let typ = &data[pos + 4..pos + 8];
        let hdr_len = if sz == 1 && pos + 16 <= data.len() {
            sz = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().ok()?) as usize;
            16
        } else {
            8
        };
        if sz < hdr_len || pos + sz > data.len() {
            break;
        }
        if typ == b"moov" {
            moov = &data[pos + hdr_len..pos + sz];
            break;
        }
        pos += sz;
    }
    if moov.is_empty() {
        return None;
    }

    fn find_boxes<'a>(buf: &'a [u8], target: &[u8; 4], out: &mut Vec<&'a [u8]>) {
        let mut i = 0usize;
        while i + 8 <= buf.len() {
            let sz = u32::from_be_bytes(buf[i..i + 4].try_into().unwrap_or([0; 4])) as usize;
            if sz < 8 || i + sz > buf.len() {
                break;
            }
            let typ = &buf[i + 4..i + 8];
            let body = &buf[i + 8..i + sz];
            if typ == target {
                out.push(body);
            } else if matches!(typ, b"trak" | b"mdia" | b"minf" | b"stbl") {
                find_boxes(body, target, out);
            }
            i += sz;
        }
    }

    let mut mdhds = Vec::new();
    find_boxes(moov, b"mdhd", &mut mdhds);
    let mut track_durs = Vec::new();
    for m in mdhds {
        if m.len() < 20 {
            continue;
        }
        let ver = m[0];
        let (ts, dur) = if ver == 0 && m.len() >= 20 {
            (
                u32::from_be_bytes(m[12..16].try_into().unwrap_or([0; 4])) as f64,
                u32::from_be_bytes(m[16..20].try_into().unwrap_or([0; 4])) as f64,
            )
        } else if ver == 1 && m.len() >= 32 {
            (
                u32::from_be_bytes(m[20..24].try_into().unwrap_or([0; 4])) as f64,
                u64::from_be_bytes(m[24..32].try_into().unwrap_or([0; 8])) as f64,
            )
        } else {
            continue;
        };
        if ts > 0.0 {
            track_durs.push(dur / ts);
        }
    }
    let video_dur_s = track_durs.first().copied().unwrap_or(0.0);
    let audio_dur_s = track_durs.get(1).copied().unwrap_or(video_dur_s);
    let av_sync_ms = (video_dur_s - audio_dur_s).abs() * 1000.0;

    let mut sttss = Vec::new();
    find_boxes(moov, b"stts", &mut sttss);
    let stts = sttss.first()?;
    if stts.len() < 8 {
        return None;
    }
    let count = u32::from_be_bytes(stts[4..8].try_into().ok()?) as usize;
    let mut durs_ms = Vec::new();
    let mut total_dur_ticks = 0u64;
    for k in 0..count {
        let off = 8 + k * 8;
        if off + 8 > stts.len() {
            break;
        }
        let sc = u32::from_be_bytes(stts[off..off + 4].try_into().ok()?);
        let sd = u32::from_be_bytes(stts[off + 4..off + 8].try_into().ok()?);
        total_dur_ticks += u64::from(sc) * u64::from(sd);
        for _ in 0..sc {
            durs_ms.push(sd as f64 / 90.0);
        }
    }
    if durs_ms.is_empty() || total_dur_ticks == 0 {
        return None;
    }
    let avg_fps = durs_ms.len() as f64 / (total_dur_ticks as f64 / 90_000.0);
    durs_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50_ms = durs_ms[durs_ms.len() / 2];
    let p95_ms = durs_ms[(durs_ms.len() * 95 / 100).min(durs_ms.len() - 1)];
    let max_ms = *durs_ms.last().unwrap_or(&0.0);
    Some(Mp4TimingStats {
        video_frames: durs_ms.len(),
        video_dur_s,
        audio_dur_s,
        av_sync_ms,
        avg_fps,
        p50_ms,
        p95_ms,
        max_ms,
    })
}

fn run_single_highfps_case(
    dir: &std::path::Path,
    label: &str,
    res: settings::ResolutionPreset,
    fps: u32,
    preset: settings::NvencPreset,
    bitrate_mbps: u32,
    gpu_mon: &performance::GpuMonitor,
    sampler: &mut performance::ProcessSampler,
) {
    let mut cfg = settings::AppSettings::default();
    cfg.recording.save_path = dir.to_string_lossy().to_string();
    cfg.recording.resolution = res;
    cfg.recording.fps = settings::FpsPreset::Custom;
    cfg.recording.custom_fps = fps;
    cfg.recording.preset = preset;
    cfg.recording.bitrate_mbps = bitrate_mbps;
    cfg.recording.codec = settings::VideoCodec::Hevc;
    cfg.recording.format = settings::ContainerFormat::Mp4;

    let controls = audio::SharedAudioControls::from_settings(&cfg.audio);
    let _ = sampler.sample();
    match recording::RecordingSession::start(&cfg, controls) {
        Ok(sess) => {
            std::thread::sleep(Duration::from_secs(3));
            let pm = sampler.sample();
            let gm = gpu_mon.snapshot();
            match sess.stop() {
                Ok(res_ok) => {
                    let mb_min = (res_ok.bytes_written as f64 / (1024.0 * 1024.0)) * 20.0;
                    if let Some(st) = analyze_mp4_timings(&res_ok.path) {
                        println!(
                            "{label:<24} | enc_fps={:>6.2} | p50={:>5.2}ms p95={:>5.2}ms max={:>5.2}ms | cap={} drop={} dup={} | lat={:.2}/{:.2}ms | av={:.1}ms | {:.1}MB/m | CPU={:.1}% RAM={:.0}MB GPU={:?}% ENC={:?}%",
                            st.avg_fps,
                            st.p50_ms,
                            st.p95_ms,
                            st.max_ms,
                            res_ok.captured_frames,
                            res_ok.dropped_frames,
                            res_ok.duplicated_frames,
                            res_ok.avg_latency_ms,
                            res_ok.max_latency_ms,
                            st.av_sync_ms,
                            mb_min,
                            pm.cpu_percent,
                            pm.working_set_mb,
                            gm.gpu_total_pct,
                            gm.encode_pct,
                        );
                    } else {
                        println!(
                            "{label:<24} | [WARN] MP4 timing parse failed | bytes={}",
                            res_ok.bytes_written
                        );
                    }
                    let _ = std::fs::remove_file(&res_ok.path);
                }
                Err(e) => println!("{label:<24} | [FAIL] stop: {e}"),
            }
        }
        Err(e) => println!("{label:<24} | [FAIL] start: {e}"),
    }
}

fn run_benchmark_highfps() {
    println!("=== FRAMEVAULT HIGH-FPS OPTIMUS BENCHMARK (3s per case, HEVC MP4) ===");
    let nv_luid = encoder::detect_capabilities().ok().map(|c| c.adapter_luid);
    let gpu_mon = performance::GpuMonitor::start(nv_luid);
    let mut sampler = performance::ProcessSampler::new();
    std::thread::sleep(Duration::from_millis(1200));

    let dir = std::env::temp_dir().join("framevault_bench_highfps");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);

    println!("\n-- Preset Comparison (P1..P4) --");
    for (res, res_name) in [
        (settings::ResolutionPreset::P1080, "1080p"),
        (settings::ResolutionPreset::P1440, "1440p"),
        (settings::ResolutionPreset::Native, "2560x1600"),
    ] {
        for (preset, p_name) in [
            (settings::NvencPreset::P1, "P1"),
            (settings::NvencPreset::P2, "P2"),
            (settings::NvencPreset::P3, "P3"),
            (settings::NvencPreset::P4, "P4"),
        ] {
            let lbl = format!("{res_name}@240 {p_name}");
            run_single_highfps_case(&dir, &lbl, res, 240, preset, 40, &gpu_mon, &mut sampler);
        }
    }

    println!("\n-- FPS Scaling (60/120/144/165/240 FPS, Preset P1) --");
    for (res, res_name) in [
        (settings::ResolutionPreset::P1080, "1080p"),
        (settings::ResolutionPreset::Native, "2560x1600"),
    ] {
        for fps in [60u32, 120, 144, 165, 240] {
            let lbl = format!("{res_name}@{fps} P1");
            run_single_highfps_case(
                &dir,
                &lbl,
                res,
                fps,
                settings::NvencPreset::P1,
                40,
                &gpu_mon,
                &mut sampler,
            );
        }
    }

    println!("\n-- Bitrate Matrix at Native 2560x1600 (40 / 60 / 80 Mbps, P1) --");
    for fps in [120u32, 240] {
        for mbps in [40u32, 60, 80] {
            let lbl = format!("2560x1600@{fps} {mbps}M");
            run_single_highfps_case(
                &dir,
                &lbl,
                settings::ResolutionPreset::Native,
                fps,
                settings::NvencPreset::P1,
                mbps,
                &gpu_mon,
                &mut sampler,
            );
        }
    }

    println!("\n-- Instant Replay Pipelined 2560x1600@240 P1 (40 Mbps, 5s buffer) --");
    let mut cfg = settings::AppSettings::default();
    cfg.replay.enabled = true;
    cfg.replay.duration_sec = 5;
    cfg.replay.resolution = settings::ResolutionPreset::Native;
    cfg.replay.fps = settings::FpsPreset::Custom;
    cfg.replay.custom_fps = 240;
    cfg.replay.preset = settings::NvencPreset::P1;
    cfg.replay.bitrate_mbps = 40;
    cfg.replay.codec = settings::VideoCodec::Hevc;
    let controls = audio::SharedAudioControls::from_settings(&cfg.audio);
    match replay::ReplayEngine::start(&cfg, controls) {
        Ok(engine) => {
            std::thread::sleep(Duration::from_secs(6));
            let pm = sampler.sample();
            let gm = gpu_mon.snapshot();
            match engine.save_replay(&dir, settings::ContainerFormat::Mp4) {
                Ok(info) => {
                    if let Some(st) = analyze_mp4_timings(&info.path) {
                        let mb_min = (std::fs::metadata(&info.path).map(|m| m.len()).unwrap_or(0)
                            as f64
                            / (1024.0 * 1024.0))
                            * (60.0 / st.video_dur_s.max(0.1));
                        println!(
                            "REPLAY 2560x1600@240 P1  | enc_fps={:>6.2} | p50={:>5.2}ms p95={:>5.2}ms max={:>5.2}ms | frames={} | av={:.1}ms | {:.1}MB/m | lat={:.2}/{:.2}ms | CPU={:.1}% RAM={:.0}MB GPU={:?}% ENC={:?}%",
                            st.avg_fps,
                            st.p50_ms,
                            st.p95_ms,
                            st.max_ms,
                            st.video_frames,
                            st.av_sync_ms,
                            mb_min,
                            engine.counters.avg_latency_ms(),
                            engine.counters.max_latency_ms(),
                            pm.cpu_percent,
                            pm.working_set_mb,
                            gm.gpu_total_pct,
                            gm.encode_pct,
                        );
                    }
                    if let Ok(v) = storage::verify::verify_media_file(&info.path) {
                        println!(
                            "[OK] MF verify (Replay 2560x1600@240): {}x{}, video={}, audio={}",
                            v.width, v.height, v.samples_read, v.audio_samples_read
                        );
                    }
                }
                Err(e) => println!("[FAIL] Replay save: {e}"),
            }
            engine.stop();
        }
        Err(e) => println!("[FAIL] Replay start: {e}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
    println!("=== HIGH-FPS BENCHMARK COMPLETE ===");
}

fn sample_nvidia_for_5s() -> (Option<f64>, Option<f64>) {
    let mut g3d_s = Vec::new();
    let mut genc_s = Vec::new();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_secs(1));
        if let Some((g3d, genc)) = query_nvidia_util() {
            g3d_s.push(g3d);
            genc_s.push(genc);
        }
    }
    let avg = |v: &[f64]| {
        if v.is_empty() {
            None
        } else {
            Some(v.iter().sum::<f64>() / v.len() as f64)
        }
    };
    (avg(&g3d_s), avg(&genc_s))
}

fn fmt_opt_pct(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.1}%"))
        .unwrap_or_else(|| "N/A".into())
}

fn query_nvidia_util() -> Option<(f64, f64)> {
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=utilization.gpu,utilization.encoder",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?;
    let mut parts = line.split(',').map(|s| s.trim().parse::<f64>().ok());
    Some((parts.next()??, parts.next()??))
}
