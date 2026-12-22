use crate::capture::display::{find_adapter_by_luid, DisplayInfo};
use crate::error::{FrameVaultError, Result};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

/// DXGI Desktop Duplication capturer bound to the adapter that actually owns the target display.
///
/// Copies every new desktop frame into an owned `D3D11_USAGE_DEFAULT` texture and calls
/// `ReleaseFrame()` immediately so:
/// 1. DWM composition is never stalled waiting on a held duplication surface.
/// 2. Subsequent `acquire_frame(0)` calls can never invalidate a previously returned texture.
pub struct DxgiCapturer {
    pub display: DisplayInfo,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    owned_tex: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    has_first_frame: bool,
    frame_acquired: bool,
}

impl DxgiCapturer {
    pub fn new(display: DisplayInfo) -> Result<Self> {
        let adapter = find_adapter_by_luid(display.adapter_luid)?;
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
            .map_err(|e| FrameVaultError::CaptureFailed {
                backend: "DXGI".into(),
                message: format!("D3D11CreateDevice on display adapter failed: {e}"),
            })?;

            let device = device.ok_or_else(|| FrameVaultError::CaptureFailed {
                backend: "DXGI".into(),
                message: "D3D11CreateDevice returned null device".into(),
            })?;
            let context = context.ok_or_else(|| FrameVaultError::CaptureFailed {
                backend: "DXGI".into(),
                message: "D3D11CreateDevice returned null context".into(),
            })?;

            let output = adapter.EnumOutputs(display.output_index).map_err(|e| {
                FrameVaultError::CaptureFailed {
                    backend: "DXGI".into(),
                    message: format!("EnumOutputs({}) failed: {e}", display.output_index),
                }
            })?;
            let output1: IDXGIOutput1 =
                output.cast().map_err(|e| FrameVaultError::CaptureFailed {
                    backend: "DXGI".into(),
                    message: format!("IDXGIOutput1 cast failed: {e}"),
                })?;

            let duplication =
                output1
                    .DuplicateOutput(&device)
                    .map_err(|e| FrameVaultError::CaptureFailed {
                        backend: "DXGI".into(),
                        message: format!(
                            "DuplicateOutput failed (HRESULT 0x{:08X}): {e}",
                            e.code().0 as u32
                        ),
                    })?;

            let desc = duplication.GetDesc();
            let width = desc.ModeDesc.Width.max(display.width);
            let height = desc.ModeDesc.Height.max(display.height);

            let owned_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut owned_tex = None;
            device
                .CreateTexture2D(&owned_desc, None, Some(&mut owned_tex))
                .map_err(|e| FrameVaultError::CaptureFailed {
                    backend: "DXGI".into(),
                    message: format!("Failed to create owned desktop texture: {e}"),
                })?;
            let owned_tex = owned_tex.ok_or_else(|| FrameVaultError::CaptureFailed {
                backend: "DXGI".into(),
                message: "CreateTexture2D returned null owned texture".into(),
            })?;

            Ok(Self {
                display,
                device,
                context,
                duplication,
                owned_tex,
                width,
                height,
                has_first_frame: false,
                frame_acquired: false,
            })
        }
    }

    /// Acquires the next desktop frame texture if updated within `timeout_ms`.
    /// Immediately copies into `self.owned_tex` and releases the DXGI duplication frame.
    /// Returns `Ok(None)` on timeout or cursor-only metadata updates (desktop image unchanged).
    pub fn acquire_frame(&mut self, timeout_ms: u32) -> Result<Option<ID3D11Texture2D>> {
        self.release_frame();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        unsafe {
            match self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
            {
                Ok(()) => {
                    self.frame_acquired = true;
                    let has_image_update = info.LastPresentTime != 0 || !self.has_first_frame;
                    let copied = if has_image_update {
                        if let Some(res) = resource {
                            if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                                self.context.CopyResource(&self.owned_tex, &tex);
                                self.has_first_frame = true;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    // Release immediately so DWM is never stalled and owned_tex stays valid.
                    self.release_frame();
                    if copied {
                        Ok(Some(self.owned_tex.clone()))
                    } else {
                        Ok(None)
                    }
                }
                Err(e) => {
                    let hr = e.code();
                    if hr == DXGI_ERROR_WAIT_TIMEOUT {
                        Ok(None)
                    } else if hr == DXGI_ERROR_ACCESS_LOST {
                        Err(FrameVaultError::DxgiAccessLost)
                    } else if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                        Err(FrameVaultError::DeviceLost(hr.0 as u32))
                    } else {
                        Err(FrameVaultError::CaptureFailed {
                            backend: "DXGI".into(),
                            message: format!("AcquireNextFrame failed: {e}"),
                        })
                    }
                }
            }
        }
    }

    pub fn release_frame(&mut self) {
        if self.frame_acquired {
            unsafe {
                let _ = self.duplication.ReleaseFrame();
            }
            self.frame_acquired = false;
        }
    }
}

impl Drop for DxgiCapturer {
    fn drop(&mut self) {
        self.release_frame();
    }
}
