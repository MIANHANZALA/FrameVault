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

---

## Release Fix Pass Verification (2026-12-20)

- **Custom Bitrate (4–150/200 Mbps editable input + `−`/`+` steppers)**: Unit tests (`19 passed; 0 failed`) and real hardware NVENC tests passed at `4 Mbps` (H.264 MP4: `359,278 bytes`, `0` dropped), `8 Mbps` (HEVC MKV: `471,341 bytes`, `0` dropped), and `6 Mbps` (AV1 MP4: `1,079,261 bytes`, `0` dropped).
- **Border-free capture**: `SetIsBorderRequired(false)` added to Windows Graphics Capture fallback (`src/capture/wgc.rs`); no desktop overlay windows exist in the codebase.
- **Desktop/Headphone Audio (`WASAPI loopback` + `AAC-LC`)**: Removed `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` on loopback, added `eMultimedia` endpoint selection with dynamic default-device switching, added 1024-frame (`4096`-byte) PCM accumulator and silence pacing. Confirmed `Opened WASAPI endpoint is_loopback=true device=Headphones (HyperX Cloud III)` and Media Foundation decoded **`audio=5 sample(s)`** in H.264 MP4, Replay A MP4, and Replay B MP4.
- **Consecutive Instant Replay Isolation**: Added `Arc<SegmentFile>` ref-counted segment cleanup, unique millisecond+sequence filenames, and fixed keyframe window selection in `remux_segments`. Verified both via unit tests (`consecutive_saves_after_window_do_not_overlap`, `arc_segment_file_prevents_deletion_during_active_save`) and real RTX 4070 hardware:
  - Replay A: `1,334,329 bytes` — `1920×1080`, `video=5`, `audio=5`
  - Replay B (+7s): `1,372,160 bytes`, `distinct=true`, `A_unchanged=true` — `1920×1080`, `video=5`, `audio=5`
- **Notifications & Single Instance**: Added native dark bottom-right popup (`src/ui/notify.rs`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, 3s auto-dismiss, deduplicated) and named single-instance mutex (`Local\FrameVault_SingleInstance_Mutex`).

---

## Notification DPI/Work-Area Fix & Hard Replay-Boundary Verification (2026-12-20)

