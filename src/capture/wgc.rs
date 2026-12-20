use crate::capture::display::{find_adapter_by_luid, DisplayInfo};
use crate::error::{FrameVaultError, Result};
use windows::core::Interface;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

/// Windows Graphics Capture (WGC) fallback backend for monitors where DXGI Desktop Duplication
/// is unavailable (e.g. certain hybrid GPU, RDP, or secure-window configurations).
pub struct WgcCapturer {
    pub display: DisplayInfo,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    _item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pub width: u32,
    pub height: u32,
}

impl WgcCapturer {
    pub fn new(display: DisplayInfo) -> Result<Self> {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);

            let adapter = find_adapter_by_luid(display.adapter_luid)?;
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
                backend: "WGC".into(),
                message: format!("D3D11CreateDevice failed: {e}"),
            })?;

            let device = device.ok_or_else(|| FrameVaultError::CaptureFailed {
                backend: "WGC".into(),
                message: "Null D3D11 device".into(),
            })?;
            let context = context.ok_or_else(|| FrameVaultError::CaptureFailed {
                backend: "WGC".into(),
                message: "Null D3D11 context".into(),
            })?;

            let dxgi_device: IDXGIDevice = device.cast()?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device).map_err(|e| {
                FrameVaultError::CaptureFailed {
                    backend: "WGC".into(),
                    message: format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"),
                }
            })?;
            let d3d_winrt_device: IDirect3DDevice = inspectable.cast()?;

            let interop: IGraphicsCaptureItemInterop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(|e| FrameVaultError::CaptureFailed {
                        backend: "WGC".into(),
                        message: format!("IGraphicsCaptureItemInterop factory failed: {e}"),
                    })?;

            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(display.hmonitor_handle())
                .map_err(|e| FrameVaultError::CaptureFailed {
                    backend: "WGC".into(),
                    message: format!("CreateForMonitor failed: {e}"),
                })?;

            let size = item.Size().map_err(|e| FrameVaultError::CaptureFailed {
                backend: "WGC".into(),
                message: format!("item.Size() failed: {e}"),
            })?;

            let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &d3d_winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )
            .map_err(|e| FrameVaultError::CaptureFailed {
                backend: "WGC".into(),
                message: format!("CreateFreeThreaded failed: {e}"),
            })?;

            let session = frame_pool.CreateCaptureSession(&item).map_err(|e| {
                FrameVaultError::CaptureFailed {
                    backend: "WGC".into(),
                    message: format!("CreateCaptureSession failed: {e}"),
                }
            })?;
            let _ = session.SetIsCursorCaptureEnabled(true);
            let _ = session.SetIsBorderRequired(false);
            session
                .StartCapture()
                .map_err(|e| FrameVaultError::CaptureFailed {
                    backend: "WGC".into(),
                    message: format!("StartCapture failed: {e}"),
                })?;

            Ok(Self {
                display,
                device,
                context,
                _item: item,
                frame_pool,
                session,
                width: size.Width.max(1) as u32,
                height: size.Height.max(1) as u32,
            })
        }
    }

    /// Returns the latest available captured frame texture, or `Ok(None)` if none is queued.
    pub fn try_get_frame(&mut self) -> Result<Option<ID3D11Texture2D>> {
        let frame = match self.frame_pool.TryGetNextFrame() {
            Ok(f) => f,
            Err(_) => return Ok(None),
        };
        let surface = frame
            .Surface()
            .map_err(|e| FrameVaultError::CaptureFailed {
                backend: "WGC".into(),
                message: format!("Surface() failed: {e}"),
            })?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let content_size = frame.ContentSize().unwrap_or(windows::Graphics::SizeInt32 {
            Width: self.width as i32,
            Height: self.height as i32,
        });
        if content_size.Width > 0 && content_size.Height > 0 {
            self.width = content_size.Width as u32;
            self.height = content_size.Height as u32;
        }
        Ok(Some(tex))
    }
}

impl Drop for WgcCapturer {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}
