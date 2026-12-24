<p align="center">
  <img src="assets/framevault-logo.svg" alt="FrameVault Logo" width="380" />
</p>

<h3 align="center">Capture Everything. Keep Every Moment.</h3>

<p align="center">
  A lightweight, open-source, NVIDIA NVENC-powered Windows 10/11 screen recorder with Instant Replay.<br/>
  No WebView2 · No Electron · No accounts · No cloud · No telemetry · No software encoding fallback.
</p>

<p align="center">
  <a href="https://github.com/MIANHANZALA/FrameVault/actions/workflows/windows-ci.yml"><img src="https://github.com/MIANHANZALA/FrameVault/actions/workflows/windows-ci.yml/badge.svg" alt="Windows CI" /></a>
  <a href="https://github.com/MIANHANZALA/FrameVault/releases/latest"><img src="https://img.shields.io/badge/release-v1.0.1-76B900?style=flat-square" alt="Release v1.0.1" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/GPU-NVIDIA%20NVENC-76B900?style=flat-square" alt="NVIDIA NVENC" />
  <img src="https://img.shields.io/badge/language-Rust-DEA584?style=flat-square" alt="Rust" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT License" /></a>
</p>

---

## Screenshots

### Dashboard & Live GPU Telemetry
![FrameVault Dashboard](docs/screenshots/dashboard.png)

<details>
<summary><strong>View All Settings Screens (Instant Replay, Recording, Audio, General)</strong></summary>

#### Instant Replay Settings
![FrameVault Instant Replay Settings](docs/screenshots/replay.png)

#### Recording Settings
![FrameVault Recording Settings](docs/screenshots/recording.png)

#### Audio Settings
![FrameVault Audio Settings](docs/screenshots/audio.png)

#### General Settings
![FrameVault General Settings](docs/screenshots/general.png)

</details>

---

## Features

