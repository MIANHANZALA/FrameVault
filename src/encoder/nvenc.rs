use crate::encoder::d3d_convert::D3dVideoConverter;
use crate::encoder::detect::load_nvenc_api;
use crate::encoder::nvenc_sys::*;
use crate::error::{FrameVaultError, Result};
use crate::settings::{NvencPreset, VideoCodec};
use libloading::Library;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

const INPUT_RING_SIZE: usize = 3;

#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub codec: VideoCodec,
    pub preset: NvencPreset,
    pub input_width: u32,
    pub input_height: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub gop_seconds: u32,
}

#[derive(Debug, Clone)]
pub struct EncodedPacket {
    pub data: Vec<u8>,
    pub pts_100ns: u64,
    pub is_keyframe: bool,
}

struct InputSlot {
    texture: ID3D11Texture2D,
    registered: NvEncRegisteredPtr,
}

/// Hardware-accelerated NVIDIA NVENC encoder backed by `nvEncodeAPI64.dll`.
pub struct NvencEncoder {
    _lib: Library,
    fn_list: Box<NV_ENCODE_API_FUNCTION_LIST>,
    profile: NvencApiProfile,
    encoder: NvEncPtr,
    bitstream_buf: NvEncOutputPtr,
    slots: Vec<InputSlot>,
    slot_idx: usize,
    last_slot_idx: usize,
    converter: D3dVideoConverter,
    pub config: EncoderConfig,
    frame_idx: u32,
    sequence_params: Vec<u8>,
}

