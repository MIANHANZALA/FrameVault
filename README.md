# FrameVault

**Capture Everything. Keep Every Moment.**

FrameVault is a lightweight, open-source, NVIDIA-only alternative to NVIDIA ShadowPlay for Windows 10/11 x64. Built in Rust with direct Win32/Direct2D UI, DXGI Desktop Duplication (with Windows Graphics Capture fallback), NVIDIA Optimus hybrid-GPU support, direct `nvEncodeAPI64.dll` NVENC encoding, event-driven WASAPI audio capture, and pure-Rust MP4/MKV muxers.

No WebView2. No Electron. No accounts. No cloud. No telemetry. No software encoding fallback.

![FrameVault Dashboard](docs/screenshots/dashboard.png)

## Compatibility

See [docs/GPU_COMPATIBILITY.md](docs/GPU_COMPATIBILITY.md) for the full NVIDIA GPU architecture matrix (Hardware-Verified, Expected, and Unsupported) and Optimus hybrid-GPU details.

## Download & Installation

Download the latest release from **GitHub Releases**:

- **Recommended:** `FrameVault-Setup-1.0.0.exe` — standalone Windows x64 installer. Installs to `%LOCALAPPDATA%\Programs\FrameVault`, creates Start Menu & Desktop shortcuts (including OneDrive-redirected Desktops), registers Add/Remove Programs uninstall, and **preserves** user settings and recordings on uninstall.
- **Portable:** `FrameVault-Portable-1.0.0.zip` — extract anywhere and run `FrameVault.exe`.
- **Integrity:** Verify downloads against `SHA256SUMS.txt`:
  ```powershell
  Get-FileHash -Algorithm SHA256 .\FrameVault-Setup-1.0.0.exe
  ```

### Hardware Diagnostics
Check your GPU, driver, NVENC API version, supported codecs, and Optimus topology:
```powershell
.\FrameVault.exe --diagnose
```
See [docs/GPU_COMPATIBILITY.md](docs/GPU_COMPATIBILITY.md#submitting-hardware-test-results) to submit your hardware report.

### Troubleshooting
- **NVENC Unavailable:** Ensure you have an NVIDIA GPU with NVENC hardware (GTX 900/10/16 or RTX 20/30/40/50; GT 1030 and MX series lack NVENC) and driver `522.25+` (`nvEncodeAPI64.dll`).
- **Hybrid Laptops (Optimus):** FrameVault automatically detects the iGPU presenting your display and bridges frames to the NVIDIA GPU for NVENC encoding.
- **Uninstall:** Use Windows *Settings → Apps → FrameVault* or run `FrameVault-Setup-1.0.0.exe /U`. Your settings (`%APPDATA%\FrameVault`) and recordings are preserved.

## Features

- **Instant Replay**: Disk-backed segmented rolling buffer (30s, 1m, 2m, 3m, 5m, 10m, 15m, 30m) with bounded RAM regardless of duration. Saves cleanly from the nearest IDR keyframe without interrupting capture.
- **Full-Display Recording**: Manual start/stop/pause recording with live timer, automatic timestamped filenames, and MP4/MKV output.
- **Native Screenshots**: Full-display native-resolution PNG screenshots with customizable hotkey.
- **NVIDIA NVENC Only**: Hardware H.264, HEVC/H.265, and AV1 (on supported GPUs like RTX 40-series) loaded dynamically from `nvEncodeAPI64.dll`.
- **Optimus / Hybrid-GPU Aware**: Detects which adapter actually owns each display (e.g., Intel UHD on gaming laptops) and bridges frames efficiently to the NVIDIA GPU for NVENC encoding.
- **WASAPI Audio**: Event-driven system loopback and microphone capture, independent mute/volume controls, live peak level meters, device selection, and Windows Media Foundation AAC-LC encoding (single mixed or separate tracks).
- **Global Keyboard Shortcuts**: System-wide hotkeys (`Alt+F9` Record, `Alt+F10` Save Replay, `Alt+F11` Screenshot, `Alt+M` Toggle Mic, `Alt+Shift+F10` Toggle Replay), all rebindable in General Settings.
- **System Tray & Startup**: Minimize to tray while capture keeps running, tray context menu, and optional Start with Windows.
- **Lightweight Native UI**: Direct2D + DirectWrite dark utility interface matching the approved `FrameVault-UI.html` design.

## Requirements

- Windows 10 or Windows 11 (x64)
- NVIDIA GPU with NVENC hardware encoder support and up-to-date NVIDIA display drivers (`nvEncodeAPI64.dll`)
- No extra runtime installers required

## Building from Source

### Prerequisites
- Rust stable toolchain (`x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools (Desktop development with C++ / Windows SDK)

### Build Commands
```powershell
# Check & test
cargo check --all-targets
cargo test
cargo clippy --all-targets

# Optimized release build (outputs target/release/framevault.exe & framevault-setup.exe)
cargo build --release
```

### Hardware Self-Test & Benchmark
```powershell
# Run real hardware capture/NVENC/screenshot/MP4/MKV verification
.\target\release\framevault.exe --self-test

# Measure idle vs active 1080p60 HEVC recording RAM/CPU/FPS
.\target\release\framevault.exe --benchmark
```

### Installer
Run `.\target\release\framevault-setup.exe` to install FrameVault to `%LOCALAPPDATA%\Programs\FrameVault` with Start Menu and Desktop shortcuts and Add/Remove Programs registration.

- Silent install: `framevault-setup.exe /S`
- Uninstall: `framevault-setup.exe /U`
- Optional Inno Setup script: `installer/FrameVault.iss`

## Default Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Alt+F9` | Start / Stop Recording |
| `Alt+F10` | Save Instant Replay |
| `Alt+F11` | Take Screenshot |
| `Alt+M` | Toggle Microphone |
| `Alt+Shift+F10` | Toggle Instant Replay |

## Architecture

```text
src/
  main.rs            Entry point, CLI --self-test / --benchmark modes
  app/               Decoupled EngineController (independent of UI)
  capture/           DXGI Desktop Duplication, WGC fallback, Optimus bridge
  encoder/           Dynamic NVENC SDK 12.x bindings, D3D11 VideoProcessor NV12
  replay/            Disk-backed segmented Instant Replay engine
  recording/         Manual recording session & recovery loop
  screenshot/        Single-frame native PNG capture
  audio/             Event-driven WASAPI capture & MF AAC-LC encoder
  storage/           Pure-Rust MP4 (ISO BMFF) & MKV (EBML) muxers, recent scanner
  settings/          Validated JSON persistence (%APPDATA%\FrameVault\settings.json)
  shortcuts/         System-wide RegisterHotKey manager
  tray/              Shell_NotifyIconW system tray & HKCU Run startup
  performance/       QPC high-res clock, lock-free counters, process RAM/CPU sampler
  ui/                Native Win32 + Direct2D + DirectWrite desktop interface
  error/             Typed FrameVaultError hierarchy
  bin/               Native Windows installer (framevault-setup.exe)
```

## Privacy & Security

FrameVault makes **no network connections**. It has no user accounts, no cloud sync, no telemetry, no analytics, and no advertisements. All settings and recordings remain strictly local on your PC.

## License

MIT License — see [LICENSE](LICENSE).
