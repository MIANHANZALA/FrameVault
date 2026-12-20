use crate::capture::display::{wide_nul_to_string, NVIDIA_VENDOR_ID};
use crate::encoder::nvenc_sys::*;
use crate::error::{FrameVaultError, Result};
use crate::settings::VideoCodec;
use libloading::Library;
use windows::core::Interface;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1};

#[derive(Debug, Clone)]
pub struct NvencCapabilities {
    pub adapter_name: String,
    pub adapter_luid: LUID,
    pub vram_mb: u64,
    pub driver_api_version: u32,
    pub supports_h264: bool,
    pub supports_hevc: bool,
    pub supports_av1: bool,
}

impl NvencCapabilities {
    pub fn supports(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::H264 => self.supports_h264,
            VideoCodec::Hevc => self.supports_hevc,
            VideoCodec::Av1 => self.supports_av1,
        }
    }

    pub fn api_version_string(&self) -> String {
        let major = self.driver_api_version >> 4;
        let minor = self.driver_api_version & 0x0F;
        format!("{major}.{minor}")
    }
}

/// Finds the primary NVIDIA GPU adapter (`VendorId == 0x10DE`).
pub fn find_nvidia_adapter() -> Result<(IDXGIAdapter1, String, LUID, u64)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            let desc = adapter.GetDesc1()?;
            if desc.VendorId == NVIDIA_VENDOR_ID {
                let name = wide_nul_to_string(&desc.Description);
                let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
                return Ok((adapter, name, desc.AdapterLuid, vram_mb));
            }
            idx += 1;
        }
    }
    Err(FrameVaultError::NoNvidiaGpu)
}

/// Creates a D3D11 device + context bound strictly to the NVIDIA adapter.
pub fn create_nvidia_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext, String, LUID, u64)>
{
    let (adapter, name, luid, vram_mb) = find_nvidia_adapter()?;
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| FrameVaultError::NvencUnavailable(format!("D3D11CreateDevice failed: {e}")))?;

        let device = device
            .ok_or_else(|| FrameVaultError::NvencUnavailable("Null NVIDIA D3D11 device".into()))?;
        let context = context
            .ok_or_else(|| FrameVaultError::NvencUnavailable("Null NVIDIA D3D11 context".into()))?;

        Ok((device, context, name, luid, vram_mb))
    }
}

/// Loads `nvEncodeAPI64.dll` and initializes the NVENC function dispatch table
/// using the best matching `NvencApiProfile` for the installed NVIDIA driver.
pub fn load_nvenc_api() -> Result<(Library, Box<NV_ENCODE_API_FUNCTION_LIST>, NvencApiProfile)> {
    unsafe {
        let lib = Library::new("nvEncodeAPI64.dll").map_err(|e| {
            FrameVaultError::NvencUnavailable(format!(
                "Could not load nvEncodeAPI64.dll ({e}). Install or update NVIDIA drivers."
            ))
        })?;

        let get_max_ver: libloading::Symbol<FnNvEncodeAPIGetMaxSupportedVersion> = lib
            .get(b"NvEncodeAPIGetMaxSupportedVersion\0")
            .map_err(|e| {
                FrameVaultError::NvencUnavailable(format!(
                    "Missing NvEncodeAPIGetMaxSupportedVersion: {e}"
                ))
            })?;

        let mut max_ver = 0u32;
        let status = get_max_ver(&mut max_ver);
        if status != NV_ENC_SUCCESS {
            return Err(FrameVaultError::NvencError {
                code: status,
                message: format!(
                    "NvEncodeAPIGetMaxSupportedVersion failed ({})",
                    status_name(status)
                ),
            });
        }
        let profile = NvencApiProfile::for_max_driver_version(max_ver).ok_or_else(|| {
            FrameVaultError::NvencUnavailable(format!(
                "NVIDIA driver reports NVENC API v{}.{}, but FrameVault requires v12.0 or newer (driver 522.25+).",
                max_ver >> 4,
                max_ver & 0xF
            ))
        })?;
        tracing::info!(
            max_major = max_ver >> 4,
            max_minor = max_ver & 0xF,
            selected_major = profile.major,
            selected_minor = profile.minor,
            "nvEncodeAPI64.dll negotiated API profile"
        );

        let create_instance: libloading::Symbol<FnNvEncodeAPICreateInstance> =
            lib.get(b"NvEncodeAPICreateInstance\0").map_err(|e| {
                FrameVaultError::NvencUnavailable(format!("Missing NvEncodeAPICreateInstance: {e}"))
            })?;

        let mut fn_list = Box::new(NV_ENCODE_API_FUNCTION_LIST::default());
        fn_list.version = profile.fn_list_ver;
        let status = create_instance(&mut *fn_list);
        if status != NV_ENC_SUCCESS {
            return Err(FrameVaultError::NvencError {
                code: status,
                message: format!(
                    "NvEncodeAPICreateInstance failed ({}) — driver max API v{}.{}",
                    status_name(status),
                    max_ver >> 4,
                    max_ver & 0xF
                ),
            });
        }

        Ok((lib, fn_list, profile))
    }
}