- **Automated Checks**: `cargo fmt --check`, `cargo test` (**`26 passed; 0 failed`**), `cargo clippy --all-targets`, `cargo build --release --bin framevault`, `cargo build --release --bin framevault-setup --features embed-exe` — all exit `0`.
- **Notification UI Glitch Root Cause & Fix (`src/ui/notify.rs`)**:
  - Root cause: `TOAST_W=316` / `TOAST_H=64` were passed as raw physical pixels to `SetWindowPos`, while Direct2D rendered at monitor DPI (`144 DPI` / `150%` on `2560×1600`) without `SetDpi` or `Resize`, and `DWRITE_WORD_WRAPPING_NO_WRAP` clipped long filenames.
  - Fix: Query primary monitor `rcWork` via `MonitorFromPoint`/`GetMonitorInfoW` (fallback `SPI_GETWORKAREA`) and effective DPI via `GetDpiForMonitor` (fallback `GetDpiForWindow`); measure wrapped title+detail height dynamically via `IDWriteTextLayout` (`DWRITE_WORD_WRAPPING_EMERGENCY_BREAK`); call `rt.Resize` + `rt.SetDpi(dpi, dpi)`; clamp strictly inside `rcWork` with DPI-scaled 16-DIP margin; keep `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
  - **Unit tests**: `toast_fits_above_taskbar_across_resolutions_and_dpis` (96/120/144/192 DPI; 1080p/1440p/1600p/4K), `toast_respects_negative_multimonitor_and_top_left_taskbar`, `toast_clamps_gracefully_in_small_work_area`.
  - **Live hardware check**: `toast=(2026,1390..2536,1504) size=510×114 | work=(0,0..2560,1528) | dpi=144 | inside_work_area=true` (24px clearance strictly above taskbar).
- **Hard Replay-Boundary Generation/Epoch Architecture (`src/replay/mod.rs`)**:
  - Added `ReplayBufferState` with monotonic `generation_id`, `generation_start_pts_100ns`, atomic boundary cut channel (`BoundaryCutRequest`), pre-flight output dir / disk-space validation (failed saves never mutate the active buffer), minimum 0.1s post-boundary duration guard, forced IDR keyframe at every new generation start, strict audio boundary isolation (`pkt.pts_100ns >= audio_min_pts_100ns`), and non-blocking async snapshot finalization (`save_replay_async`) with `Arc<SegmentFile>` lifetime safety.
  - **Unit tests**: Scenarios A & B (300s/5-min window, 10s post-A clip = 10s with zero 0xAA leakage), C (immediate save → `ReplayUnavailable`, generation unchanged), D (concurrent async remux while G+1 captures & saves B), E (failed preflight preserves active buffer), F (pre-IDR audio/video dropped, post-IDR audio/video rebased to `0`).
  - **Live RTX 4070 hardware self-test (`duration_sec=300`)**:
    - Replay A (MP4): `gen 1->2 | dur=5.85s | 1,829,847 bytes` — MF verified `1920×1080, video=5, audio=5`
    - Replay B (immediate save): `[OK] Replay B immediate save cleanly rejected (ReplayUnavailable, gen=2)`
    - Replay C (+10s inside 300s window, MP4): `gen 2->3 | dur=10.01s | 2,874,227 bytes | distinct=true | A_unchanged=true | gen_advanced=true` — MF verified `1920×1080, video=5, audio=5`
    - Replay D (async MKV cut): returned immediately (`new_gen=4`), finalized `dur=6.01s | 1,675,512 bytes`
- **Additional UI fix (`src/ui/mod.rs`)**: Added `EditField::ReplayBitrate` to `is_replay` in `handle_edit_keydown`, wired `WM_REPLAY_SAVE_DONE = 0x8000 + 47` for non-blocking background save notifications (`"{filename} — New replay buffer started"`).

---

## Complete UI/UX Redesign & Global Settings Toast System (2026-12-23)

- **Design System (`src/ui/theme.rs`)**: Layered obsidian surfaces (`#0B0D10` / `#0F1216` / `#14181E`), translucent hairlines, selective NVIDIA `#76B900` accents, semantic states, and spacing/radius tokens.
- **Reusable In-App Toast System (`src/ui/toast.rs`)**:
  - `ToastLevel::{Success, Warning, Error}`, deduplication within `1500 ms`, vertical non-overlapping stack capped at `4`, cubic ease-out slide-in (`180 ms`) and fade-out (`220 ms`), auto-dismiss after `3.0 s`, manual `×` dismiss, zero background timer when idle.
  - Wired to `apply_and_notify()` so notifications fire **only after `save_settings()` succeeds** (never on no-op selection, never on un-applied `Custom` preset switch, and `Error` toast if persistence fails).
- **All 5 Screens Redesigned (`src/ui/mod.rs`)**:
  - Grouped cards with section headers and hairlines, Direct2D vector nav icons, recessed segmented pill controls, clickable audio volume tracks + live peak meters, DPI-scaled initial window (`1180×780 DIP`), mouse-wheel scroll (`WM_MOUSEWHEEL`), hand cursor (`WM_SETCURSOR`), pressed button feedback, and compact bottom-pinned **NVIDIA GPU & System Telemetry Card**.
  - Added `--capture-ui <dir>` CLI flag for deterministic PNG verification across all 5 views (`docs/screenshots/{dashboard,replay,recording,audio,general}.png`).
- **Verification**:
  - `cargo fmt --check`, `cargo test` (**`30 passed; 0 failed`**), `cargo clippy --all-targets`, `cargo build --release --bin framevault`, `cargo build --release --bin framevault-setup --features embed-exe` — all exit `0`.
  - Visually inspected all 5 captured PNGs — zero clipping, zero overlap, live RTX 4070 telemetry, and stacked top-right notifications verified.
  - Live RTX 4070 `--self-test` passed with zero regressions across screenshot, H.264/HEVC/AV1 recording, Replay A/B/C/D hard boundaries, Media Foundation video+audio verification, and bottom-right popup geometry (`inside_work_area=true` at `144 DPI`).

---

## High-FPS (120–240 FPS) Optimus Pipeline Verification (2026-12-23)

