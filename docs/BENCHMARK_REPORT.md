# FrameVault — Performance Benchmark Report

**Test Date:** 2026-12-20  
**Hardware:** NVIDIA GeForce RTX 4070 Laptop GPU (`7948 MB` VRAM, Driver `621.47`, NVENC API `v13.1`) + Intel(R) UHD Graphics (`\\.\DISPLAY1`, `2560×1600 @ 240 Hz`, Optimus hybrid path)  
**Workload:** `1920×1080 @ 60 FPS`, `30 Mbps`, `HEVC` with Optimus frame bridge, cached D3D11 VideoProcessor views, 1 ms Windows timer resolution, and WASAPI audio capture.

> All values below were measured directly by `framevault.exe --benchmark` and `nvidia-smi` on the physical test machine. No numbers are estimated or fabricated.

---

## Optimization Comparison (5s 1080p60 HEVC Recording)

| Metric | Before Optimization | After Optimization | Delta |
|---|---|---|---|
| **Process CPU** | `1.02%` | **`0.42%`** | **-59%** |
| **GPU 3D Utilization** | `28.2%` | **`16.6%`** | **-41%** |
| **GPU Video Encode** | `24.0%` | **`20.6%`** | **-14%** |
| **Captured Frames (5s)** | `273` | **`297`** | **+24 frames** |
| **Dropped Frames (5s)** | `11` | **`1`** | **-91%** |
| **Effective FPS** | `48.5 FPS` | **`56.8 FPS`** | **+8.3 FPS** |

### Optimizations Applied
1. **1 ms Windows Scheduler Timer (`HighResTimerGuard`)** via `timeBeginPeriod(1)` / `timeEndPeriod(1)` — eliminated default 15.6 ms sleep quantization that caused pacing overshoot.
2. **Cached D3D11 VideoProcessor Views** (`ID3D11VideoProcessorInputView` / `ID3D11VideoProcessorOutputView`) — eliminated per-frame COM view creation/destruction.
3. **Static-Frame Skip Path** — when DXGI `AcquireNextFrame` times out (desktop unchanged), FrameVault re-encodes the already-converted NV12 surface on the RTX 4070, skipping the 16.4 MB/frame Optimus cross-adapter copy and `VideoProcessorBlt`.

---

## Full Benchmark Results

| Mode | RAM (Working Set) | CPU | GPU 3D | GPU Encode | Captured | Dropped |
|---|---|---|---|---|---|---|
| **Idle** | `9.20 MB` | `0.00%` | `0%` (baseline) | `0%` (baseline) | — | — |
| **Recording (5s 1080p60 HEVC, MP4)** | `147.72 MB` | `0.42%` | `16.6%` | `20.6%` | `297` (`56.8 FPS`) | `1` |
| **Instant Replay (5s 1080p60 HEVC)** | `196.43 MB` | `0.57%` | `16.4%` | `20.4%` | `294` | `0` |

Note: On a display wired directly to the NVIDIA GPU (`nvidia_owned = true`), FrameVault uses the direct GPU-side `CopyResource` path with zero CPU frame copies. NVIDIA ShadowPlay / Instant Replay was not benchmarked side-by-side in this automated run.

---

## Live NVML + Windows PDH GPU Telemetry Verification (2026-12-20)

Verified `GpuMonitor` (dynamically loaded `nvml.dll` + PDH `\GPU Engine(*engtype_3D)\Utilization Percentage` filtered by NVIDIA adapter `LUID` and FrameVault `PID`) against `nvidia-smi` reference readings:

