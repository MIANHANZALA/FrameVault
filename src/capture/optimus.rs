use crate::capture::display::luid_eq;
use crate::error::{FrameVaultError, Result};
use tracing::info;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

/// Active frame-transfer strategy between display-owning adapter and NVIDIA encoder adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimusTransferMode {
    /// Display is wired directly to the NVIDIA GPU (zero-copy `CopyResource`).
    DirectGpu,
    /// Cross-adapter Optimus laptop using double-buffered pipelined staging + upload threads.
    PipelinedStaging,
}

impl OptimusTransferMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::DirectGpu => "DirectGPU",
            Self::PipelinedStaging => "PipelinedStaging",
        }
    }
}

/// Stage 1 of the pipelined Optimus bridge (runs on the capture/iGPU thread).
/// Uses double-buffered staging textures (`staging[2]`) so GPU readback (`CopyResource`)
/// can overlap with CPU mapping/copying into a recycled `Vec<u8>` buffer.
pub struct OptimusReadbackStage {
    width: u32,
    height: u32,
    context: ID3D11DeviceContext,
    staging: [ID3D11Texture2D; 2],
    write_idx: usize,
    primed: bool,
}

unsafe impl Send for OptimusReadbackStage {}

impl OptimusReadbackStage {
    pub fn new(
        src_device: ID3D11Device,
        src_context: ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let s0 = create_tex(
            &src_device,
            width,
            height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
            0,
        )?;
        let s1 = create_tex(
            &src_device,
            width,
            height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
            0,
        )?;
        Ok(Self {
            width,
            height,
            context: src_context,
            staging: [s0, s1],
            write_idx: 0,
            primed: false,
        })
    }

    /// Copies `src_tex` into the staging ring and reads the ready frame into `out`.
    /// Returns `Ok(true)` if `out` contains a valid BGRA frame ready for Stage 2 upload,
    /// or `Ok(false)` on the single priming frame.
    pub fn readback_into(&mut self, src_tex: &ID3D11Texture2D, out: &mut Vec<u8>) -> Result<bool> {
        let w_idx = self.write_idx;
        let r_idx = w_idx ^ 1;
        let row_bytes = (self.width as usize) * 4;
        let needed = row_bytes * (self.height as usize);
        if out.len() != needed {
            out.resize(needed, 0);
        }

        unsafe {
            // Queue async GPU->staging copy into slot `w_idx`.
            self.context.CopyResource(&self.staging[w_idx], src_tex);
            self.write_idx = r_idx;

            // On the very first frame, also map immediately so we don't drop frame 0.
            let map_idx = if self.primed { r_idx } else { w_idx };
            self.primed = true;

            let mut src_map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(
                    &self.staging[map_idx],
                    0,
                    D3D11_MAP_READ,
                    0,
                    Some(&mut src_map),
                )
                .map_err(|e| {
                    FrameVaultError::OptimusTransfer(format!("Map staging failed: {e}"))
                })?;

            let src_pitch = src_map.RowPitch as usize;
            let src_ptr = src_map.pData as *const u8;
            let dst_ptr = out.as_mut_ptr();
            if src_pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, needed);
            } else {
                for y in 0..(self.height as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * src_pitch),
                        dst_ptr.add(y * row_bytes),
                        row_bytes,
                    );
                }
            }
            self.context.Unmap(&self.staging[map_idx], 0);
        }
        Ok(true)
    }
}

/// Stage 2 of the pipelined Optimus bridge (runs on the NVIDIA encode thread).
/// Uploads recycled CPU BGRA bytes into a `D3D11_USAGE_DYNAMIC` texture via `WRITE_DISCARD`
/// and promotes to a GPU-default texture for NVENC color conversion.
pub struct OptimusUploadStage {
    width: u32,
    height: u32,
    context: ID3D11DeviceContext,
    dst_dynamic: ID3D11Texture2D,
    dst_default: ID3D11Texture2D,
}

unsafe impl Send for OptimusUploadStage {}

