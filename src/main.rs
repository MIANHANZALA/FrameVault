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

    if args.iter().any(|a| a == "--self-test") {
        init_console_tracing();
        run_self_test();
        return;
    }

    if args.iter().any(|a| a == "--benchmark") {
        init_console_tracing();
        run_benchmark();
        return;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter("framevault=info")
        .with_ansi(false)
        .try_init();

    let start_minimized = args.iter().any(|a| a == "--minimized");
    if let Err(err) = ui::run_gui(start_minimized) {
        eprintln!("FrameVault fatal UI error: {err}");
        std::process::exit(1);
    }
}

fn init_console_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("framevault=info")
        .try_init();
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

    // 5. Manual recording test (2s, H.264 MP4) + Media Foundation playback check
    let mut cfg = settings::AppSettings::default();
    cfg.recording.save_path = test_dir.to_string_lossy().to_string();
    cfg.recording.resolution = settings::ResolutionPreset::P1080;
    cfg.recording.fps = settings::FpsPreset::F60;
    cfg.recording.bitrate_mbps = 20;
    cfg.recording.codec = settings::VideoCodec::H264;
    cfg.recording.format = settings::ContainerFormat::Mp4;
    let controls = audio::SharedAudioControls::from_settings(&cfg.audio);
    match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
        Ok(sess) => {
            std::thread::sleep(Duration::from_secs(2));
            match sess.stop() {
                Ok(res) => {
                    println!(
                        "[OK] Recording (MP4/H.264): {} | {}s | {} bytes | captured={} dropped={}",
                        res.path.display(),
                        res.duration_sec,
                        res.bytes_written,
                        res.captured_frames,
                        res.dropped_frames
                    );
                    match storage::verify::verify_media_file(&res.path) {
                        Ok(v) => println!(
                            "[OK] Playback verify (H.264 MP4): {}x{}, {} sample(s) read via Media Foundation",
                            v.width, v.height, v.samples_read
                        ),
                        Err(e) => println!("[FAIL] Playback verify (H.264 MP4): {e}"),
                    }
                }
                Err(e) => println!("[FAIL] Recording finalize failed: {e}"),
            }
        }
        Err(e) => println!("[FAIL] Recording start failed: {e}"),
    }

    // 6. MKV recording test (2s, HEVC MKV)
    cfg.recording.codec = settings::VideoCodec::Hevc;
    cfg.recording.format = settings::ContainerFormat::Mkv;
    match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
        Ok(sess) => {
            std::thread::sleep(Duration::from_secs(2));
            match sess.stop() {
                Ok(res) => println!(
                    "[OK] Recording (MKV/HEVC): {} | {}s | {} bytes | captured={} dropped={}",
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

    // 7. AV1 MP4 recording test (when supported)
    if caps.as_ref().is_some_and(|c| c.supports_av1) {
        cfg.recording.codec = settings::VideoCodec::Av1;
        cfg.recording.format = settings::ContainerFormat::Mp4;
        match recording::RecordingSession::start(&cfg, std::sync::Arc::clone(&controls)) {
            Ok(sess) => {
                std::thread::sleep(Duration::from_secs(2));
                match sess.stop() {
                    Ok(res) => println!(
                        "[OK] Recording (MP4/AV1): {} | {}s | {} bytes | captured={} dropped={}",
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

    // 8. Instant Replay end-to-end test (buffer 6s, save MP4)
    cfg.replay.enabled = true;
    cfg.replay.duration_sec = 30;
    cfg.replay.resolution = settings::ResolutionPreset::P1080;
    cfg.replay.fps = settings::FpsPreset::F60;
    cfg.replay.bitrate_mbps = 20;
    cfg.replay.codec = settings::VideoCodec::H264;
    match replay::ReplayEngine::start(&cfg, controls) {
        Ok(engine) => {
            std::thread::sleep(Duration::from_secs(6));
            let buf_s = engine.buffered_seconds();
            let buf_mb = engine.buffer_disk_mb();
            match engine.save_replay(&test_dir, settings::ContainerFormat::Mp4) {
                Ok(path) => {
                    let sz = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    println!(
                        "[OK] Instant Replay saved: {} ({} bytes, buffered={}s, disk={} MB)",
                        path.display(),
                        sz,
                        buf_s,
                        buf_mb
                    );
                    match storage::verify::verify_media_file(&path) {
                        Ok(v) => println!(
                            "[OK] Playback verify (Replay MP4): {}x{}, {} sample(s) read via Media Foundation",
                            v.width, v.height, v.samples_read
                        ),
                        Err(e) => println!("[FAIL] Playback verify (Replay MP4): {e}"),
                    }
                }
                Err(e) => println!("[FAIL] Instant Replay save failed: {e}"),
            }
            engine.stop();
        }
        Err(e) => println!("[FAIL] Instant Replay start failed: {e}"),
    }

    let _ = std::fs::remove_dir_all(&test_dir);
    println!("=== SELF-TEST COMPLETE ===");
}

fn run_benchmark() {
    println!("=== FRAMEVAULT PERFORMANCE BENCHMARK ===");
    let mut sampler = performance::ProcessSampler::new();
    std::thread::sleep(Duration::from_millis(500));
    let idle = sampler.sample();
    println!(
        "IDLE: RAM={:.2} MB | CPU={:.2}%",
        idle.working_set_mb, idle.cpu_percent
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
            let elapsed = start.elapsed().as_secs_f64();
            match sess.stop() {
                Ok(res) => {
                    let fps = if elapsed > 0.0 {
                        res.captured_frames as f64 / elapsed
                    } else {
                        0.0
                    };
                    println!(
                        "RECORDING (5s 1080p60 HEVC): RAM={:.2} MB | CPU={:.2}% | GPU_3D={} | GPU_ENC={} | captured={} | dropped={} | effective_fps={:.1} | size={} bytes",
                        active.working_set_mb,
                        active.cpu_percent,
                        fmt_opt_pct(avg_3d),
                        fmt_opt_pct(avg_enc),
                        res.captured_frames,
                        res.dropped_frames,
                        fps,
                        res.bytes_written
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
            let cap = engine
                .counters
                .captured_frames
                .load(std::sync::atomic::Ordering::Relaxed);
            let drp = engine
                .counters
                .dropped_frames
                .load(std::sync::atomic::Ordering::Relaxed);
            println!(
                "INSTANT_REPLAY (5s 1080p60 HEVC): RAM={:.2} MB | CPU={:.2}% | GPU_3D={} | GPU_ENC={} | captured={} | dropped={}",
                rep_metrics.working_set_mb,
                rep_metrics.cpu_percent,
                fmt_opt_pct(avg_3d),
                fmt_opt_pct(avg_enc),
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
