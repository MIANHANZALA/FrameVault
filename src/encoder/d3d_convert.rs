use crate::error::{FrameVaultError, Result};
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL;

/// GPU-side D3D11 Video Processor performing BGRA -> NV12 conversion and optional scaling
/// entirely on the NVIDIA GPU (zero CPU pixel conversion).
/// Caches the input view for the reusable bridge texture to avoid per-frame COM allocations.
pub struct D3dVideoConverter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    cached_in_ptr: usize,
    cached_in_view: Option<ID3D11VideoProcessorInputView>,
    out_views: Vec<(usize, ID3D11VideoProcessorOutputView)>,
}

impl D3dVideoConverter {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
    ) -> Result<Self> {
        unsafe {
            let video_device: ID3D11VideoDevice = device.cast().map_err(|e| {
                FrameVaultError::NvencUnavailable(format!("ID3D11VideoDevice unavailable: {e}"))
            })?;
            let video_context: ID3D11VideoContext = context.cast().map_err(|e| {
                FrameVaultError::NvencUnavailable(format!("ID3D11VideoContext unavailable: {e}"))
            })?;

            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };

            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&desc)
                .map_err(|e| {
                    FrameVaultError::NvencUnavailable(format!(
                        "CreateVideoProcessorEnumerator failed: {e}"
                    ))
                })?;

            let processor = video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| {
                    FrameVaultError::NvencUnavailable(format!("CreateVideoProcessor failed: {e}"))
                })?;

            let src_rect = RECT {
                left: 0,
                top: 0,
                right: in_w as i32,
                bottom: in_h as i32,
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: out_w as i32,
                bottom: out_h as i32,
            };
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Disable driver auto-contrast/color enhancements so recordings match the screen.
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Capture textures are full-range 0-255 sRGB BGRA; encoded NV12 is studio/limited BT.709.
            // D3D11_VIDEO_PROCESSOR_COLOR_SPACE bit order:
            //   bit 0: Usage (0=playback)
            //   bit 1: RGB_Range (0=full 0-255, 1=limited 16-235)
            //   bit 2: YCbCr_Matrix (0=BT.601, 1=BT.709)
            //   bit 3: YCbCr_xvYCC (0=conventional)
            //   bits 4..5: Nominal_Range (1=16-235 studio, 2=0-255 full)
            let input_color_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (2 << 4), // 0x24: full-range 0-255 RGB, BT.709
            };
            let output_color_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4), // 0x14: studio/limited 16-235 YCbCr, BT.709
            };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &input_color_space);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &output_color_space);
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));

            Ok(Self {
                video_device,
                video_context,
                enumerator,
                processor,
                cached_in_ptr: 0,
                cached_in_view: None,
                out_views: Vec::with_capacity(4),
            })
        }
    }

    pub fn convert(
        &mut self,
        src_bgra: &ID3D11Texture2D,
        dst_nv12: &ID3D11Texture2D,
    ) -> Result<()> {
        unsafe {
            let src_ptr = src_bgra.as_raw() as usize;
            if self.cached_in_ptr != src_ptr || self.cached_in_view.is_none() {
                let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous:
                        windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                            Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPIV {
                                MipSlice: 0,
                                ArraySlice: 0,
                            },
                        },
                };
                let mut in_view = None;
                self.video_device
                    .CreateVideoProcessorInputView(
                        src_bgra,
                        &self.enumerator,
                        &in_desc,
                        Some(&mut in_view),
                    )
                    .map_err(|e| FrameVaultError::NvencError {
                        code: e.code().0,
                        message: format!("CreateVideoProcessorInputView failed: {e}"),
                    })?;
                self.cached_in_ptr = src_ptr;
                self.cached_in_view = in_view;
            }

            let dst_ptr = dst_nv12.as_raw() as usize;
            let out_idx = match self.out_views.iter().position(|(p, _)| *p == dst_ptr) {
                Some(i) => i,
                None => {
                    let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        Anonymous:
                            windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                                Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPOV {
                                    MipSlice: 0,
                                },
                            },
                    };
                    let mut out_view = None;
                    self.video_device
                        .CreateVideoProcessorOutputView(
                            dst_nv12,
                            &self.enumerator,
                            &out_desc,
                            Some(&mut out_view),
                        )
                        .map_err(|e| FrameVaultError::NvencError {
                            code: e.code().0,
                            message: format!("CreateVideoProcessorOutputView failed: {e}"),
                        })?;
                    self.out_views.push((dst_ptr, out_view.unwrap()));
                    self.out_views.len() - 1
                }
            };

            let in_view_clone = self.cached_in_view.clone();
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: std::mem::ManuallyDrop::new(in_view_clone),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            };

            let hr = self.video_context.VideoProcessorBlt(
                &self.processor,
                &self.out_views[out_idx].1,
                0,
                std::slice::from_ref(&stream),
            );

            let mut stream = stream;
            let _ = std::mem::ManuallyDrop::take(&mut stream.pInputSurface);
            let _ = std::mem::ManuallyDrop::take(&mut stream.pInputSurfaceRight);

            hr.map_err(|e| FrameVaultError::NvencError {
                code: e.code().0,
                message: format!("VideoProcessorBlt failed: {e}"),
            })
        }
    }
}