- **Instant Replay (Hard Save Boundaries):** Disk-backed rolling buffer (`30s`, `1m`, `2m`, `3m`, `5m`, `10m`, `15m`, `30m`) with bounded RAM regardless of duration. Saving a clip atomically cuts the active generation/epoch and starts a fresh IDR-aligned buffer without interrupting capture — subsequent replays never leak footage from earlier saves.
- **Full-Display Recording:** Manual start/stop/pause with live timer, automatic timestamped filenames, and pure-Rust **MP4** (ISO BMFF, `co64`, BT.709 `colr`) or crash-safe **MKV** (EBML, BT.709 `Colour`) containers.
- **NVIDIA NVENC Only:** Dynamic runtime loading of `nvEncodeAPI64.dll` with automatic API negotiation (`v12.0–v13.1`), supporting **H.264**, **HEVC (H.265)**, and **AV1** (RTX 40/50 series). Never silently falls back to CPU, Intel Quick Sync, or AMD AMF.
- **NVIDIA Optimus / Hybrid-GPU Aware:** Detects the actual DXGI adapter presenting each monitor (e.g., Intel UHD Graphics on gaming laptops) and uses a pipelined staging bridge to encode on the NVIDIA GPU. Uses zero-copy GPU `CopyResource` when the display is wired directly to the NVIDIA GPU.
- **High-FPS Pacing (up to 240 FPS):** Drift-free `FramePacer` backed by `QueryPerformanceCounter` and `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, with `LOW_LATENCY` NVENC tuning at `>= 120 FPS`.
- **Accurate BT.709 Colors:** Explicit D3D11 VideoProcessor full-range RGB BT.709 → studio-range NV12 BT.709 conversion matching your display colors, with container-level BT.709 signaling.
- **Desktop & Microphone Audio (WASAPI):** Event-driven desktop loopback and microphone capture with 8/16/24/32-bit PCM & IEEE Float support, 5.1/7.1 stereo downmix, linear 48 kHz resampling, live peak meters, independent volume/mute controls, and AAC-LC encoding (`Single` mixed or `Separate` tracks).
- **Native PNG Screenshots:** Border-free, full-display native-resolution captures via hotkey.
- **Live NVIDIA GPU & System Telemetry:** Dynamically loaded NVML + Windows PDH GPU Engine monitoring (`GPU Total`, `GPU 3D` total & FrameVault-only, `NVENC`, `Decode`, `VRAM`, `CPU`, and `RAM`).
- **Compact Native UI & Notifications:** Direct2D + DirectWrite dark desktop UI, global top-right settings confirmation toasts, and DPI/work-area-aware bottom-right capture notifications that never steal focus.
- **System Tray & Global Hotkeys:** Minimize to tray while capture keeps running, optional Start with Windows, and configurable system-wide shortcuts.

---

## Download & Installation

Download the latest release from **[GitHub Releases (`v1.0.1`)](https://github.com/MIANHANZALA/FrameVault/releases/latest)** ([Changelog](CHANGELOG.md) · [Bug Audit Report](docs/BUG_AUDIT_REPORT.md)):

| Package | Description |
|---|---|
| **`FrameVault-Setup-1.0.1.exe`** *(Recommended)* | Standalone Windows x64 installer. Installs to `%LOCALAPPDATA%\Programs\FrameVault`, creates Start Menu & Desktop shortcuts, registers Add/Remove Programs uninstall, and **preserves** user settings and recordings on uninstall. |
| **`FrameVault-Portable-1.0.1.zip`** | Portable archive — extract anywhere and run `FrameVault.exe`. |
| **`FrameVault.exe`** | Direct standalone Windows x64 executable (no installer required). |
| **`SHA256SUMS.txt`** | SHA-256 checksums for verifying download integrity. |

### Verify Download Integrity
```powershell
Get-FileHash -Algorithm SHA256 .\FrameVault-Setup-1.0.1.exe
Get-FileHash -Algorithm SHA256 .\FrameVault-Portable-1.0.1.zip
Get-FileHash -Algorithm SHA256 .\FrameVault.exe
```
Compare the output against `SHA256SUMS.txt` from the release.

### Silent Install / Uninstall
```powershell
.\FrameVault-Setup-1.0.1.exe /S   # Silent install
.\FrameVault-Setup-1.0.1.exe /U   # Uninstall (preserves %APPDATA%\FrameVault & recordings)
```

---

## Supported NVIDIA GPUs & NVENC Compatibility

FrameVault strictly requires **NVIDIA NVENC hardware encoding** (Windows driver `522.25+`, NVENC API `12.0–13.1`).

| Architecture | Example GPUs | Status | H.264 | HEVC | AV1 |
|---|---|---|---|---|---|
| **Ada Lovelace (RTX 40)** | **RTX 4070 Laptop GPU** (Driver `621.47`, NVENC `v13.1`) | **Hardware-Verified** | **Yes** | **Yes** | **Yes** |
| **Ada Lovelace (RTX 40)** | RTX 4090 / 4080 / 4070 Ti / 4070 / 4060 Ti / 4060 | Expected | Yes | Yes | Yes |
| **Blackwell (RTX 50)** | RTX 5090 / 5080 / 5070 Ti / 5070 / 5060 | Expected | Yes | Yes | Yes |
| **Ampere (RTX 30)** | RTX 3090 Ti – RTX 3050 | Expected | Yes | Yes | No |
| **Turing (RTX 20 / GTX 16)** | RTX 2080 Ti – 2060, GTX 1660 / 1650 Super | Expected | Yes | Yes | No |
| **Pascal (GTX 10)** | GTX 1080 Ti – GTX 1050 | Expected | Yes | Yes | No |
| **Maxwell (GTX 900 / 750)** | GTX 980 Ti – 950, GTX 750 / 750 Ti | Expected (Legacy) | Yes | Partial | No |
| **Kepler / GT 1030 / MX / Intel / AMD** | GTX 600–700, GT 1030, MX150–MX550, non-NVIDIA | **Unsupported** | — | — | — |

See **[docs/GPU_COMPATIBILITY.md](docs/GPU_COMPATIBILITY.md)** for full details and instructions on submitting a hardware report using `.\FrameVault.exe --diagnose`.

---

## Codecs: H.264, HEVC, and AV1

- **H.264 (AVC):** Maximum compatibility with older devices, browsers, chat apps, and video editors. Supported by all NVENC GPUs.
- **HEVC (H.265):** ~30–40% better compression efficiency than H.264 at equal quality — recommended default for Instant Replay and high-FPS recording.
- **AV1:** Highest compression efficiency at lower bitrates. Hardware-encoded on **RTX 40-series and RTX 50-series** GPUs only.

---

## Usage Guide

### Instant Replay
1. Toggle **Instant Replay** **ON** from the Dashboard or Instant Replay page.
2. Select your rolling window (`30s` – `30m`), resolution, FPS, bitrate, codec, and audio options.
3. Press **`Alt+F10`** (or click **Save Replay**) to save the buffered clip immediately.
4. A **hard boundary** starts a brand-new buffer generation right at the save point — the next save only contains new footage captured after the previous save.

### Manual Recording
- Configure container format (**MP4** for universal compatibility, **MKV** for crash-safe recording) and save folder in **Recording**.
- Press **`Alt+F9`** (or click **Start Recording** / **Stop Recording**).

### Custom Resolution, FPS & Bitrate
- Select **Custom** under **Resolution** or **Frame Rate (FPS)** on either the Instant Replay or Recording page to reveal editable numeric inputs with validation.
- Use the editable **Bitrate** field (or `−` / `+` buttons) for integer Mbps values (`4–150 Mbps` for replay, `4–200 Mbps` for recording).

### Desktop Audio & Microphone Setup
- **System Audio:** Captures everything played through your default Windows playback device (headphones, speakers, games, browsers, music) via WASAPI loopback.
- **Microphone:** Optional independent input device with gain control and mute hotkey (`Alt+M`).
- **Audio Track Mode:**
  - **Separate:** Writes `System Audio` as primary track (`track_id = 2`, default-selected in Windows Media Player / Photos) and `Microphone` as secondary track (`track_id = 3`) for editing in VLC, Premiere, or DaVinci Resolve.
  - **Single:** Real-time stereo PCM mix of desktop audio and microphone into one AAC-LC track.

### Default Global Hotkeys

| Shortcut | Action |
|---|---|
| `Alt+F9` | Start / Stop Recording |
| `Alt+F10` | Save Instant Replay |
| `Alt+F11` | Take Screenshot (PNG) |
| `Alt+M` | Toggle Microphone Mute |
| `Alt+Shift+F10` | Toggle Instant Replay ON / OFF |

All hotkeys can be rebound in **General Settings**.

---

## System Requirements

- **OS:** Windows 10 or Windows 11 (64-bit)
- **GPU:** NVIDIA GPU with NVENC hardware encoder (GTX 900/10/16 or RTX 20/30/40/50)
- **Driver:** NVIDIA Display Driver `522.25+` (`nvEncodeAPI64.dll`)
- **Runtime:** None required (no .NET, WebView2, VC++ redistributable, or FFmpeg install needed)

---

## Performance Benchmarks

Measured on **NVIDIA GeForce RTX 4070 Laptop GPU** (`7948 MB` VRAM, Driver `621.47`, NVENC `v13.1`) capturing `\\.\DISPLAY1` (`2560×1600 @ 240 Hz`, **Intel UHD Graphics**, Optimus hybrid bridge):

| Workload | Encoded FPS | Frame Time (`p50`) | CPU | RAM / Drop |
|---|---|---|---|---|
| **Idle** | — | — | `0.00–0.33%` | `9.2–46 MB` (incl. GPU monitor) |
| **1080p @ 60 FPS HEVC (`40 Mbps`, P1)** | **`60.02 FPS`** | `16.67 ms` | `0.7%` | `0` dropped |
| **2560×1600 @ 120 FPS HEVC (`40 Mbps`, P1)** | **`120.07 FPS`** | `8.34 ms` | `1.7%` | `0` dropped |
| **2560×1600 @ 165 FPS HEVC (`40 Mbps`, P1)** | **`164.42 FPS`** | `6.06 ms` | `1.7%` | `2` dropped |
| **2560×1600 @ 240 FPS HEVC (`40 Mbps`, P2)** | **`234.37 FPS`** | `4.17 ms` | `1.3–2.1%` | Mixed content (`~179–195` heavy motion) |

> On Optimus laptops, every unique `2560×1600` BGRA frame (`16.4 MB`) must traverse system RAM between the Intel iGPU and RTX 4070. Direct GPU-owned displays (MUX Switch / external dGPU port) avoid this copy entirely. See **[docs/BENCHMARK_REPORT.md](docs/BENCHMARK_REPORT.md)** and **[docs/TEST_REPORT.md](docs/TEST_REPORT.md)** for full matrices and methodology.

---

## Building from Source (Developers)

### Prerequisites
- Rust stable toolchain (`x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools (Desktop development with C++ & Windows SDK)

