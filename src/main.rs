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