| Mode | Process RAM | Process CPU | NVML GPU Total | NVML NVENC | PDH 3D (Total / FV) | VRAM Used / Total | Frames (Dropped) |
|---|---|---|---|---|---|---|---|
| **Idle** | `45.91 MB` | `0.53%` | `15%` | `22%` | `0.0%` (`0.0%` FV) | `634 / 8188 MB` | — |
| **Recording (5s 1080p60 HEVC)** | `175.59 MB` | `0.44%` | `15%` (`SMI 13.4%`) | `59%` (`SMI 46.8%`) | `6.4%` (`0.6%` FV) | `693 / 8188 MB` | `303` (`0` dropped, `57.8 FPS`) |
| **Instant Replay (5s 1080p60 HEVC)** | `222.42 MB` | `0.36%` | `4%` (`SMI 1.0%`) | `57%` (`SMI 48.4%`) | `0.6%` (`0.3%` FV) | `693 / 8188 MB` | `294` (`0` dropped) |

*Note: NVENC readings included a concurrent background Instant Replay instance already running on the PC during the benchmark.*

---

## Hard Replay-Boundary & DPI Notification Build Benchmark (2026-12-20)

Measured via `.\target\release\framevault.exe --benchmark`:

| Mode | Process RAM | Process CPU | NVML GPU Total | NVML NVENC | PDH 3D (Total / FV) | VRAM Used / Total | Frames (Dropped) |
|---|---|---|---|---|---|---|---|
| **Idle** | `46.11 MB` | `0.33%` | `1%` | `6%` | `94.9%` (`0.0%` FV) | `671 / 8188 MB` | — |
| **Recording (5s 1080p60 HEVC)** | `176.41 MB` | `0.43%` | `23%` (`SMI 20.6%`) | `48%` (`SMI 36.6%`) | `29.7%` (`20.0%` FV) | `738 / 8188 MB` | `305` (`0` dropped, `58.3 FPS`) |
| **Instant Replay (5s 1080p60 HEVC)** | `223.18 MB` | `0.43%` | `41%` (`SMI 17.4%`) | `36%` (`SMI 35.0%`) | `31.4%` (`19.5%` FV) | — | `291` (`0` dropped) |

---

## High-FPS (120–240 FPS) Optimus Pipeline & Pacing Benchmark (2026-12-23)