### Build, Test & Diagnostics
```powershell
# Format, check, test, lint
cargo fmt --check
cargo check --all-targets
cargo test
cargo clippy --all-targets

# Release builds
cargo build --release --bin framevault
cargo build --release --bin framevault-setup --features embed-exe

# Hardware diagnostics & verification
.\target\release\framevault.exe --diagnose
.\target\release\framevault.exe --self-test
.\target\release\framevault.exe --benchmark
.\target\release\framevault.exe --benchmark-highfps
```

### Architecture & Tech Stack

```text
src/
  main.rs            Entry point, single-instance guard, CLI diagnostics/benchmarks
  app/               Decoupled EngineController (independent of UI rendering)
  capture/           DXGI Desktop Duplication, WGC fallback, Optimus staging bridge
  encoder/           Dynamic nvEncodeAPI64.dll bindings, D3D11 VideoProcessor (BT.709 NV12)
  replay/            Disk-backed rolling buffer with hard generation/epoch boundaries
  recording/         Manual recording session & recovery loop
  screenshot/        Full-display native PNG capture
  audio/             WASAPI loopback/mic, multichannel downmix, SingleMixed mixer, MF AAC-LC
  storage/           Pure-Rust MP4 (ISO BMFF) & MKV (EBML) muxers, MF verification
  settings/          Validated JSON persistence (%APPDATA%\FrameVault\settings.json)
  shortcuts/         Global RegisterHotKey manager
  tray/              System tray icon & Start with Windows (HKCU Run)
  performance/       QPC FramePacer, high-res timer guard, NVML + PDH GPU telemetry
  ui/                Native Win32 + Direct2D + DirectWrite UI, toast & popup notifications
  error/             Typed FrameVaultError hierarchy
  bin/               Standalone Windows installer (framevault-setup.exe)
```

