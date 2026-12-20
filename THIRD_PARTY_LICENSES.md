# Third-Party Dependencies & Licenses

FrameVault itself is licensed under the MIT License (`LICENSE`).

## Rust Crates

| Crate | Version | License | Purpose |
|---|---|---|---|
| `windows` | 0.58 | MIT OR Apache-2.0 | Official Microsoft Win32, DXGI, D3D11, Direct2D, DirectWrite, WASAPI, MediaFoundation, WGC bindings |
| `libloading` | 0.8 | ISC | Runtime dynamic loading of `nvEncodeAPI64.dll` |
| `png` | 0.17 | MIT OR Apache-2.0 | Fast PNG encoding for native screenshots |
| `serde` | 1.0 | MIT OR Apache-2.0 | Settings serialization/deserialization |
| `serde_json` | 1.0 | MIT OR Apache-2.0 | Persistent JSON configuration |
| `crossbeam-channel` | 0.5 | MIT OR Apache-2.0 | Bounded lock-free audio packet channels |
| `thiserror` | 2.0 | MIT OR Apache-2.0 | Typed error definitions |
| `tracing` | 0.1 | MIT | Structured diagnostics logging |
| `tracing-subscriber` | 0.3 | MIT | Log formatting and filtering |
| `winresource` | 0.1 | MIT | Build-time embedding of Windows icon and DPI manifest |

## System / Driver Libraries (Loaded at Runtime, Not Bundled)

- **NVIDIA Video Codec SDK / `nvEncodeAPI64.dll`**: Provided by the user's installed NVIDIA display driver. FrameVault dynamically loads this library at runtime using `libloading` and does not redistribute NVIDIA binaries.
- **Windows OS APIs**: `d3d11.dll`, `dxgi.dll`, `d2d1.dll`, `dwrite.dll`, `mfplat.dll`, `shell32.dll`, `user32.dll`, `dwmapi.dll` — standard Windows 10/11 system components.