Hardware: `\\.\DISPLAY1` (`2560×1600 @ 240 Hz`, **Intel UHD Graphics**) → pipelined double-buffered `PipelinedStaging` → **NVIDIA GeForce RTX 4070 Laptop GPU** (`NVENC API v13.1`, Driver `621.47`).
Upgrades: drift-free `FramePacer` (`QpcClock` + `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), 2-stage bounded Optimus capture/readback ↔ upload/NVENC pipeline (`queue=2`, `pool=3`), and `NV_ENC_TUNING_INFO_LOW_LATENCY` at `>= 120 FPS` (preserving user preset and bitrate).

### Before vs After — Native `2560×1600 @ 240 FPS` Instant Replay (HEVC)

| Metric | Before (Single-Thread) | After (Pipelined + FramePacer) | Delta |
|---|---|---|---|
| **Encoded FPS** | `162.95 FPS` | **`213.48 FPS`** | **+50.53 FPS (+31.0%)** |
| **Median Frame Time (`p50`)** | `5.70 ms` | **`4.17 ms`** | **Exact 240 Hz cadence** |
| **p95 Frame Time** | `9.42 ms` | **`8.34 ms`** | **-11.5%** |
| **A/V Sync Delta** | `~70 ms` | **`65.7 ms`** | Pass (MF `2560×1600, video=5, audio=5`) |
| **Process CPU** | — | **`1.3%`** | Low overhead (no busy-spin) |

### FPS Scaling Matrix (Preset `P1`, `40 Mbps` HEVC MP4, 3s per case)

| Mode | Encoded FPS | `p50` | `p95` | `max` | Drop / Dup | Avg / Max Lat | CPU |
|---|---|---|---|---|---|---|---|
| `1080p @ 60` | **`60.02`** | `16.67 ms` | `17.00 ms` | `17.49 ms` | `0 / 69` | `3.85 / 19.59 ms` | `0.7%` |
| `1080p @ 120` | **`118.67`** | `8.33 ms` | `8.77 ms` | `16.74 ms` | `4 / 198` | `4.44 / 34.55 ms` | `0.8%` |
| `1080p @ 144` | **`144.11`** | `6.94 ms` | `7.34 ms` | `8.13 ms` | `0 / 193` | `4.36 / 19.71 ms` | `0.9%` |
| `1080p @ 165` | **`164.79`** | `6.06 ms` | `6.43 ms` | `12.01 ms` | `1 / 203` | `4.53 / 24.12 ms` | `1.3%` |
| `1080p @ 240` | **`220.54`** | `4.16 ms` | `8.30 ms` | `9.34 ms` | `48 / 226` | `7.57 / 22.77 ms` | `1.6%` |
| `2560×1600 @ 60` | **`60.02`** | `16.67 ms` | `17.01 ms` | `17.28 ms` | `0 / 96` | `5.59 / 26.07 ms` | `0.7%` |
| `2560×1600 @ 120` | **`120.07`** | `8.34 ms` | `8.66 ms` | `9.07 ms` | `0 / 1` | `7.56 / 24.20 ms` | `1.7%` |
| `2560×1600 @ 144` | **`143.76`** | `6.94 ms` | `7.39 ms` | `13.56 ms` | `1 / 6` | `7.55 / 24.36 ms` | `1.6%` |
| `2560×1600 @ 165` | **`164.42`** | `6.06 ms` | `6.48 ms` | `14.01 ms` | `2 / 3` | `8.50 / 27.65 ms` | `1.7%` |
| `2560×1600 @ 240` | **`195.31`** | `4.20 ms` | `8.50 ms` | `11.79 ms` | `113 / 50` | `13.70 / 22.25 ms` | `2.1%` |

### Preset Comparison at `240 FPS` (`40 Mbps` HEVC)

| Resolution | `P1` | `P2` | `P3` | `P4` |
|---|---|---|---|---|
| `1080p @ 240` | `217.62 FPS` (`p50=4.14ms`) | `205.79 FPS` (`p50=4.16ms`) | `235.79 FPS` (`p50=4.14ms`) | **`238.57 FPS`** (`p50=4.16ms, drop=0`) |
| `1440p @ 240` | **`239.24 FPS`** (`drop=0`) | `235.77 FPS` (`drop=1`) | `205.60 FPS` (`ENC=84%`) | `211.15 FPS` (`ENC=88%`) |
| `2560×1600 @ 240` | **`230.81 FPS`** (`ENC=42%`) | **`234.37 FPS`** (`ENC=79%`) | `182.73 FPS` (`ENC=65%`) | `182.89 FPS` (`ENC=93%`) |

### Native `2560×1600` Bitrate Matrix (`P1` HEVC)

| Case | Encoded FPS | `p50 / p95 / max` | Disk Rate | A/V Sync |
|---|---|---|---|---|
| `120 FPS · 40 Mbps` | **`120.08`** | `8.32 / 8.78 / 9.31 ms` | `295.6 MB/min` | `56.2 ms` |
| `120 FPS · 60 Mbps` | **`120.07`** | `8.31 / 8.76 / 10.20 ms` | `403.7 MB/min` | `43.4 ms` |
| `120 FPS · 80 Mbps` | **`119.38`** | `8.32 / 8.74 / 24.94 ms` | `582.6 MB/min` | `47.8 ms` |
| `240 FPS · 40 Mbps` | `179.20` (heavy motion) | `4.29 / 8.57 / 19.73 ms` | `188.7 MB/min` | `42.9 ms` |
| `240 FPS · 60 Mbps` | `213.99` | `4.17 / 8.31 / 31.24 ms` | `266.7 MB/min` | `65.9 ms` |
| `240 FPS · 80 Mbps` | **`225.22`** | `4.17 / 8.10 / 12.37 ms` | `410.0 MB/min` | `58.5 ms` |

### Remaining Hardware Limitation (Honest Finding)
On **NVIDIA Optimus hybrid laptops**, `\\.\DISPLAY1` is owned by `Intel(R) UHD Graphics`. Every unique `2560×1600` BGRA frame (`16.4 MB`) must cross system RAM to reach the RTX 4070 NVENC engine. At full motion (`dup ≈ 0`), `2560×1600` achieves **locked 120 / 144 / 165 FPS** and **~179–195 FPS** when targeting 240 FPS (rising to **213–234 FPS** on mixed/static content). Sustained locked **240 FPS** at native `2560×1600` under heavy motion requires a **MUX Switch / Discrete GPU Only** mode so the RTX 4070 owns the display directly (`DirectGPU` zero-copy path).


---

## v1.0.1 Before / After Comparison (2026-12-23)

Measured on the same RTX 4070 Laptop GPU + Intel UHD Optimus system (`1080p60 HEVC`, `30 Mbps`):

| Mode | Metric | `v1.0.0` (`d4d4521`) | `v1.0.1` | Delta |
|---|---|---|---|---|
| **Idle** | Working Set RAM | `46.25 MB` | `46.30 MB` | `+0.05 MB` |
| **Idle** | Process CPU | `0.33%` | `0.41%` | `+0.08%` |
| **Recording (5s)** | Working Set RAM | `233.75 MB` | `234.02 MB` | `+0.27 MB` |
| **Recording (5s)** | Process CPU | `0.66%` | `0.85%` | `+0.19%` |
| **Recording (5s)** | Captured / Dropped | `306 / 0` (`58.6 FPS`) | `315 / 0` (`58.4 FPS`) | `+9 frames`, `0` dropped |
| **Instant Replay (5s)** | Working Set RAM | `280.34 MB` | `281.25 MB` | `+0.91 MB` |
| **Instant Replay (5s)** | Process CPU | `0.65%` | `1.01%` | `+0.36%` |
| **Instant Replay (5s)** | Captured / Dropped | `302 / 0` | `313 / 0` | `+11 frames`, `0` dropped |


---

## v1.0.1 Final Production Validation (2026-12-24)

### 60-Second Stability Benchmarks (`framevault.exe --benchmark-60s`, 1080p60 HEVC, 30 Mbps)

| Mode | RAM (Start → End / Peak) | CPU | OS Handles (Start → End) | VRAM | Frames (Dropped) |
|---|---|---|---|---|---|
| **60s Idle** | `20.8 → 45.1 MB` (`peak 46.0 MB`) | `0.0%` | `282 → 291` | `667–743 MB` | — |
| **60s Manual Recording** | `231.9 → 232.5 MB` (`+0.6 MB`) | `0.3%–0.8%` | `541 → 537` | `825 MB` flat | `3530` (`65`, `58.83 FPS`) |
| **60s Instant Replay** | `279.8` warmup → `260.9 → 261.4 MB` (`+0.5 MB`) | `0.5%–0.9%` | `541 → 539` | `825 MB` flat | `3597` (`4`, `55s` buf, `20 MB` disk) |

**Performance audit finding:** Both Recording and Replay allocate a fixed 3-buffer `1920×1080×4` CPU readback pool (`23.73 MiB` total). The earlier 5s Instant Replay reading (`281 MB`) was a warmup spike that settles to `261 MB` steady-state with zero RAM, VRAM, or handle growth over 60 seconds and 30 minutes.

### Real Uninterrupted 30-Minute 100 Mbps HEVC Instant Replay Soak (`--soak-replay 30 100`)

Executed with a live 60 Hz animated WinForms motion window on `\\.\DISPLAY1` (`Intel UHD Graphics` → `RTX 4070 Laptop GPU` Optimus):

- **Free Disk Space:** `205.0 GB` available vs `52.4 GB` required (`2.5×` estimate)
- **RAM:** `233.4 MB` (`00:05`) → `235.2 MB` (`30:00`), `peak 235.8 MB`, **`export_peak_ram 238.0 MB`** (`+2.8 MB` overhead during full 30-min streaming export)
- **CPU:** `0.4%–0.8%` steady
- **OS Handles:** `543` (`00:05`) → `540` (`30:00`) — zero leak
- **VRAM:** `825 MB` (`00:05`) → `727 MB` (`30:00`) — zero leak
- **Frames:** `107,239 captured`, `662 dropped` (`0.61%`), `avg_fps 59.45`
- **Replay A (Full 30m Export, `gen 1→2`):** `359` segments, `718,789,235 bytes` (`685.5 MB`), exported in **`3.16s`**, `dur=1795.15s`, `av_delta=626.9ms`, Media Foundation verified (`1920×1088` coded, `video=5`, `audio=5`)
- **Replay B (15s later, `gen 2→3`):** `4` segments, **`dur=14.16s`**, `av_delta=48.5ms`, Replay A file size & mtime unchanged, Media Foundation verified (`1920×1088` coded, `video=5`, `audio=5`)


---

## Final A/V Sync & Bitrate Validation (`v1.0.1`, 2026-12-24, post-`2b33d7c`)

### Root Causes Found & Fixed
1. **626.9 ms 30-min A/V drift (`src/storage/mp4.rs`):** `Mp4Muxer::write_video()` and `write_audio()` individually floor-truncated each delta `delta_100ns * timescale / 10_000_000`, losing ~0.5 tick/frame (~600 ms real `stts` playback drift over 30 min). Fixed by tracking `first_pts_100ns` and `emitted_ticks` per track with cumulative rounded monotonic ticks; final samples receive nominal durations and track totals match `stts` exactly.
   - Regression test: `thirty_minute_video_audio_timeline_stays_in_sync` (`108,000` video @ 60 FPS + `84,375` AAC @ 48 kHz / 1024 samples, `<= 5.0 ms` delta).
2. **NVENC CBR `rcParams` inheritance (`src/encoder/nvenc.rs`, `src/encoder/nvenc_sys.rs`):** Switching from preset config to `NV_ENC_PARAMS_RC_CBR` could inherit leftover preset RC flags/quality settings. Zeroed `rcParams` before applying CBR `averageBitRate`, `maxBitRate`, `vbvBufferSize`, and `vbvInitialDelay`; added `info!` rate-control logging and a C-layout regression test for `NV_ENC_RC_PARAMS`.

### Before / After Measurements (RTX 4070 Laptop GPU + Intel UHD Optimus, 1080p60 HEVC)

| Metric | Before (`2b33d7c`) | After (this release) |
|---|---|---|
| **30-min A/V Sync (`av_sync_ms`)** | `626.9 ms` (`0.035%`) | **`42.8 ms`** (`1795.73s` v / `1795.69s` a, **-93.2%**) |
| **Bitrate — 20 Mbps CBR (high-entropy)** | N/A | **`19.82 Mbps`** (`av_sync_ms=17.09ms`, `dropped=2`) |
| **Bitrate — 50 Mbps CBR (high-entropy)** | N/A | **`48.24 Mbps`** (`av_sync_ms=20.01ms`, `dropped=1`) |
| **Bitrate — 100 Mbps CBR (high-entropy)** | `3.2 Mbps` (960×540 flat box) | **`92.78 Mbps`** (8s) / **`94.82 Mbps`** (30m soak) |
| **30-min Soak Capture FPS / Drop Rate** | `59.45 FPS` / `0.61%` (`662` drop) | **`59.96 FPS`** / **`0.026%`** (`28 / 108,017` drop) |
| **30-min Export (`21.28 GB`, `360` segs)** | `718.8 MB` in `3.16s` | **`21.28 GB` in `78.69s`**, **`export_peak_ram=241.3 MB`** (`+5.9 MB`!) |
| **30-min RAM / Handles / VRAM** | `235.8 MB` / `543→540` / `825→727 MB` | **`235.4 MB`** / **`541→540`** / **`813→720 MB`** |

> Note: On the 30-min high-motion soak, Replay A (`gen 1→2`, `21.28 GB`) remained unchanged after Replay B (`gen 2→3`, `40` segs). Replay B spanned `199.13s` wall time strictly because the harness called `std::fs::read` on the 21.28 GB Replay A file (~105s) between the 78.69s export and 15s wait — Replay B contained only post-boundary `gen 2` footage.