---

## Privacy & Security

FrameVault is **100% local and offline**:
- Zero network requests, accounts, cloud sync, telemetry, analytics, or ads.
- Recordings and settings stay strictly on your PC (`%APPDATA%\FrameVault\settings.json`).
- See **[SECURITY.md](SECURITY.md)** to report security issues.

---

## Troubleshooting

- **NVENC Unavailable:** Confirm your GPU has NVENC hardware (GT 1030 and MX series lack NVENC) and install NVIDIA Driver `522.25+`. Run `.\FrameVault.exe --diagnose` to inspect detected capabilities.
- **No Desktop Audio in Older Recordings:** Recordings created before `v1.0.0` (commit `180a25d`) stored `System Audio` on the secondary MP4 stream; new recordings automatically select `System Audio` as the default stream in Windows Media Player and Photos.
- **Switching Audio Devices:** Changing your output/input device in **Audio** automatically restarts active Instant Replay so the new endpoint takes effect immediately.
- **Hybrid Laptops (Optimus):** FrameVault captures from the display-owning iGPU and encodes on the NVIDIA GPU automatically. For sustained locked 240 FPS at `2560×1600`, enable **Discrete GPU Only / MUX Switch** mode if your laptop supports it.

---

## Contributing

Contributions and hardware compatibility reports are welcome! Please read **[CONTRIBUTING.md](CONTRIBUTING.md)** and open an issue using the templates in `.github/ISSUE_TEMPLATE/`.

---

## License & Acknowledgements

Licensed under the **[MIT License](LICENSE)**. Third-party crate licenses are documented in **[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)**.

Built with Rust, Microsoft Windows APIs (`windows-rs`), DXGI Desktop Duplication, Windows Graphics Capture, WASAPI, Media Foundation, Direct2D/DirectWrite, NVIDIA NVENC, and NVML.
