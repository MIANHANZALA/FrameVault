use crate::capture::display::{find_adapter_by_luid, DisplayInfo};
use crate::error::{FrameVaultError, Result};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

/// DXGI Desktop Duplication capturer bound to the adapter that actually owns the target display.
pub struct DxgiCapturer {
    pub display: DisplayInfo,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    pub width: u32,
    pub height: u32,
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

            Ok(Self {
                display,
                device,
                context,
                duplication,
                width,
                height,
                frame_acquired: false,
            })
        }
    }

    /// Acquires the next desktop frame texture if updated within `timeout_ms`.
    /// Returns `Ok(None)` on timeout (desktop image unchanged).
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
                    if let Some(res) = resource {
                        let tex: ID3D11Texture2D =
                            res.cast().map_err(|e| FrameVaultError::CaptureFailed {
                                backend: "DXGI".into(),
                                message: format!("ID3D11Texture2D cast failed: {e}"),
                            })?;
                        Ok(Some(tex))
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
