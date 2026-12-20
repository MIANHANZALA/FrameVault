# Contributing to FrameVault

Thank you for your interest in improving FrameVault!

## Design Principles
1. **NVIDIA NVENC Only**: Do not add CPU software encoding, Intel Quick Sync, or AMD AMF fallbacks.
2. **Minimal Resource Footprint**: Avoid heavyweight frameworks (Electron, WebView2), unnecessary allocations, or background polling.
3. **Zero Telemetry**: Keep FrameVault strictly local with no network connections, analytics, or accounts.
4. **Honest Compatibility Reporting**: Never mark GPU hardware as verified unless it was tested on physical silicon.

## Development Workflow
1. Fork the repository and create a feature branch from `main`.
2. Ensure the Windows toolchain works (`rustc` stable, `x86_64-pc-windows-msvc`, Visual Studio 2022 Build Tools).
3. Run all checks before opening a pull request:
   ```powershell
   cargo fmt --check
   cargo check --all-targets
   cargo test
   cargo clippy --all-targets
   cargo build --release
   ```
4. If you have an NVIDIA GPU, run and attach output from:
   ```powershell
   cargo run --release --features console --bin framevault -- --self-test
   ```
5. Open a pull request describing your changes and hardware test environment.
