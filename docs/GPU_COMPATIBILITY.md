# FrameVault — NVIDIA GPU Compatibility Matrix

FrameVault is strictly **NVIDIA NVENC only**. It never silently falls back to CPU software encoding, Intel Quick Sync, or AMD AMF.

## Status Definitions
- **Hardware-Verified**: Tested directly on physical hardware with `framevault.exe --self-test`.
- **Expected**: Supported per official NVIDIA NVENC Video Encode/Decode Support Matrix and compatible with FrameVault's negotiated NVENC API `12.0–13.1` profiles (not physically tested in this repository).
- **Unsupported**: No NVENC hardware encoder, or driver too old for NVENC API `12.0+` (minimum driver `522.25+` on Windows).

---

## GPU Architecture Matrix

| Generation | Example GPUs | Status | H.264 | HEVC | AV1 | Notes |
|---|---|---|---|---|---|---|
| **Ada Lovelace (RTX 40)** | **RTX 4070 Laptop GPU** (Driver `621.47`, NVENC `v13.1`) | **Hardware-Verified** | **Yes (Verified)** | **Yes (Verified)** | **Yes (Verified)** | Tested in **Optimus hybrid** mode (`Intel UHD Graphics` presenting primary display); H.264 MP4, HEVC MKV, and AV1 MP4 encoded on real hardware |
| **Ada Lovelace (RTX 40)** | RTX 4090, 4080, 4070 Ti, 4070, 4060 Ti, 4060, Laptop variants | Expected | Yes | Yes | Yes | Dual NVENC on 4070 Ti+/4080/4090 |
| **Blackwell (RTX 50)** | RTX 5090, 5080, 5070 Ti, 5070, 5060 series | Expected | Yes | Yes | Yes | Supported via NVENC API `13.x` |
| **Ampere (RTX 30)** | RTX 3090 Ti, 3090, 3080 Ti, 3080, 3070 Ti, 3070, 3060 Ti, 3060, 3050 | Expected | Yes | Yes | No | AV1 is decode-only on Ampere |
| **Turing (RTX 20 / GTX 16)** | RTX 2080 Ti–2060, GTX 1660 Ti, 1660 Super, 1660, 1650 Super | Expected | Yes | Yes | No | 6th-gen NVENC (improved quality) |
| **Turing (GTX 1650 TU117)** | GTX 1650 (GDDR5/non-Super TU117) | Expected (Volta NVENC) | Yes | Yes | No | Uses Volta-generation NVENC, not Turing NVENC |
| **Volta** | Titan V | Expected | Yes | Yes | No | Driver `522.25+` required |
| **Pascal (GTX 10)** | GTX 1080 Ti, 1080, 1070 Ti, 1070, 1060, 1050 Ti, 1050 | Expected | Yes | Yes | No | Verify driver supports NVENC API `12.0+` |
| **Maxwell (GTX 900 / 750)** | GTX 980 Ti–950, GTX 750 / 750 Ti | Expected (Legacy) | Yes | Partial (GM206+) | No | Last-gen legacy driver support; API `12.x` required |
| **Kepler (GTX 600 / 700)** | GTX 680–650, GTX 780–760 | **Unsupported** | — | — | — | Legacy drivers lack NVENC API `12.0+` |
| **GT / MX Series (No NVENC)** | GT 1030, GT 710/730, MX150, MX250, MX330, MX350, MX450, MX550 | **Unsupported** | — | — | — | Physically lack NVENC hardware encoder silicon |
| **Intel / AMD GPUs** | Intel UHD/Iris/Arc, AMD Radeon RX | **Unsupported** | — | — | — | FrameVault requires NVIDIA NVENC |

---

## NVENC API Compatibility

FrameVault dynamically loads `nvEncodeAPI64.dll` at runtime and negotiates the matching `NvencApiProfile`:

| Driver Max API | Negotiated Profile | Approximate Windows Driver |
|---|---|---|
| `13.1+` | `v13.1` | `590+ / 6xx` (**Verified on `621.47`**) |
| `13.0` | `v13.0` | `570+` |
| `12.2` | `v12.2` | `551.76+` |
| `12.1` | `v12.1` | `531.61+` |
| `12.0` | `v12.0` | `522.25+` |
| `< 12.0` | Unsupported | Clear `NvencUnavailable` error returned |

---

## Optimus / Hybrid Graphics Support

- **Verified:** `\\.\DISPLAY1` (`2560×1600 @ 240 Hz`) owned by `Intel(R) UHD Graphics` (`0x8086`), encoded on `NVIDIA GeForce RTX 4070 Laptop GPU` (`0x10DE`).
- **Behavior:** FrameVault enumerates each display's **actual owning DXGI adapter** (never assuming the NVIDIA GPU owns the monitor), captures from that adapter, and bridges frames to the NVIDIA device for NVENC encoding.
- When the display is wired directly to the NVIDIA GPU (`nvidia_owned = true`, e.g., MUX switch / external DP/HDMI port), FrameVault uses the direct GPU-side `CopyResource` path with zero CPU frame copies.

---

## Submitting Hardware Test Results

Help expand the **Hardware-Verified** list by running FrameVault's built-in diagnostic command:

```powershell
.\FrameVault.exe --diagnose
```

It prints your NVIDIA GPU model, driver version, negotiated NVENC API version, independent `H.264` / `HEVC` / `AV1` support, display/Optimus topology, and a ready-to-paste Markdown table row. Open a GitHub Issue with the title `Hardware Report: <Your GPU Model>` and paste the output (and optionally results from `.\FrameVault.exe --self-test`).

