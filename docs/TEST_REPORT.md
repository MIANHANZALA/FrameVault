# FrameVault — Test Report

**Test Date:** 2026-12-20  
**Platform:** Windows 10/11 x64  
**Toolchain:** `rustc 1.100.1` / `cargo 1.100.1` (`x86_64-pc-windows-msvc`)  
**Hardware Tested:**
- **dGPU:** NVIDIA GeForce RTX 4070 Laptop GPU (`7948 MB` VRAM, Driver `621.47`, NVENC API `v13.1`)
- **iGPU (Optimus Hybrid):** Intel(R) UHD Graphics (`VendorId = 0x8086`)
- **Primary Display:** `\\.\DISPLAY1` (`2560×1600 @ 240 Hz`, owned by Intel UHD Graphics)
- **Secondary Display:** `\\.\DISPLAY5` (`1920×1080 @ 60 Hz`, owned by NVIDIA GeForce RTX 4070 Laptop GPU)

---

## Automated Build & Unit Test Gates

| Gate | Command | Result |
|---|---|---|
| Formatting | `cargo fmt --check` | Pass |
| Compilation | `cargo check --all-targets` | Pass (0 errors) |
| Unit Tests | `cargo test` | Pass (settings validation & round-trip, QPC clock, working set, MP4 muxer, MKV muxer, interrupted MKV recovery, disk-full guard, 30-min replay buffer pruning, NVENC API profile selection, hotkey parser) |
| Linting | `cargo clippy --all-targets` | Pass (0 errors) |
| Release Build | `cargo build --release` | Pass (`framevault.exe` & `framevault-setup.exe`) |

---

## Real Hardware Self-Test (`framevault.exe --self-test`)

| Test | Result | Details |
|---|---|---|
| Display enumeration & Optimus detection | **PASS** | `\\.\DISPLAY1` (`2560×1600 @ 240 Hz`, iGPU) + `\\.\DISPLAY5` (`1920×1080 @ 60 Hz`, RTX 4070) |
| NVENC API negotiation & capability probe | **PASS** | Negotiated `v13.1` (`RTX 4070 Laptop GPU`, `7948 MB` VRAM, `H.264=true`, `HEVC=true`, `AV1=true`) |
| WASAPI audio enumeration | **PASS** | 2 output devices, 2 input devices |
| DXGI Desktop Duplication (Optimus iGPU) | **PASS** | Opened on `\\.\DISPLAY1` (`Intel(R) UHD Graphics`) and bridged to RTX 4070 NVENC |
| Native PNG Screenshot | **PASS** | `FrameVault_Shot_2026-12-20_19-44-20.png` (`84,917 bytes`) |
| Manual Recording (MP4 / H.264) | **PASS** | `1,513,968 bytes`, `112` frames captured, `0` dropped |
| Media Foundation Playback (H.264 MP4) | **PASS** | `1920×1080`, `5` video samples decoded via `MFCreateSourceReaderFromURL` |
| Manual Recording (MKV / HEVC) | **PASS** | `1,395,569 bytes`, `112` frames captured, `0` dropped |
| Manual Recording (MP4 / AV1) | **PASS** | `5,118,102 bytes`, `112` frames captured, `0` dropped |
| Instant Replay Save (Rolling Buffer → MP4) | **PASS** | `3,792,759 bytes`, `5s` buffered (`3 MB` disk) |
| Media Foundation Playback (Replay MP4) | **PASS** | `1920×1080`, `5` video samples decoded via `MFCreateSourceReaderFromURL` |
| Clean Process Teardown | **PASS** | Exit code `0` |

---

## Remaining Untested / External Hardware Items

- Physical testing on older NVIDIA architectures (Maxwell, Pascal, Turing, Ampere, Blackwell) — listed as **Expected** in [GPU_COMPATIBILITY.md](GPU_COMPATIBILITY.md), not claimed as verified.
- Full 30-minute physical Instant Replay soak test (segment pruning logic verified via unit test for 384 segments / 32 minutes).
- External third-party media player GUI playback (VLC/mpv/ffmpeg were not installed; verified via Windows native Media Foundation Source Reader).
- Manual multi-DPI visual walkthrough across 100% / 125% / 150% scaling and exclusive-fullscreen DX12 games.
- Physical microphone hot-unplug/re-plug during active recording.
- Clean Windows VM installer run.