impl NvencEncoder {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        config: EncoderConfig,
    ) -> Result<Self> {
        let (_lib, fn_list, profile) = load_nvenc_api()?;
        let codec_guid = codec_to_guid(config.codec);
        let preset_guid = preset_to_guid(config.preset);

        let out_w = config.width & !1;
        let out_h = config.height & !1;
        let converter = D3dVideoConverter::new(
            device,
            context,
            config.input_width,
            config.input_height,
            out_w,
            out_h,
        )?;

        unsafe {
            let open_ex = fn_list.nvEncOpenEncodeSessionEx.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncOpenEncodeSessionEx missing".into())
            })?;
            let mut open_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
                version: profile.open_session_ver,
                deviceType: NV_ENC_DEVICE_TYPE_DIRECTX,
                device: device.as_raw(),
                apiVersion: profile.api_version,
                ..Default::default()
            };
            let mut encoder: NvEncPtr = std::ptr::null_mut();
            let status = open_ex(&mut open_params, &mut encoder);
            if status != NV_ENC_SUCCESS || encoder.is_null() {
                return Err(FrameVaultError::NvencError {
                    code: status,
                    message: format!("nvEncOpenEncodeSessionEx failed ({})", status_name(status)),
                });
            }

            // Use LOW_LATENCY tuning at >= 120 FPS to minimize encode turnaround without
            // overriding the user's selected preset or bitrate.
            let mut tuning = if config.fps >= 120 {
                NV_ENC_TUNING_INFO_LOW_LATENCY
            } else {
                NV_ENC_TUNING_INFO_HIGH_QUALITY
            };

            let mut preset_cfg = NV_ENC_PRESET_CONFIG::default();
            preset_cfg.version = profile.preset_config_ver;
            preset_cfg.presetCfg.version = profile.config_ver;

            let mut status = if let Some(get_preset_ex) = fn_list.nvEncGetEncodePresetConfigEx {
                get_preset_ex(encoder, codec_guid, preset_guid, tuning, &mut preset_cfg)
            } else if let Some(get_preset) = fn_list.nvEncGetEncodePresetConfig {
                tuning = NV_ENC_TUNING_INFO_HIGH_QUALITY;
                get_preset(encoder, codec_guid, preset_guid, &mut preset_cfg)
            } else {
                NV_ENC_ERR_UNSUPPORTED_PARAM
            };

            if status != NV_ENC_SUCCESS && tuning == NV_ENC_TUNING_INFO_LOW_LATENCY {
                tuning = NV_ENC_TUNING_INFO_HIGH_QUALITY;
                if let Some(get_preset_ex) = fn_list.nvEncGetEncodePresetConfigEx {
                    status =
                        get_preset_ex(encoder, codec_guid, preset_guid, tuning, &mut preset_cfg);
                }
            }

            if status != NV_ENC_SUCCESS {
                let _ = fn_list.nvEncDestroyEncoder.map(|f| f(encoder));
                return Err(FrameVaultError::UnsupportedCodec {
                    codec: config.codec.label().to_string(),
                });
            }

            let gop_frames = (config.fps.max(1) * config.gop_seconds.max(1)).max(15);
            let mut encode_cfg = preset_cfg.presetCfg;
            encode_cfg.version = profile.config_ver;
            encode_cfg.gopLength = gop_frames;
            encode_cfg.frameIntervalP = 1; // Low latency, no B-frames => DTS == PTS
                                           // Preset tuning may carry quality-target or QP-bound flags. Start with a clean
                                           // RC block so CBR cannot inherit constraints from the preset configuration.
            encode_cfg.rcParams = NV_ENC_RC_PARAMS::default();
            encode_cfg.rcParams.version = profile.rc_params_ver;
            encode_cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
            let bps = config.bitrate_mbps.saturating_mul(1_000_000);
            encode_cfg.rcParams.averageBitRate = bps;
            encode_cfg.rcParams.maxBitRate = bps;
            encode_cfg.rcParams.vbvBufferSize = bps;
            encode_cfg.rcParams.vbvInitialDelay = bps / 2;
            tracing::info!(
                rc_mode = "CBR",
                avg_bps = bps,
                max_bps = encode_cfg.rcParams.maxBitRate,
                vbv_bps = encode_cfg.rcParams.vbvBufferSize,
                tuning = ?tuning,
                preset = %config.preset.label(),
                "Initializing NVENC rate control"
            );

            // Initialize encoder
            let mut init_params = NV_ENC_INITIALIZE_PARAMS {
                version: profile.init_params_ver,
                encodeGUID: codec_guid,
                presetGUID: preset_guid,
                encodeWidth: out_w,
                encodeHeight: out_h,
                darWidth: out_w,
                darHeight: out_h,
                frameRateNum: config.fps.max(1),
                frameRateDen: 1,
                enableEncodeAsync: 0,
                enablePTD: 1,
                encodeConfig: &mut encode_cfg,
                maxEncodeWidth: out_w,
                maxEncodeHeight: out_h,
                tuningInfo: tuning,
                bufferFormat: 0, // Must be 0 for DX11 (DX12 only)
                ..Default::default()
            };

            let init_fn = fn_list.nvEncInitializeEncoder.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncInitializeEncoder missing".into())
            })?;
            let status = init_fn(encoder, &mut init_params);
            if status != NV_ENC_SUCCESS {
                let detail = fn_list
                    .nvEncGetLastErrorString
                    .map(|f| {
                        let p = f(encoder);
                        if p.is_null() {
                            String::new()
                        } else {
                            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
                        }
                    })
                    .unwrap_or_default();
                let _ = fn_list.nvEncDestroyEncoder.map(|f| f(encoder));
                return Err(FrameVaultError::NvencError {
                    code: status,
                    message: format!(
                        "nvEncInitializeEncoder failed ({}) {detail}",
                        status_name(status)
                    ),
                });
            }

            // Create output bitstream buffer
            let create_bs = fn_list.nvEncCreateBitstreamBuffer.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncCreateBitstreamBuffer missing".into())
            })?;
            let mut bs = NV_ENC_CREATE_BITSTREAM_BUFFER {
                version: profile.create_bs_ver,
                ..Default::default()
            };
            let status = create_bs(encoder, &mut bs);
            if status != NV_ENC_SUCCESS || bs.bitstreamBuffer.is_null() {
                let _ = fn_list.nvEncDestroyEncoder.map(|f| f(encoder));
                return Err(FrameVaultError::NvencError {
                    code: status,
                    message: format!(
                        "nvEncCreateBitstreamBuffer failed ({})",
                        status_name(status)
                    ),
                });
            }

            // Pre-allocate NV12 input texture ring and register with NVENC.
            let reg_fn = fn_list.nvEncRegisterResource.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncRegisterResource missing".into())
            })?;
            let mut slots = Vec::with_capacity(INPUT_RING_SIZE);
            for _ in 0..INPUT_RING_SIZE {
                let tex_desc = D3D11_TEXTURE2D_DESC {
                    Width: out_w,
                    Height: out_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut tex = None;
                device.CreateTexture2D(&tex_desc, None, Some(&mut tex))?;
                let tex = tex.ok_or_else(|| {
                    FrameVaultError::NvencUnavailable("Failed to allocate NV12 surface".into())
                })?;

                let mut reg = NV_ENC_REGISTER_RESOURCE {
                    version: profile.register_resource_ver,
                    resourceType: NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
                    width: out_w,
                    height: out_h,
                    pitch: 0,
                    subResourceIndex: 0,
                    resourceToRegister: tex.as_raw(),
                    bufferFormat: NV_ENC_BUFFER_FORMAT_NV12,
                    bufferUsage: NV_ENC_BUFFER_USAGE_INPUT_IMAGE,
                    ..Default::default()
                };
                let status = reg_fn(encoder, &mut reg);
                if status != NV_ENC_SUCCESS {
                    let _ = fn_list
                        .nvEncDestroyBitstreamBuffer
                        .map(|f| f(encoder, bs.bitstreamBuffer));
                    let _ = fn_list.nvEncDestroyEncoder.map(|f| f(encoder));
                    return Err(FrameVaultError::NvencError {
                        code: status,
                        message: format!("nvEncRegisterResource failed ({})", status_name(status)),
                    });
                }
                slots.push(InputSlot {
                    texture: tex,
                    registered: reg.registeredResource,
                });
            }

            // Query sequence header (SPS/PPS/VPS or AV1 sequence header).
            let mut sequence_params = Vec::new();
            if let Some(get_seq) = fn_list.nvEncGetSequenceParams {
                let mut buf = vec![0u8; 1024];
                let mut out_size = 0u32;
                let mut payload = NV_ENC_SEQUENCE_PARAM_PAYLOAD {
                    version: profile.seq_param_payload_ver,
                    inBufferSize: buf.len() as u32,
                    spsppsBuffer: buf.as_mut_ptr() as *mut _,
                    outSPSPPSPayloadSize: &mut out_size,
                    ..Default::default()
                };
                if get_seq(encoder, &mut payload) == NV_ENC_SUCCESS && out_size > 0 {
                    buf.truncate(out_size as usize);
                    sequence_params = buf;
                }
            }

            Ok(Self {
                _lib,
                fn_list,
                profile,
                encoder,
                bitstream_buf: bs.bitstreamBuffer,
                slots,
                slot_idx: 0,
                last_slot_idx: 0,
                converter,
                config: EncoderConfig {
                    width: out_w,
                    height: out_h,
                    ..config
                },
                frame_idx: 0,
                sequence_params,
            })
        }
    }

    pub fn sequence_params(&self) -> &[u8] {
        &self.sequence_params
    }

    /// Converts a BGRA frame on the NVIDIA GPU to NV12 and encodes it via NVENC.
    /// When `src_bgra` is `None`, re-encodes the last converted NV12 surface directly
    /// (zero cross-adapter copy and zero color-conversion overhead on static frames).
    pub fn encode_frame_opt(
        &mut self,
        src_bgra: Option<&ID3D11Texture2D>,
        pts_100ns: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>> {
        let slot_i = if let Some(tex) = src_bgra {
            let i = self.slot_idx;
            self.slot_idx = (self.slot_idx + 1) % self.slots.len();
            self.converter.convert(tex, &self.slots[i].texture)?;
            self.last_slot_idx = i;
            i
        } else {
            self.last_slot_idx
        };
        let slot = &self.slots[slot_i];

        unsafe {
            let map_fn = self.fn_list.nvEncMapInputResource.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncMapInputResource missing".into())
            })?;
            let unmap_fn = self.fn_list.nvEncUnmapInputResource.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncUnmapInputResource missing".into())
            })?;
            let encode_fn = self.fn_list.nvEncEncodePicture.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncEncodePicture missing".into())
            })?;
            let lock_fn = self.fn_list.nvEncLockBitstream.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncLockBitstream missing".into())
            })?;
            let unlock_fn = self.fn_list.nvEncUnlockBitstream.ok_or_else(|| {
                FrameVaultError::NvencUnavailable("nvEncUnlockBitstream missing".into())
            })?;

            let mut map = NV_ENC_MAP_INPUT_RESOURCE {
                version: self.profile.map_input_ver,
                registeredResource: slot.registered,
                ..Default::default()
            };
            let status = map_fn(self.encoder, &mut map);
            if status != NV_ENC_SUCCESS {
                return Err(FrameVaultError::NvencError {
                    code: status,
                    message: format!("nvEncMapInputResource failed ({})", status_name(status)),
                });
            }

            let flags = if force_idr || self.frame_idx == 0 {
                NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS
            } else {
                0
            };

            let mut pic = NV_ENC_PIC_PARAMS {
                version: self.profile.pic_params_ver,
                inputWidth: self.config.width,
                inputHeight: self.config.height,
                inputPitch: 0,
                encodePicFlags: flags,
                frameIdx: self.frame_idx,
                inputTimeStamp: pts_100ns,
                inputBuffer: map.mappedResource,
                outputBitstream: self.bitstream_buf,
                bufferFmt: map.mappedBufferFmt,
                pictureStruct: NV_ENC_PIC_STRUCT_FRAME,
                ..Default::default()
            };
            self.frame_idx = self.frame_idx.wrapping_add(1);

            let enc_status = encode_fn(self.encoder, &mut pic);
            let _ = unmap_fn(self.encoder, map.mappedResource);

            if enc_status == NV_ENC_ERR_NEED_MORE_INPUT {
                return Ok(None);
            }
            if enc_status != NV_ENC_SUCCESS {
                return Err(FrameVaultError::NvencError {
                    code: enc_status,
                    message: format!("nvEncEncodePicture failed ({})", status_name(enc_status)),
                });
            }

            let mut lock = NV_ENC_LOCK_BITSTREAM {
                version: self.profile.lock_bitstream_ver,
                outputBitstream: self.bitstream_buf,
                ..Default::default()
            };
            let lock_status = lock_fn(self.encoder, &mut lock);
            if lock_status != NV_ENC_SUCCESS {
                return Err(FrameVaultError::NvencError {
                    code: lock_status,
                    message: format!("nvEncLockBitstream failed ({})", status_name(lock_status)),
                });
            }

            let data = if !lock.bitstreamBufferPtr.is_null() && lock.bitstreamSizeInBytes > 0 {
                let slice = std::slice::from_raw_parts(
                    lock.bitstreamBufferPtr as *const u8,
                    lock.bitstreamSizeInBytes as usize,
                );
                slice.to_vec()
            } else {
                Vec::new()
            };
            let is_keyframe =
                lock.pictureType == NV_ENC_PIC_TYPE_IDR || force_idr || self.frame_idx == 1;
            let out_pts = lock.outputTimeStamp;
            let _ = unlock_fn(self.encoder, self.bitstream_buf);

            if data.is_empty() {
                return Ok(None);
            }
            if self.sequence_params.is_empty() && is_keyframe {
                self.sequence_params = data.clone();
            }

            Ok(Some(EncodedPacket {
                data,
                pts_100ns: out_pts,
                is_keyframe,
            }))
        }
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        unsafe {
            if let Some(unreg) = self.fn_list.nvEncUnregisterResource {
                for slot in self.slots.drain(..) {
                    if !slot.registered.is_null() {
                        let _ = unreg(self.encoder, slot.registered);
                    }
                }
            }
            if !self.bitstream_buf.is_null() {
                if let Some(destroy_bs) = self.fn_list.nvEncDestroyBitstreamBuffer {
                    let _ = destroy_bs(self.encoder, self.bitstream_buf);
                }
                self.bitstream_buf = std::ptr::null_mut();
            }
            if !self.encoder.is_null() {
                if let Some(destroy) = self.fn_list.nvEncDestroyEncoder {
                    let _ = destroy(self.encoder);
                }
                self.encoder = std::ptr::null_mut();
            }
        }
    }
}

fn codec_to_guid(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => NV_ENC_CODEC_H264_GUID,
        VideoCodec::Hevc => NV_ENC_CODEC_HEVC_GUID,
        VideoCodec::Av1 => NV_ENC_CODEC_AV1_GUID,
    }
}

fn preset_to_guid(preset: NvencPreset) -> GUID {
    match preset {
        NvencPreset::P1 => NV_ENC_PRESET_P1_GUID,
        NvencPreset::P2 => NV_ENC_PRESET_P2_GUID,
        NvencPreset::P3 => NV_ENC_PRESET_P3_GUID,
        NvencPreset::P4 => NV_ENC_PRESET_P4_GUID,
        NvencPreset::P5 => NV_ENC_PRESET_P5_GUID,
        NvencPreset::P6 => NV_ENC_PRESET_P6_GUID,
        NvencPreset::P7 => NV_ENC_PRESET_P7_GUID,
    }
}