impl OptimusUploadStage {
    pub fn new(
        dst_device: ID3D11Device,
        dst_context: ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let dst_dynamic = create_tex(
            &dst_device,
            width,
            height,
            D3D11_USAGE_DYNAMIC,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            D3D11_CPU_ACCESS_WRITE.0 as u32,
            0,
        )?;
        let dst_default = create_tex(
            &dst_device,
            width,
            height,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            0,
            0,
        )?;
        Ok(Self {
            width,
            height,
            context: dst_context,
            dst_dynamic,
            dst_default,
        })
    }

    pub fn upload(&mut self, bgra: &[u8]) -> Result<&ID3D11Texture2D> {
        let row_bytes = (self.width as usize) * 4;
        let expected = row_bytes * (self.height as usize);
        if bgra.len() < expected {
            return Err(FrameVaultError::OptimusTransfer(
                "BGRA buffer shorter than expected frame size".into(),
            ));
        }

        unsafe {
            let mut dst_map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(
                    &self.dst_dynamic,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut dst_map),
                )
                .map_err(|e| {
                    FrameVaultError::OptimusTransfer(format!("Map dynamic failed: {e}"))
                })?;

            let dst_pitch = dst_map.RowPitch as usize;
            let src_ptr = bgra.as_ptr();
            let dst_ptr = dst_map.pData as *mut u8;
            if dst_pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, expected);
            } else {
                for y in 0..(self.height as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * row_bytes),
                        dst_ptr.add(y * dst_pitch),
                        row_bytes,
                    );
                }
            }
            self.context.Unmap(&self.dst_dynamic, 0);
            self.context
                .CopyResource(&self.dst_default, &self.dst_dynamic);
        }
        Ok(&self.dst_default)
    }
}

/// Probes whether cross-adapter D3D11 shared keyed-mutex textures are supported (diagnostic only).
pub fn probe_cross_adapter_shared(src_device: &ID3D11Device, width: u32, height: u32) -> bool {
    create_tex(
        src_device,
        width.min(64),
        height.min(64),
        D3D11_USAGE_DEFAULT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        0,
        D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
    )
    .is_ok()
}

/// Transfers captured BGRA frames from the display-owning adapter (e.g. Intel UHD on Optimus)
/// to the NVIDIA encoder D3D11 device without per-frame heap allocations.
/// When both adapters share the same LUID, executes a direct GPU-side `CopyResource`.
pub struct OptimusFrameBridge {
    same_adapter: bool,
    mode: OptimusTransferMode,
    width: u32,
    height: u32,
    src_device: ID3D11Device,
    src_context: ID3D11DeviceContext,
    dst_device: ID3D11Device,
    dst_context: ID3D11DeviceContext,
    src_staging: Option<ID3D11Texture2D>,
    dst_dynamic: Option<ID3D11Texture2D>,
    dst_default: ID3D11Texture2D,
}

impl OptimusFrameBridge {
    pub fn new(
        src_luid: LUID,
        dst_luid: LUID,
        src_device: ID3D11Device,
        src_context: ID3D11DeviceContext,
        dst_device: ID3D11Device,
        dst_context: ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let same_adapter = luid_eq(src_luid, dst_luid);
        let mode = if same_adapter {
            OptimusTransferMode::DirectGpu
        } else {
            let shared_probe = probe_cross_adapter_shared(&src_device, width, height);
            info!(
                cross_adapter_shared_supported = shared_probe,
                mode = "PipelinedStaging",
                "Optimus hybrid bridge initialized"
            );
            OptimusTransferMode::PipelinedStaging
        };

        let dst_default = create_tex(
            &dst_device,
            width,
            height,
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            0,
            0,
        )?;

        let (src_staging, dst_dynamic) = if same_adapter {
            (None, None)
        } else {
            let stg = create_tex(
                &src_device,
                width,
                height,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
                0,
            )?;
            let dyn_tex = create_tex(
                &dst_device,
                width,
                height,
                D3D11_USAGE_DYNAMIC,
                D3D11_BIND_SHADER_RESOURCE.0 as u32,
                D3D11_CPU_ACCESS_WRITE.0 as u32,
                0,
            )?;
            (Some(stg), Some(dyn_tex))
        };

        Ok(Self {
            same_adapter,
            mode,
            width,
            height,
            src_device,
            src_context,
            dst_device,
            dst_context,
            src_staging,
            dst_dynamic,
            dst_default,
        })
    }

