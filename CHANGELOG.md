# Changelog

All notable changes to FrameVault are documented in this file.

## [1.0.1] — 2026-12-23

### Fixed
- **Streaming Instant Replay remux (#1):** Converted `remux_segments()` to a 2-pass streaming muxer reusing a single packet buffer instead of loading entire replays into RAM.
- **Atomic replay export & error propagation (#2):** Propagated all mux write/flush/finalize errors, wrote to `.fvtmp` before publishing, and cleaned up `.fvtmp` on failure while preserving source segments.
- **Cancellation-aware replay boundary cuts (#3):** Added `Pending / Committed / Cancelled` atomic state to `BoundaryCutRequest` so timed-out requests cannot consume future footage.
- **Recording & replay worker shutdown (#4):** Guaranteed `stop_flag.store(true, Ordering::Release)` before channel drop or thread `.join()` on every exit path.
- **Dirty-frame retention (#5):** Preserved `frame_dirty` when bounded frame queues are temporarily full so desktop updates are never permanently dropped.
- **Safe capture ownership & Recycle Bin (#6):** Added `%APPDATA%\FrameVault\captures.json` ownership manifest (mutex-serialized with atomic writes), strict `FrameVault_{Rec,Replay,Shot}_` prefix & canonical directory checks, `MessageBoxW(MB_YESNO)` confirmation, and Win32 Recycle Bin deletion (`SHFileOperationW`, no permanent-delete fallback).
- **Transactional hotkey registration (#7):** Added duplicate shortcut detection and rollback (`apply_checked`); settings save and success toast occur only when every `RegisterHotKey` call succeeds.
- **True engine run states & startup acknowledgement (#8, #12):** Added `EngineRunState` (`Idle`, `Starting`, `Active`, `Stopping`, `Error`) and 10s worker startup acknowledgement so UI toggles, tray tooltips, and notifications reflect actual capture/NVENC initialization.
- **Unified tray & second-instance window restoration (#9):** Added `WM_FRAMEVAULT_RESTORE` and `WM_FRAMEVAULT_EXIT`; routed all restore paths through `restore_window()` to prevent blank windows after tray restoration.
- **Pause/resume A/V drift (#10):** Added shared `PauseClock` subtracting paused duration consistently from both video and audio PTS, dropping audio while paused, and forcing IDR on resume.
- **Display resolution change safety (#11):** Added dimension-mismatch guards in Optimus readback/upload stages and safe stop/finalize on resolution change after DXGI recovery.
- **Unified custom replay settings application (#13):** Added `EffectiveReplayConfig` and `apply_replay_settings_if_changed` with rollback across Apply, Enter, focus-loss, preset, codec, bitrate, duration, and audio controls.
- **Atomic settings persistence & backup recovery (#14):** Saved settings via `.tmp` + `sync_all()` + `.bak` snapshot + atomic replace; automatically recovered from `.bak` on corrupted/truncated JSON.
- **Complete, verified uninstall (#15):** Added graceful `WM_FRAMEVAULT_EXIT` shutdown before install/upgrade/uninstall; cleaned Start Menu & standard/OneDrive Desktop shortcuts, `Run` & `Uninstall` registry entries, setup binary (delay-on-reboot if self), and empty install dir while preserving user settings and recordings.
- **30-minute MP4 A/V sync fix:** Switched `Mp4Muxer` video and audio sample duration calculation to cumulative rounded monotonic ticks (`stts` totals match exactly), cutting 30-minute A/V delta from `626.9 ms` to `42.8 ms` (`≤ 50 ms`).
- **NVENC CBR rate-control fix:** Zero-initialized `NV_ENC_RC_PARAMS` before applying user CBR bitrate/VBV settings, added `NV_ENC_RC_PARAMS` C-layout regression test and init logging, and verified `94.82 Mbps` actual on a 30-minute high-entropy `100 Mbps` HEVC soak (`21.28 GB` export at `241.3 MB` peak RAM).

## [1.0.0] — 2026-12-20

- Initial public open-source release with DXGI Desktop Duplication, Optimus bridge, NVENC H.264/HEVC/AV1 encoding, rolling Instant Replay with hard generation boundaries, WASAPI loopback + mic audio, native Win32/Direct2D UI, global hotkeys, system tray, NVML/PDH GPU telemetry, and standalone Windows installer.
