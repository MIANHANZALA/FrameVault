pub mod display;
pub mod dxgi;
pub mod optimus;
pub mod wgc;

pub use display::{enumerate_displays, find_display, DisplayInfo};
pub use optimus::{
    probe_cross_adapter_shared, OptimusFrameBridge, OptimusReadbackStage, OptimusUploadStage,
};

use crate::capture::dxgi::DxgiCapturer;
use crate::capture::wgc::WgcCapturer;
use crate::error::Result;
use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBackendKind {
    Dxgi,
    Wgc,
}

impl CaptureBackendKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dxgi => "DXGI Desktop Duplication",
            Self::Wgc => "Windows Graphics Capture",
        }
    }
}

enum ActiveBackend {
    Dxgi(DxgiCapturer),
    Wgc(WgcCapturer),
}

/// Unified full-display capturer: tries DXGI Desktop Duplication first and automatically
/// falls back to Windows Graphics Capture if DXGI cannot initialize.
pub struct DisplayCapture {
    pub display: DisplayInfo,
    pub backend_kind: CaptureBackendKind,
    backend: ActiveBackend,
}

impl DisplayCapture {
    pub fn open(disp: DisplayInfo) -> Result<Self> {
        match DxgiCapturer::new(disp.clone()) {
            Ok(dxgi) => {
                info!(
                    monitor = %disp.device_name,
                    adapter = %disp.adapter_name,
                    nvidia_owned = disp.is_nvidia_owned,
                    "Opened DXGI Desktop Duplication"
                );
                Ok(Self {
                    display: disp,
                    backend_kind: CaptureBackendKind::Dxgi,
                    backend: ActiveBackend::Dxgi(dxgi),
                })
            }
            Err(dxgi_err) => {
                warn!(
                    monitor = %disp.device_name,
                    "DXGI Desktop Duplication unavailable ({dxgi_err}); falling back to Windows Graphics Capture"
                );
                let wgc = WgcCapturer::new(disp.clone())?;
                Ok(Self {
                    display: disp,
                    backend_kind: CaptureBackendKind::Wgc,
                    backend: ActiveBackend::Wgc(wgc),
                })
            }
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        match &self.backend {
            ActiveBackend::Dxgi(d) => &d.device,
            ActiveBackend::Wgc(w) => &w.device,
        }
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        match &self.backend {
            ActiveBackend::Dxgi(d) => &d.context,
            ActiveBackend::Wgc(w) => &w.context,
        }
    }

    pub fn width(&self) -> u32 {
        match &self.backend {
            ActiveBackend::Dxgi(d) => d.width,
            ActiveBackend::Wgc(w) => w.width,
        }
    }

    pub fn height(&self) -> u32 {
        match &self.backend {
            ActiveBackend::Dxgi(d) => d.height,
            ActiveBackend::Wgc(w) => w.height,
        }
    }

    /// Acquires the next captured frame texture. Returns `Ok(None)` if no new frame arrived within `timeout_ms`.
    pub fn acquire_frame(&mut self, timeout_ms: u32) -> Result<Option<ID3D11Texture2D>> {
        match &mut self.backend {
            ActiveBackend::Dxgi(d) => d.acquire_frame(timeout_ms),
            ActiveBackend::Wgc(w) => w.try_get_frame(),
        }
    }

    pub fn release_frame(&mut self) {
        if let ActiveBackend::Dxgi(d) = &mut self.backend {
            d.release_frame();
        }
    }

    /// Recreates the capture backend after access-lost, device-removed, or display mode change.
    pub fn recover(&mut self) -> Result<()> {
        self.release_frame();
        let refreshed =
            find_display(&self.display.device_name).unwrap_or_else(|_| self.display.clone());
        let reopened = Self::open(refreshed)?;
        self.display = reopened.display;
        self.backend_kind = reopened.backend_kind;
        self.backend = reopened.backend;
        Ok(())
    }
}
