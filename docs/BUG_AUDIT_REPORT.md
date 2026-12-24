# FrameVault v1.0.1 — Bug Audit & Reliability Hardening Report

**Base Commit:** `d4d4521` (`v1.0.0`)  
**Target Version:** `1.0.1`  
**Audit Date:** 2026-12-23  
**Hardware Tested:** NVIDIA GeForce RTX 4070 Laptop GPU (`7948 MB`, Driver `621.47`, NVENC API `v13.1`) + Intel(R) UHD Graphics (`\\.\DISPLAY1`, `2560×1600 @ 240 Hz`, Optimus hybrid path)

---

## Summary of All 15 Audit Findings

| # | Severity | Finding | Root Cause | Fix & Files Changed | Status |
|---|---|---|---|---|---|
| 1 | High | Replay memory exhaustion | `remux_segments()` accumulated all replay packets in `Vec<(u8, u8, u64, Vec<u8>)>` in RAM. | Replaced with 2-pass streaming remux reusing a single packet buffer (`src/replay/mod.rs`). | **Fixed & Verified** (12 × 1 MiB segment streaming test; live Replay A/C/D saves) |
| 2 | High | Corrupted replay false success | `let _ = muxer.write_video/write_audio(...)` swallowed write errors and wrote directly to final output path. | Propagated every write/flush/finalize error with `?`, wrote to same-dir `.fvtmp`, renamed only after `finalize()`, removed `.fvtmp` on error (`src/replay/mod.rs`). | **Fixed & Verified** (`failed_remux_cleans_temp_and_preserves_segments`) |
| 3 | High | Replay timeout data loss | `cut_snapshot` timed out after 5s without cancelling queued `BoundaryCutRequest`. | Added `Pending / Committed / Cancelled` atomic lifecycle state so expired requests never consume segments or race (`src/replay/mod.rs`). | **Fixed & Verified** (`cancelled_boundary_cut_is_ignored_and_committed_cut_is_claimed`) |
| 4 | High | Recording worker hangs | Encoder/muxer error paths dropped `frame_rx` and joined capture threads without setting `stop_flag = true` first. | Audited all exit paths in `src/recording/mod.rs` and `src/replay/mod.rs`; `stop_flag.store(true, Ordering::Release)` runs before channel drop / `.join()`. | **Fixed & Verified** (`stop_signal_releases_capture_worker`) |
| 5 | High | Stale video frames | `frame_dirty = false` cleared before `frame_tx.try_send` succeeded, dropping desktop updates under queue saturation. | Retained dirty-frame state until pixel-frame submission succeeds (`src/recording/mod.rs`, `src/replay/mod.rs`). | **Fixed & Verified** (`dirty_frame_survives_full_queue_until_send_succeeds`) |
| 6 | High | Unrelated file deletion | `collect_dir` treated any `.mp4`/`.mkv`/`.png` as owned, and `DeleteCapture` permanently deleted with `fs::remove_file` without confirmation. | Added `%APPDATA%\FrameVault\captures.json` ownership manifest + strict `FrameVault_{Rec,Replay,Shot}_` prefix + canonical dir containment + Win32 Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`, no permanent delete fallback) + `MessageBoxW(MB_YESNO)` confirmation (`src/storage/recent.rs`, `src/recording/mod.rs`, `src/replay/mod.rs`, `src/screenshot/mod.rs`, `src/ui/mod.rs`). | **Fixed & Verified** (4 unit tests incl. concurrent manifest test) |
| 7 | High | Hotkey registration failures | `let _ = self.hotkeys.apply(...)` ignored `RegisterHotKey` errors and saved settings anyway. | Added duplicate detection and transactional `apply_checked` with rollback to previous working shortcuts; UI reverts and shows error toast on failure (`src/shortcuts/mod.rs`, `src/ui/mod.rs`). | **Fixed & Verified** (`duplicate_modifiers_and_vk_are_detected`, `failed_registration_restores_previous_bindings`) |
| 8 | High | False replay notifications | `ReplayEngine::start` returned `Ok` immediately after spawning worker; UI showed success whenever `next == true`. | Added 10s startup acknowledgement (`ready_tx: Sender<Result<()>>`) and `EngineRunState`; UI shows success only when `EngineRunState::Active` (`src/app/mod.rs`, `src/replay/mod.rs`, `src/ui/mod.rs`). | **Fixed & Verified** (compiled, live `--benchmark` & `--self-test`) |
| 9 | High | Blank window after tray restoration | Second instance called raw `ShowWindow(hwnd, SW_RESTORE)` leaving `state.is_hidden == true` so `paint()` skipped rendering. | Added `WM_FRAMEVAULT_RESTORE` / `WM_FRAMEVAULT_EXIT`; unified all restore paths through `restore_window(&mut self, hwnd)` resetting `is_hidden`, resizing D2D target, restoring, focusing, invalidating, and updating window (`src/main.rs`, `src/ui/mod.rs`). | **Fixed** (compile & review verified; manual multi-instance GUI check recommended) |
| 10 | Medium | Pause/resume A/V drift | Pause dropped audio packets while video/audio PTS kept advancing from raw QPC clock. | Added shared `PauseClock` subtracting paused duration consistently from BOTH video & audio PTS, dropping audio while paused, and forcing IDR on resume (`src/recording/mod.rs`). | **Fixed & Verified** (`repeated_pauses_keep_media_timeline_monotonic_in_common_units`) |
| 11 | Medium | Display resolution changes | Post-`recover()` capture dimension changes could feed mismatched textures into staging/upload/encoder stages. | Added dimension checks in `OptimusReadbackStage::readback_into` and `OptimusUploadStage::upload`; recording & replay detect changed capture dimensions after `cap.recover()` and safely stop/finalize with a clear warning instead of crashing or corrupting MP4 headers (`src/capture/optimus.rs`, `src/recording/mod.rs`, `src/replay/mod.rs`). | **Fixed & Verified** (`resolution_change_policy_distinguishes_native_and_configured_output`; live mid-recording resize not physically forced) |
| 12 | Medium | False recording status | `RecordingSession::start` returned `Ok` before worker initialized capture/encoder/muxer. | Added `EngineRunState { Idle, Starting, Active, Stopping, Error(String) }` + 10s worker startup ack (`src/app/mod.rs`, `src/recording/mod.rs`, `src/ui/mod.rs`). | **Fixed & Verified** (live `--self-test` & `--benchmark`, UI badges & tray tooltip updated) |
| 13 | Medium | Custom replay settings not applying | Custom resolution, FPS, bitrate, and preset changes had inconsistent Apply/Enter/focus-loss handling and could skip restarting or lose replay. | Added `EffectiveReplayConfig` and `apply_replay_settings_if_changed` with rollback to previous working settings on restart failure; wired across all replay controls including `ApplyCustomInputs(true)` (`src/ui/mod.rs`). | **Fixed** (compile & review verified) |
| 14 | Medium | Settings corruption | `save_to` deleted `settings.json` before `fs::rename`, risking total loss with no backup. | Implemented atomic write (`.tmp` + `sync_all()` + `.bak` snapshot + `ReplaceFileW` / `MoveFileExW`) and automatic `.bak` recovery on corrupted/truncated JSON (`src/settings/mod.rs`). | **Fixed & Verified** (3 unit tests: atomic backup, truncated recovery, failed target preservation) |
| 15 | Medium | Incomplete uninstall | `do_uninstall` ignored errors, did not shut down running `FrameVault.exe`, and left `Run` registry entry, setup binary, or OneDrive Desktop shortcut. | Added `graceful_shutdown_running_app(5000)` via `WM_FRAMEVAULT_EXIT`; removed binaries, setup binary (delay-on-reboot if self), Start Menu + standard/OneDrive Desktop shortcuts, `Run` & `Uninstall` keys, and empty install dir; verified removals and preserved `%APPDATA%\FrameVault\settings.json` and recordings (`src/bin/framevault_setup.rs`). | **Fixed & Verified** (3 unit tests for desktop candidates, setup binary matching, safe empty-dir cleanup) |

---

## Additional Issue Found During Independent Review (`codex review --uncommitted`)

- **[P2] Concurrent ownership manifest updates (`src/storage/recent.rs:71-79`):** `record_owned_capture_in` and `recycle_capture` performed unsynchronized read-modify-write on `captures.json`, allowing simultaneous recording/replay/screenshot completions to lose manifest entries.
  - **Fix:** Added `static MANIFEST_LOCK: Mutex<()>` guarding both operations (re-reading inside the lock after `SHFileOperationW`), switched manifest writes to atomic same-dir `.tmp` + `MoveFileExW`, and added `concurrent_manifest_updates_do_not_lose_entries` (8 threads × 5 files = 40/40 preserved).

---

## Before / After Performance Comparison (RTX 4070 Laptop GPU + Intel UHD Optimus, 1080p60 HEVC)

| Mode | Metric | `v1.0.0` (`d4d4521`) | `v1.0.1` | Delta |
|---|---|---|---|---|
| **Idle** | Process RAM | `46.25 MB` | `46.30 MB` | `+0.05 MB` |
| **Idle** | Process CPU | `0.33%` | `0.41%` | `+0.08%` |
| **Recording (5s)** | Process RAM | `233.75 MB` | `234.02 MB` | `+0.27 MB` |
| **Recording (5s)** | Process CPU | `0.66%` | `0.85%` | `+0.19%` |
| **Recording (5s)** | Captured / Dropped | `306 / 0` (`58.6 FPS`) | `315 / 0` (`58.4 FPS`) | `+9 frames`, `0` dropped |
| **Instant Replay (5s)** | Process RAM | `280.34 MB` | `281.25 MB` | `+0.91 MB` |
| **Instant Replay (5s)** | Process CPU | `0.65%` | `1.01%` | `+0.36%` |
| **Instant Replay (5s)** | Captured / Dropped | `302 / 0` | `313 / 0` | `+11 frames`, `0` dropped |

No memory or dropped-frame regression was introduced.

---

## Remaining Limitations & Honest Test Scope

- **30-minute real-time soak:** Tested with automated 30-minute rolling-buffer pruning and 12 × 1 MiB multi-segment streaming remux tests; a full 30-minute continuous wall-clock live capture soak was not run in this automated pass.
- **Display resolution change (#11):** Rather than attempting an unsafe mid-stream MP4 `avcC`/`hvcC` dimension change, FrameVault detects changed capture dimensions after `cap.recover()` and safely stops/finalizes the active recording/replay with a warning so the user can restart cleanly without corruption.
- **Clippy warnings:** Existing non-fatal dead-code / style warnings remain; zero errors across all targets.
- **Manual desktop UI checks:** Multi-instance tray restoration (#9) and interactive Recycle Bin dialog (#6) were verified at compile and code-review level; interactive GUI walkthroughs on multi-DPI setups remain recommended.


---

## Final Production Validation Addendum (2026-12-24, post-`3df38e9`)

All remaining validation items from the initial `v1.0.1` pass were executed on the RTX 4070 Laptop GPU + Intel UHD Optimus machine:

1. **Real 30-minute 100 Mbps HEVC Instant Replay soak (`--soak-replay 30 100`):** **PASS** — exit `0`, continuous 60 Hz motion, `235.8 MB` peak capture RAM, `238.0 MB` peak export RAM (`+2.8 MB` for `718.8 MB` / `359` segments in `3.16s`), handles `543→540`, `59.45 avg FPS` (`0.61%` drop), Replay A (`1795.15s`, `av_delta=626.9ms`) & Replay B (`14.16s`, `av_delta=48.5ms`) isolated and playable.
2. **60s stability benchmarks (`--benchmark-60s`):** **PASS** — zero RAM, VRAM, or handle leaks across Idle (`45.1 MB`, `0.0%` CPU), Recording (`231.9→232.5 MB`, `0.3–0.8%` CPU), and Replay (`279.8` warmup → `260.9→261.4 MB`, `0.5–0.9%` CPU).
3. **Failure recovery (`--verify-recovery`):** **PASS** for disk-full, real-blocker export preflight, atomic settings backup/recovery, unowned file protection, and live pause/resume A/V sync (`9.00s`, `av_delta=34.4ms`).
4. **Tray restoration & single instance (#9):** **PASS** — `WM_CLOSE` → tray (`Visible=False`, 1 proc), 2nd-instance launch → `WM_FRAMEVAULT_RESTORE` (`Visible=True`, `1165×742`, 1 proc), `WM_FRAMEVAULT_EXIT` → clean exit.
5. **Minor residual observation:** Over a full 30-minute continuous replay (`1795.15s`), audio/video duration delta measured `626.9ms` (`0.035%`). Acceptable for `v1.0.1` release; worth tracking if tightening long-duration clock drift further in `v1.0.2`.


---

## Final A/V Sync & Bitrate Root-Cause Fixes (2026-12-24, post-`2b33d7c`)

- **Fixed `626.9 ms` → `42.8 ms` 30-min A/V sync (`src/storage/mp4.rs`):** Cumulative rounded monotonic tick accounting eliminates per-frame floor truncation drift in `stts` (`thirty_minute_video_audio_timeline_stays_in_sync`).
- **Fixed NVENC CBR `rcParams` zero-initialization (`src/encoder/nvenc.rs`, `src/encoder/nvenc_sys.rs`):** Prevents preset RC flags/quality settings from overriding user-selected CBR bitrate; verified `94.82 Mbps` measured at `100 Mbps` target over a full 30-minute high-entropy soak (`21.28 GB` exported at `241.3 MB` peak RAM).
- **Added UI state regression tests (`src/ui/mod.rs`):** Recycle Bin `IDYES` gate, custom validator rejection without mutating settings, and `EffectiveReplayConfig` equality check.
- **Remaining limitation:** Interactive synthetic mouse-click/keyboard-focus events on the live Direct2D canvas (Recycle Bin dialog Cancel button click & focus-loss edit commit) are verified at code/unit level rather than via automated GUI click injection.