- **Automated Checks**: `cargo fmt --check`, `cargo test` (**`32 passed; 0 failed`**, including `frame_pacer_has_zero_cumulative_drift_at_240fps` and `frame_pacer_reanchors_and_reports_missed_frames_on_stall`), `cargo clippy --all-targets`, `cargo build --release --bin framevault`, `cargo build --release --bin framevault-setup --features embed-exe` — all exit `0`.
- **Live RTX 4070 `--self-test`**: `0` dropped frames on H.264 MP4 (`108` captured), HEVC MKV (`112` captured), and AV1 MP4 (`111` captured); Replay A/B/C/D hard boundaries passed; Media Foundation verified `video=5, audio=5` on H.264 MP4, Replay A, and Replay C; notification geometry `inside_work_area=true` (`144 DPI`).
- **Live RTX 4070 `--benchmark-highfps`**: See [BENCHMARK_REPORT.md](BENCHMARK_REPORT.md) for the complete P1–P4 preset, 60–240 FPS scaling, 40/60/80 Mbps bitrate matrix, and before/after Instant Replay comparison (`162.95 FPS` → **`213.48 FPS`**, `p50 = 4.17 ms`).

---

## Color Pipeline, Frame Pacing & Desktop Audio Fixes (2026-12-23)

- **DXGI Ownership & Optimus Readback Fix (`3b268a5`)**: Immediate `ReleaseFrame()` with owned texture copy in `src/capture/dxgi.rs` and removed staging A/B ping-pong oscillation in `src/capture/optimus.rs`.
- **BT.709 Color Accuracy (`42404ba`)**: Disabled `VideoProcessorSetStreamAutoProcessingMode`, set explicit full-range RGB BT.709 input (`0x24`) and studio-range YCbCr BT.709 output (`0x14`) in `src/encoder/d3d_convert.rs`, and wrote MP4 `colr` (`nclx` BT.709 limited) and MKV `Colour` (`0x55B0`) metadata.
- **Desktop/Headphone Audio Default Track & WASAPI Hardening (`180a25d`)**:
  - Fixed MP4 audio `trak` ordering in `src/storage/mp4.rs` (reversed in `moov` so Windows Media Foundation's LIFO demuxer selects primary `System Audio` (`track_id = 2`, `tkhd flags = 0x03`, `ES_ID = 2`) as `Stream 0 (defaultSelected=True)` while preserving secondary `Microphone` (`track_id = 3`, `tkhd flags = 0x02`, `ES_ID = 3`) for multi-track editors/players).
  - Hardened `src/audio/wasapi.rs` with `accum_start_pts` reset on reinit, bounded loopback silence pacing/resync (`resync_loopback_pacer`), full 16-byte `WAVEFORMATEXTENSIBLE` GUID parsing (`SampleFormat`), 8/16/24/32-bit PCM decoding, 5.1/7.1 downmix, and linear resampling to 48 kHz.
  - Implemented real `AudioTrackMode::SingleMixed` stereo PCM mixing with COM init/cleanup in `src/audio/mod.rs`.
  - **Automated checks**: `cargo fmt --check`, `cargo test` (**`39 passed; 0 failed`**), `cargo clippy --all-targets`, `cargo build --release --bin framevault`, `cargo build --release --bin framevault-setup --features embed-exe` — all exit `0`.
  - **Live 440 Hz hardware loopback verification** (`Headphones (HyperX Cloud III)`, `48000 Hz`, `2ch`, `32-bit Float32`, decoded via `IMFSourceReader`):
    - `Rec` (H.264 MP4): `Stream 0 (defaultSelected=True)` `peak=0.36246, rms=0.22738` | `Stream 1` `frames=82, peak=0.00360`
    - `Rec` (AV1 MP4): `Stream 0 (defaultSelected=True)` `peak=0.34518, rms=0.22870` | `Stream 1` `frames=84, peak=0.00229`
    - `Replay A` (MP4): `Stream 0 (defaultSelected=True)` `peak=0.44046, rms=0.22938` | `Stream 1` `frames=271, peak=0.00473`
    - `Replay C` (MP4, post-boundary): `Stream 0 (defaultSelected=True)` `peak=0.45251, rms=0.22903` | `Stream 1` `frames=467, peak=0.00296`


---

## v1.0.1 Reliability & Bug-Audit Pass (2026-12-23)

See [BUG_AUDIT_REPORT.md](BUG_AUDIT_REPORT.md) for the complete 15-finding audit, unit test breakdown, and hardware verification results.

- **Automated tests:** `cargo fmt --check`, `cargo clippy --all-targets`, `cargo test --all-targets` (`61 passed, 0 failed`: 58 application tests + 3 setup tests), and both release builds (`framevault.exe`, `framevault-setup.exe --features embed-exe`) passed.
- **Hardware self-test (`v1.0.1`):** RTX 4070 Laptop GPU + Intel UHD Optimus (`2560×1600 @ 240 Hz`) — Screenshot PNG (`1,657,914 B`), MP4/H.264 @ 4 Mbps (`120` frames, `0` dropped, MF decoded `1920×1080` `video=5`/`audio=5`), MKV/HEVC @ 8 Mbps (`120` frames, `0` dropped), MP4/AV1 @ 6 Mbps, Replay A/B/C hard generation boundaries (`gen 1->2->3`, distinct & A unchanged), Replay D async MKV finalization (`6.02s`), and DPI-aware toast geometry (`510×114` inside `0,0..2560,1528` @ 144 DPI) all passed.


---

## v1.0.1 Final Production Validation (2026-12-24)

- **Real 30-Minute 100 Mbps HEVC Instant Replay Soak (`--soak-replay 30 100`):** **PASS** (exit `0`). Uninterrupted with continuous animated motion. Peak RAM `235.8 MB` (`238.0 MB` during export), handles `543→540`, `107,239` frames (`662` dropped, `59.45 FPS`). Replay A (`gen 1→2`, `359` segments, `718.8 MB`, exported in `3.16s`, `1795.15s`, `av_delta=626.9ms`) and Replay B (`gen 2→3`, `4` segments, `14.16s`, `av_delta=48.5ms`) both passed Media Foundation verification with Replay A untouched.
- **60-Second Benchmarks (`--benchmark-60s`):** **PASS** (exit `0`). Flat RAM, VRAM, and handle counts across Idle, Recording, and Instant Replay.
- **Failure Recovery (`--verify-recovery`):**
  - `[PASS]` Simulated disk full (`ensure_disk_space`)
  - `[PASS]` Failed replay export preflight (real colliding file blocker)
  - `[PASS]` Atomic settings v1 → v2 save, `.bak` contains v1, truncated JSON recovers v1, directory target save fails cleanly
  - `[PASS]` Unowned capture protected from `recycle_capture`
  - `[PASS]` Live pause/resume A/V sync (`3s rec → 3s pause → 3s rec → 2s pause → 3s rec`): **`dur=9.00s`**, **`av_delta=34.4ms`**, `video=5`, `audio=5`, `1920×1080`
  - `[INFO]` Unknown `selected_display` fell back to primary `\\.\DISPLAY1` (intentional unplug resilience) rather than returning an error.
- **Tray Restoration & Single-Instance GUI Check:** **PASS**. Normal launch visible (`FrameVaultMainWindow`, `Visible=True`), `WM_CLOSE` hid to tray (`Visible=False`, `Procs=1`), second-instance launch restored via `WM_FRAMEVAULT_RESTORE` (`Visible=True`, `Client=1165×742`, `Procs=1`), `WM_FRAMEVAULT_EXIT` shut down gracefully (`exited=True`). Start Menu and Desktop shortcuts both verified pointing to `%LOCALAPPDATA%\Programs\FrameVault\FrameVault.exe`.


---

## Final A/V Sync, Bitrate & GUI Regression Pass (2026-12-24, post-`2b33d7c`)

- **Bitrate Calibration (`--test-bitrate`, full-screen high-entropy noise):** **PASS** — 20 Mbps → `19.82 Mbps` (`av_sync_ms=17.09ms`), 50 Mbps → `48.24 Mbps` (`av_sync_ms=20.01ms`), 100 Mbps → `92.78 Mbps` (`av_sync_ms=20.19ms`).
- **30-Minute High-Motion 100 Mbps HEVC Soak (`--soak-replay 30 100`):** Capture & Replay A **PASS** — `108,017` frames, `28` dropped (`0.026%`), `59.96 FPS`, `94.82 Mbps` measured, `video_dur_s=1795.73s`, `audio_dur_s=1795.69s`, **`av_sync_ms=42.8ms`**, `export_peak_ram=241.3 MB` for `21.28 GB` (`360` segs) in `78.69s`, handles `541→540`, VRAM `813→720 MB`. Replay B (`gen 2→3`, `40` segs, `Replay A unchanged=true`) contained only post-boundary footage; harness exceeded its 10–20s assertion window (`199.13s`) because `analyze_mp4_timings` read the 21.28 GB Replay A file into memory before waiting 15s.
- **Automated Tests (`cargo test --all-targets`):** **66 passed, 0 failed** (`63` app + `3` setup), including new tests: `thirty_minute_video_audio_timeline_stays_in_sync`, `NV_ENC_RC_PARAMS` layout check, `delete_capture_decision_only_accepts_idyes`, `replay_custom_input_validators_reject_invalid_values_without_mutating_settings`, and `replay_config_equality_tracks_effective_values_only`.
