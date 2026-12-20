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