/// Detects the NVIDIA GPU and queries NVENC hardware codec support (H.264, HEVC, AV1).
pub fn detect_capabilities() -> Result<NvencCapabilities> {
    let (device, _ctx, adapter_name, adapter_luid, vram_mb) = create_nvidia_d3d11_device()?;
    let (_lib, fn_list, profile) = load_nvenc_api()?;

    unsafe {
        let open_ex = fn_list.nvEncOpenEncodeSessionEx.ok_or_else(|| {
            FrameVaultError::NvencUnavailable("nvEncOpenEncodeSessionEx missing".into())
        })?;
        let mut encoder: NvEncPtr = std::ptr::null_mut();
        let mut session_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
            version: profile.open_session_ver,
            deviceType: NV_ENC_DEVICE_TYPE_DIRECTX,
            device: device.as_raw(),
            apiVersion: profile.api_version,
            ..Default::default()
        };
        let status = open_ex(&mut session_params, &mut encoder);
        if status != NV_ENC_SUCCESS || encoder.is_null() {
            return Err(FrameVaultError::NvencError {
                code: status,
                message: format!(
                    "Failed to open NVENC session on {adapter_name} ({})",
                    status_name(status)
                ),
            });
        }

        let mut supports_h264 = false;
        let mut supports_hevc = false;
        let mut supports_av1 = false;

        if let (Some(get_count), Some(get_guids)) =
            (fn_list.nvEncGetEncodeGUIDCount, fn_list.nvEncGetEncodeGUIDs)
        {
            let mut count = 0u32;
            if get_count(encoder, &mut count) == NV_ENC_SUCCESS && count > 0 {
                let mut guids = vec![GUID::default(); count as usize];
                let mut filled = 0u32;
                if get_guids(encoder, guids.as_mut_ptr(), count, &mut filled) == NV_ENC_SUCCESS {
                    for g in &guids[..(filled as usize).min(guids.len())] {
                        if *g == NV_ENC_CODEC_H264_GUID {
                            supports_h264 = true;
                        } else if *g == NV_ENC_CODEC_HEVC_GUID {
                            supports_hevc = true;
                        } else if *g == NV_ENC_CODEC_AV1_GUID {
                            supports_av1 = true;
                        }
                    }
                }
            }
        }

        if let Some(destroy) = fn_list.nvEncDestroyEncoder {
            let _ = destroy(encoder);
        }

        Ok(NvencCapabilities {
            adapter_name,
            adapter_luid,
            vram_mb,
            driver_api_version: (profile.major << 4) | profile.minor,
            supports_h264,
            supports_hevc,
            supports_av1,
        })
    }
}