    pub fn is_direct_gpu_path(&self) -> bool {
        self.same_adapter
    }

    pub fn transfer_mode(&self) -> OptimusTransferMode {
        self.mode
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Copies `src_tex` from the capture device into the NVIDIA encoder device texture.
    /// Returns a reference to the reusable `ID3D11Texture2D` on the NVIDIA device.
    pub fn transfer(&mut self, src_tex: &ID3D11Texture2D) -> Result<&ID3D11Texture2D> {
        unsafe {
            if self.same_adapter {
                self.dst_context.CopyResource(&self.dst_default, src_tex);
                return Ok(&self.dst_default);
            }

            let src_staging = self.src_staging.as_ref().ok_or_else(|| {
                FrameVaultError::OptimusTransfer("Missing staging texture".into())
            })?;
            let dst_dynamic = self.dst_dynamic.as_ref().ok_or_else(|| {
                FrameVaultError::OptimusTransfer("Missing dynamic texture".into())
            })?;

            self.src_context.CopyResource(src_staging, src_tex);

            let mut src_map = D3D11_MAPPED_SUBRESOURCE::default();
            self.src_context
                .Map(src_staging, 0, D3D11_MAP_READ, 0, Some(&mut src_map))
                .map_err(|e| {
                    FrameVaultError::OptimusTransfer(format!("Map staging failed: {e}"))
                })?;

            let mut dst_map = D3D11_MAPPED_SUBRESOURCE::default();
            if let Err(e) = self.dst_context.Map(
                dst_dynamic,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&mut dst_map),
            ) {
                self.src_context.Unmap(src_staging, 0);
                return Err(FrameVaultError::OptimusTransfer(format!(
                    "Map dynamic failed: {e}"
                )));
            }

            let row_bytes = (self.width as usize) * 4;
            let src_pitch = src_map.RowPitch as usize;
            let dst_pitch = dst_map.RowPitch as usize;
            let src_ptr = src_map.pData as *const u8;
            let dst_ptr = dst_map.pData as *mut u8;

            if src_pitch == dst_pitch && src_pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, row_bytes * self.height as usize);
            } else {
                for y in 0..(self.height as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * src_pitch),
                        dst_ptr.add(y * dst_pitch),
                        row_bytes,
                    );
                }
            }

            self.dst_context.Unmap(dst_dynamic, 0);
            self.src_context.Unmap(src_staging, 0);

            self.dst_context
                .CopyResource(&self.dst_default, dst_dynamic);
            Ok(&self.dst_default)
        }
    }

    /// Reads the current capture texture to tightly-packed BGRA bytes (used for PNG screenshots).
    pub fn read_bgra_pixels(&self, src_tex: &ID3D11Texture2D) -> Result<Vec<u8>> {
        let staging = create_tex(
            &self.src_device,
            self.width,
            self.height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
            0,
        )?;
        unsafe {
            self.src_context.CopyResource(&staging, src_tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.src_context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .map_err(|e| FrameVaultError::ScreenshotFailed(format!("Map failed: {e}")))?;

            let row_bytes = (self.width as usize) * 4;
            let src_pitch = map.RowPitch as usize;
            let mut out = vec![0u8; row_bytes * self.height as usize];
            let src_ptr = map.pData as *const u8;
            for y in 0..(self.height as usize) {
                std::ptr::copy_nonoverlapping(
                    src_ptr.add(y * src_pitch),
                    out.as_mut_ptr().add(y * row_bytes),
                    row_bytes,
                );
            }
            self.src_context.Unmap(&staging, 0);
            Ok(out)
        }
    }

    pub fn dst_device(&self) -> &ID3D11Device {
        &self.dst_device
    }
}

fn create_tex(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind_flags,
        CPUAccessFlags: cpu_access_flags,
        MiscFlags: misc_flags,
    };
    let mut tex = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
    }
    tex.ok_or_else(|| FrameVaultError::OptimusTransfer("CreateTexture2D returned null".into()))
}
