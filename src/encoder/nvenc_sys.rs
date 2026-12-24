//! Raw C ABI bindings for NVIDIA Video Codec SDK 12.x (`nvEncodeAPI64.dll`).
//! Dynamically loaded at runtime via `libloading` — zero static SDK dependency.
#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code
)]

use std::ffi::c_void;

pub const NVENCAPI_MAJOR_VERSION: u32 = 13;
pub const NVENCAPI_MINOR_VERSION: u32 = 1;
pub const NVENCAPI_VERSION: u32 = NVENCAPI_MAJOR_VERSION | (NVENCAPI_MINOR_VERSION << 24);

#[inline]
pub const fn nvencapi_struct_version_for(api_version: u32, ver: u32) -> u32 {
    api_version | (ver << 16) | (0x7 << 28)
}

#[inline]
pub const fn nvencapi_struct_version(ver: u32) -> u32 {
    nvencapi_struct_version_for(NVENCAPI_VERSION, ver)
}

/// Runtime-negotiated NVENC API version and matching struct versions.
/// Allows FrameVault to run across both older NVIDIA drivers (522–566+, SDK 12.x)
/// and newer drivers (570+/6xx, SDK 13.x) without recompiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvencApiProfile {
    pub major: u32,
    pub minor: u32,
    pub api_version: u32,
    pub fn_list_ver: u32,
    pub open_session_ver: u32,
    pub create_bs_ver: u32,
    pub rc_params_ver: u32,
    pub config_ver: u32,
    pub init_params_ver: u32,
    pub preset_config_ver: u32,
    pub pic_params_ver: u32,
    pub lock_bitstream_ver: u32,
    pub map_input_ver: u32,
    pub register_resource_ver: u32,
    pub seq_param_payload_ver: u32,
}

impl NvencApiProfile {
    pub fn for_max_driver_version(max_ver: u32) -> Option<Self> {
        let major = max_ver >> 4;
        let minor = max_ver & 0x0F;
        if major > 13 || (major == 13 && minor >= 1) {
            Some(Self::v13_1())
        } else if major == 13 {
            Some(Self::v13_0())
        } else if major == 12 && minor >= 2 {
            Some(Self::v12_2())
        } else if major == 12 && minor == 1 {
            Some(Self::v12_1())
        } else if major == 12 {
            Some(Self::v12_0())
        } else {
            None
        }
    }

    pub const fn v13_1() -> Self {
        let api = 13 | (1 << 24);
        Self {
            major: 13,
            minor: 1,
            api_version: api,
            fn_list_ver: nvencapi_struct_version_for(api, 2),
            open_session_ver: nvencapi_struct_version_for(api, 1),
            create_bs_ver: nvencapi_struct_version_for(api, 1),
            rc_params_ver: nvencapi_struct_version_for(api, 1),
            config_ver: nvencapi_struct_version_for(api, 9) | (1u32 << 31),
            init_params_ver: nvencapi_struct_version_for(api, 7) | (1u32 << 31),
            preset_config_ver: nvencapi_struct_version_for(api, 5) | (1u32 << 31),
            pic_params_ver: nvencapi_struct_version_for(api, 7) | (1u32 << 31),
            lock_bitstream_ver: nvencapi_struct_version_for(api, 2) | (1u32 << 31),
            map_input_ver: nvencapi_struct_version_for(api, 4),
            register_resource_ver: nvencapi_struct_version_for(api, 5),
            seq_param_payload_ver: nvencapi_struct_version_for(api, 1),
        }
    }

    pub const fn v13_0() -> Self {
        let api = 13;
        Self {
            major: 13,
            minor: 0,
            api_version: api,
            fn_list_ver: nvencapi_struct_version_for(api, 2),
            open_session_ver: nvencapi_struct_version_for(api, 1),
            create_bs_ver: nvencapi_struct_version_for(api, 1),
            rc_params_ver: nvencapi_struct_version_for(api, 1),
            config_ver: nvencapi_struct_version_for(api, 9) | (1u32 << 31),
            init_params_ver: nvencapi_struct_version_for(api, 7) | (1u32 << 31),
            preset_config_ver: nvencapi_struct_version_for(api, 5) | (1u32 << 31),
            pic_params_ver: nvencapi_struct_version_for(api, 7) | (1u32 << 31),
            lock_bitstream_ver: nvencapi_struct_version_for(api, 2) | (1u32 << 31),
            map_input_ver: nvencapi_struct_version_for(api, 4),
            register_resource_ver: nvencapi_struct_version_for(api, 5),
            seq_param_payload_ver: nvencapi_struct_version_for(api, 1),
        }
    }

    pub const fn v12_2() -> Self {
        let api = 12 | (2 << 24);
        Self {
            major: 12,
            minor: 2,
            api_version: api,
            fn_list_ver: nvencapi_struct_version_for(api, 2),
            open_session_ver: nvencapi_struct_version_for(api, 1),
            create_bs_ver: nvencapi_struct_version_for(api, 1),
            rc_params_ver: nvencapi_struct_version_for(api, 1),
            config_ver: nvencapi_struct_version_for(api, 8) | (1u32 << 31),
            init_params_ver: nvencapi_struct_version_for(api, 6) | (1u32 << 31),
            preset_config_ver: nvencapi_struct_version_for(api, 4) | (1u32 << 31),
            pic_params_ver: nvencapi_struct_version_for(api, 6) | (1u32 << 31),
            lock_bitstream_ver: nvencapi_struct_version_for(api, 2) | (1u32 << 31),
            map_input_ver: nvencapi_struct_version_for(api, 4),
            register_resource_ver: nvencapi_struct_version_for(api, 4),
            seq_param_payload_ver: nvencapi_struct_version_for(api, 1),
        }
    }

    pub const fn v12_1() -> Self {
        let api = 12 | (1 << 24);
        Self {
            major: 12,
            minor: 1,
            api_version: api,
            fn_list_ver: nvencapi_struct_version_for(api, 2),
            open_session_ver: nvencapi_struct_version_for(api, 1),
            create_bs_ver: nvencapi_struct_version_for(api, 1),
            rc_params_ver: nvencapi_struct_version_for(api, 1),
            config_ver: nvencapi_struct_version_for(api, 8) | (1u32 << 31),
            init_params_ver: nvencapi_struct_version_for(api, 5) | (1u32 << 31),
            preset_config_ver: nvencapi_struct_version_for(api, 4) | (1u32 << 31),
            pic_params_ver: nvencapi_struct_version_for(api, 6) | (1u32 << 31),
            lock_bitstream_ver: nvencapi_struct_version_for(api, 2) | (1u32 << 31),
            map_input_ver: nvencapi_struct_version_for(api, 4),
            register_resource_ver: nvencapi_struct_version_for(api, 4),
            seq_param_payload_ver: nvencapi_struct_version_for(api, 1),
        }
    }

    pub const fn v12_0() -> Self {
        let api = 12;
        Self {
            major: 12,
            minor: 0,
            api_version: api,
            fn_list_ver: nvencapi_struct_version_for(api, 2),
            open_session_ver: nvencapi_struct_version_for(api, 1),
            create_bs_ver: nvencapi_struct_version_for(api, 1),
            rc_params_ver: nvencapi_struct_version_for(api, 1),
            config_ver: nvencapi_struct_version_for(api, 8) | (1u32 << 31),
            init_params_ver: nvencapi_struct_version_for(api, 5) | (1u32 << 31),
            preset_config_ver: nvencapi_struct_version_for(api, 4) | (1u32 << 31),
            pic_params_ver: nvencapi_struct_version_for(api, 4) | (1u32 << 31),
            lock_bitstream_ver: nvencapi_struct_version_for(api, 2) | (1u32 << 31),
            map_input_ver: nvencapi_struct_version_for(api, 4),
            register_resource_ver: nvencapi_struct_version_for(api, 4),
            seq_param_payload_ver: nvencapi_struct_version_for(api, 1),
        }
    }
}

// Official NVENC 13.1 struct version constants (retained for compatibility)
pub const NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER: u32 = nvencapi_struct_version(1);
pub const NV_ENCODE_API_FUNCTION_LIST_VER: u32 = nvencapi_struct_version(2);
pub const NV_ENC_CREATE_BITSTREAM_BUFFER_VER: u32 = nvencapi_struct_version(1);
pub const NV_ENC_RC_PARAMS_VER: u32 = nvencapi_struct_version(1);
pub const NV_ENC_CONFIG_VER: u32 = nvencapi_struct_version(9) | (1u32 << 31);
pub const NV_ENC_INITIALIZE_PARAMS_VER: u32 = nvencapi_struct_version(7) | (1u32 << 31);
pub const NV_ENC_PRESET_CONFIG_VER: u32 = nvencapi_struct_version(5) | (1u32 << 31);
pub const NV_ENC_PIC_PARAMS_VER: u32 = nvencapi_struct_version(7) | (1u32 << 31);
pub const NV_ENC_LOCK_BITSTREAM_VER: u32 = nvencapi_struct_version(2) | (1u32 << 31);
pub const NV_ENC_MAP_INPUT_RESOURCE_VER: u32 = nvencapi_struct_version(4);
pub const NV_ENC_REGISTER_RESOURCE_VER: u32 = nvencapi_struct_version(5);
pub const NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER: u32 = nvencapi_struct_version(1);

pub const NV_ENC_SUCCESS: i32 = 0;
pub const NV_ENC_ERR_NEED_MORE_INPUT: i32 = 17;
pub const NV_ENC_ERR_NO_ENCODE_DEVICE: i32 = 1;
pub const NV_ENC_ERR_UNSUPPORTED_DEVICE: i32 = 2;
pub const NV_ENC_ERR_INVALID_ENCODERDEVICE: i32 = 3;
pub const NV_ENC_ERR_INVALID_DEVICE: i32 = 4;
pub const NV_ENC_ERR_DEVICE_NOT_EXIST: i32 = 5;
pub const NV_ENC_ERR_INVALID_PTR: i32 = 6;
pub const NV_ENC_ERR_INVALID_PARAM: i32 = 8;
pub const NV_ENC_ERR_OUT_OF_MEMORY: i32 = 10;
pub const NV_ENC_ERR_ENCODER_NOT_INITIALIZED: i32 = 11;
pub const NV_ENC_ERR_UNSUPPORTED_PARAM: i32 = 12;
pub const NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY: i32 = 21;
pub const NV_ENC_ERR_INVALID_VERSION: i32 = 15;
pub const NV_ENC_ERR_NEED_MORE_OUTPUT: i32 = 22;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GUID {
    pub Data1: u32,
    pub Data2: u16,
    pub Data3: u16,
    pub Data4: [u8; 8],
}

// Codec GUIDs
pub const NV_ENC_CODEC_H264_GUID: GUID = GUID {
    Data1: 0x6bc82762,
    Data2: 0x4e63,
    Data3: 0x4ca4,
    Data4: [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
};
pub const NV_ENC_CODEC_HEVC_GUID: GUID = GUID {
    Data1: 0x790cdc88,
    Data2: 0x4522,
    Data3: 0x4d7b,
    Data4: [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
};
pub const NV_ENC_CODEC_AV1_GUID: GUID = GUID {
    Data1: 0x0a352289,
    Data2: 0x0aa7,
    Data3: 0x4759,
    Data4: [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
};

// Preset GUIDs (P1..P7)
pub const NV_ENC_PRESET_P1_GUID: GUID = GUID {
    Data1: 0xfc0a8d3e,
    Data2: 0x45f8,
    Data3: 0x4cf8,
    Data4: [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
};
pub const NV_ENC_PRESET_P2_GUID: GUID = GUID {
    Data1: 0xf581cfb8,
    Data2: 0x88d6,
    Data3: 0x4381,
    Data4: [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab],
};
pub const NV_ENC_PRESET_P3_GUID: GUID = GUID {
    Data1: 0x36850110,
    Data2: 0x3a07,
    Data3: 0x441f,
    Data4: [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6],
};
pub const NV_ENC_PRESET_P4_GUID: GUID = GUID {
    Data1: 0x90a7b826,
    Data2: 0xdf06,
    Data3: 0x4862,
    Data4: [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81],
};
pub const NV_ENC_PRESET_P5_GUID: GUID = GUID {
    Data1: 0x21c6e6b4,
    Data2: 0x297a,
    Data3: 0x4cba,
    Data4: [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3],
};
pub const NV_ENC_PRESET_P6_GUID: GUID = GUID {
    Data1: 0x8e75c279,
    Data2: 0x6299,
    Data3: 0x4ab6,
    Data4: [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5],
};
pub const NV_ENC_PRESET_P7_GUID: GUID = GUID {
    Data1: 0x84848c12,
    Data2: 0x6f71,
    Data3: 0x4c13,
    Data4: [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74],
};

// Constants
pub const NV_ENC_DEVICE_TYPE_DIRECTX: u32 = 0;
pub const NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX: u32 = 0;
pub const NV_ENC_BUFFER_FORMAT_NV12: u32 = 0x0000_0001;
pub const NV_ENC_BUFFER_USAGE_INPUT_IMAGE: u32 = 0;
pub const NV_ENC_PIC_STRUCT_FRAME: u32 = 0x01;
pub const NV_ENC_PIC_FLAG_FORCEIDR: u32 = 0x0000_0002;
pub const NV_ENC_PIC_FLAG_OUTPUT_SPSPPS: u32 = 0x0000_0004;
pub const NV_ENC_PIC_FLAG_EOS: u32 = 0x0000_0008;
pub const NV_ENC_PIC_TYPE_IDR: u32 = 0x03;
pub const NV_ENC_TUNING_INFO_HIGH_QUALITY: u32 = 1;
pub const NV_ENC_TUNING_INFO_LOW_LATENCY: u32 = 2;
pub const NV_ENC_PARAMS_RC_CBR: u32 = 2;
pub const NV_ENC_PARAMS_RC_VBR: u32 = 1;
pub const NV_ENC_INFINITE_GOPLENGTH: u32 = 0xFFFF_FFFF;

pub type NVENCSTATUS = i32;
pub type NvEncPtr = *mut c_void;
pub type NvEncRegisteredPtr = *mut c_void;
pub type NvEncInputPtr = *mut c_void;
pub type NvEncOutputPtr = *mut c_void;

#[repr(C)]
pub struct NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
    pub version: u32,
    pub deviceType: u32,
    pub device: *mut c_void,
    pub reserved: *mut c_void,
    pub apiVersion: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_QP {
    pub qpInterP: u32,
    pub qpInterB: u32,
    pub qpIntra: u32,
}

impl Default for NV_ENC_QP {
    fn default() -> Self {
        Self {
            qpInterP: 0,
            qpInterB: 0,
            qpIntra: 0,
        }
    }
}

#[repr(C)]
pub struct NV_ENC_RC_PARAMS {
    pub version: u32,
    pub rateControlMode: u32,
    pub constQP: NV_ENC_QP,
    pub averageBitRate: u32,
    pub maxBitRate: u32,
    pub vbvBufferSize: u32,
    pub vbvInitialDelay: u32,
    pub bitflags: u32,
    pub qpMapMode: u32,
    pub minQP: NV_ENC_QP,
    pub maxQP: NV_ENC_QP,
    pub initialRCQP: NV_ENC_QP,
    pub temporallayerIdxMask: u32,
    pub temporalLayerQP: [u8; 8],
    pub targetQuality: u8,
    pub targetQualityLSB: u8,
    pub lookaheadDepth: u16,
    pub lowDelayKeyFrameScale: u8,
    pub yDcQPIndexOffset: i8,
    pub uDcQPIndexOffset: i8,
    pub vDcQPIndexOffset: i8,
    pub qpMapMode2: u32,
    pub multiPass: u32,
    pub alphaLayerBitrateRatio: u32,
    pub cbQPIndexOffset: i8,
    pub crQPIndexOffset: i8,
    pub reserved2: u16,
    pub reserved: [u32; 4],
}

impl Default for NV_ENC_RC_PARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[cfg(test)]
mod rc_layout_tests {
    use super::NV_ENC_RC_PARAMS;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn rc_params_matches_nvenc_13_1_c_layout() {
        assert_eq!(align_of::<NV_ENC_RC_PARAMS>(), 4);
        assert_eq!(size_of::<NV_ENC_RC_PARAMS>(), 132);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, constQP), 8);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, averageBitRate), 20);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, bitflags), 36);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, targetQuality), 92);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, qpMapMode2), 100);
        assert_eq!(offset_of!(NV_ENC_RC_PARAMS, reserved), 116);
    }
}

#[repr(C)]
pub struct NV_ENC_CONFIG_H264 {
    pub bitflags: u32,
    pub level: u32,
    pub idrPeriod: u32,
    pub separateColourPlaneFlag: u32,
    pub disableDeblockingFilterIDC: u32,
    pub numTemporalLayers: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub adaptiveTransformMode: u32,
    pub fmoMode: u32,
    pub bdirectMode: u32,
    pub entropyCodingMode: u32,
    pub stereoMode: u32,
    pub intraRefreshPeriod: u32,
    pub intraRefreshCnt: u32,
    pub maxNumRefFrames: u32,
    pub sliceMode: u32,
    pub sliceModeData: u32,
    pub h264VUIParameters: [u32; 17],
    pub ltrNumFrames: u32,
    pub ltrTrustMode: u32,
    pub chromaFormatIDC: u32,
    pub maxTemporalLayers: u32,
    pub useBFramesAsRef: u32,
    pub numRefL0: u32,
    pub numRefL1: u32,
    pub reserved1: [u32; 267],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct NV_ENC_CONFIG_HEVC {
    pub level: u32,
    pub tier: u32,
    pub minCUSize: u32,
    pub maxCUSize: u32,
    pub bitflags: u32,
    pub idrPeriod: u32,
    pub intraRefreshPeriod: u32,
    pub intraRefreshCnt: u32,
    pub maxNumRefFramesInDPB: u32,
    pub ltrNumFrames: u32,
    pub vpsId: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub sliceMode: u32,
    pub sliceModeData: u32,
    pub maxTemporalLayersMinus1: u32,
    pub hevcVUIParameters: [u32; 17],
    pub pixelBitDepthMinus8: u32,
    pub useBFramesAsRef: u32,
    pub numRefL0: u32,
    pub numRefL1: u32,
    pub outputBitDepth: u32,
    pub inputBitDepth: u32,
    pub tfLevel: u32,
    pub reserved1: [u32; 214],
    pub reserved2: [*mut c_void; 64],
}

#[repr(C)]
pub struct NV_ENC_CODEC_CONFIG_RAW {
    pub bytes: [u8; 3200],
}

impl Default for NV_ENC_CODEC_CONFIG_RAW {
    fn default() -> Self {
        Self { bytes: [0u8; 3200] }
    }
}

#[repr(C)]
pub struct NV_ENC_CONFIG {
    pub version: u32,
    pub profileGUID: GUID,
    pub gopLength: u32,
    pub frameIntervalP: i32,
    pub monoChromeEncoding: u32,
    pub frameFieldMode: u32,
    pub mvPrecision: u32,
    pub rcParams: NV_ENC_RC_PARAMS,
    pub encodeCodecConfig: NV_ENC_CODEC_CONFIG_RAW,
    pub reserved: [u32; 278],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_CONFIG {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_INITIALIZE_PARAMS {
    pub version: u32,
    pub encodeGUID: GUID,
    pub presetGUID: GUID,
    pub encodeWidth: u32,
    pub encodeHeight: u32,
    pub darWidth: u32,
    pub darHeight: u32,
    pub frameRateNum: u32,
    pub frameRateDen: u32,
    pub enableEncodeAsync: u32,
    pub enablePTD: u32,
    pub bitflags: u32,
    pub privDataSize: u32,
    pub reserved0: u32,
    pub privData: *mut c_void,
    pub encodeConfig: *mut NV_ENC_CONFIG,
    pub maxEncodeWidth: u32,
    pub maxEncodeHeight: u32,
    pub maxMEHintCountsPerBlock: [u32; 8],
    pub tuningInfo: u32,
    pub bufferFormat: u32,
    pub numStateBuffers: u32,
    pub outputStatsLevel: u32,
    pub reserved: [u32; 284],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_INITIALIZE_PARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_PRESET_CONFIG {
    pub version: u32,
    pub presetCfg: NV_ENC_CONFIG,
    pub reserved1: [u32; 255],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_PRESET_CONFIG {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_CREATE_BITSTREAM_BUFFER {
    pub version: u32,
    pub size: u32,
    pub memoryHeap: u32,
    pub reserved: u32,
    pub bitstreamBuffer: NvEncOutputPtr,
    pub bitstreamBufferPtr: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_CREATE_BITSTREAM_BUFFER {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_REGISTER_RESOURCE {
    pub version: u32,
    pub resourceType: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub subResourceIndex: u32,
    pub resourceToRegister: *mut c_void,
    pub registeredResource: NvEncRegisteredPtr,
    pub bufferFormat: u32,
    pub bufferUsage: u32,
    pub pInputFencePoint: *mut c_void,
    pub pOutputFencePoint: *mut c_void,
    pub chromaOffset: [u32; 2],
    pub reserved1: [u32; 246],
    pub reserved2: [*mut c_void; 62],
}

impl Default for NV_ENC_REGISTER_RESOURCE {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_MAP_INPUT_RESOURCE {
    pub version: u32,
    pub subResourceIndex: u32,
    pub inputResource: *mut c_void,
    pub registeredResource: NvEncRegisteredPtr,
    pub mappedResource: NvEncInputPtr,
    pub mappedBufferFmt: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [*mut c_void; 63],
}

impl Default for NV_ENC_MAP_INPUT_RESOURCE {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_PIC_PARAMS {
    pub version: u32,
    pub inputWidth: u32,
    pub inputHeight: u32,
    pub inputPitch: u32,
    pub encodePicFlags: u32,
    pub frameIdx: u32,
    pub inputTimeStamp: u64,
    pub inputDuration: u64,
    pub inputBuffer: NvEncInputPtr,
    pub outputBitstream: NvEncOutputPtr,
    pub completionEvent: *mut c_void,
    pub bufferFmt: u32,
    pub pictureStruct: u32,
    pub pictureType: u32,
    pub codecPicParams: [u8; 1024],
    pub meHintCountsPerBlock: [u32; 8],
    pub meExternalHints: *mut c_void,
    pub reserved1: [u32; 6],
    pub reserved2: [*mut c_void; 2],
    pub qpDeltaMap: *mut i8,
    pub qpDeltaMapSize: u32,
    pub reservedBitFields: u32,
    pub meHintRefPicDist: [u16; 2],
    pub reserved3: [u32; 284],
    pub reserved4: [*mut c_void; 59],
}

impl Default for NV_ENC_PIC_PARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_LOCK_BITSTREAM {
    pub version: u32,
    pub bitflags: u32,
    pub outputBitstream: NvEncOutputPtr,
    pub sliceOffsets: *mut u32,
    pub frameIdx: u32,
    pub hwEncodeStatus: u32,
    pub numSlices: u32,
    pub bitstreamSizeInBytes: u32,
    pub outputTimeStamp: u64,
    pub outputDuration: u64,
    pub bitstreamBufferPtr: *mut c_void,
    pub pictureType: u32,
    pub pictureStruct: u32,
    pub frameAvgQP: u32,
    pub frameSatd: u32,
    pub ltrFrameIdx: u32,
    pub ltrFrameStats: u32,
    pub reserved: [u32; 218],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_LOCK_BITSTREAM {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct NV_ENC_SEQUENCE_PARAM_PAYLOAD {
    pub version: u32,
    pub inBufferSize: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub spsppsBuffer: *mut c_void,
    pub outSPSPPSPayloadSize: *mut u32,
    pub reserved: [u32; 250],
    pub reserved2: [*mut c_void; 64],
}

impl Default for NV_ENC_SEQUENCE_PARAM_PAYLOAD {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

pub type PNVENCOPENENCODESESSION =
    Option<unsafe extern "system" fn(*mut c_void, u32, *mut NvEncPtr) -> NVENCSTATUS>;
pub type PNVENCGETENCODEGUIDCOUNT =
    Option<unsafe extern "system" fn(NvEncPtr, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEGUIDS =
    Option<unsafe extern "system" fn(NvEncPtr, *mut GUID, u32, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPROFILEGUIDCOUNT =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPROFILEGUIDS =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut GUID, u32, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETINPUTFORMATCOUNT =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETINPUTFORMATS =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut u32, u32, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODECAPS =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut c_void, *mut i32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPRESETCOUNT =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPRESETGUIDS =
    Option<unsafe extern "system" fn(NvEncPtr, GUID, *mut GUID, u32, *mut u32) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPRESETCONFIG = Option<
    unsafe extern "system" fn(NvEncPtr, GUID, GUID, *mut NV_ENC_PRESET_CONFIG) -> NVENCSTATUS,
>;
pub type PNVENCINITIALIZEENCODER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_INITIALIZE_PARAMS) -> NVENCSTATUS>;
pub type PNVENCCREATEINPUTBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCDESTROYINPUTBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncInputPtr) -> NVENCSTATUS>;
pub type PNVENCCREATEBITSTREAMBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> NVENCSTATUS>;
pub type PNVENCDESTROYBITSTREAMBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncOutputPtr) -> NVENCSTATUS>;
pub type PNVENCENCODEPICTURE =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_PIC_PARAMS) -> NVENCSTATUS>;
pub type PNVENCLOCKBITSTREAM =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_LOCK_BITSTREAM) -> NVENCSTATUS>;
pub type PNVENCUNLOCKBITSTREAM =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncOutputPtr) -> NVENCSTATUS>;
pub type PNVENCLOCKINPUTBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCUNLOCKINPUTBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncInputPtr) -> NVENCSTATUS>;
pub type PNVENCGETENCODESTATS =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCGETSEQUENCEPARAMS =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD) -> NVENCSTATUS>;
pub type PNVENCREGISTERASYNCEVENT =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCUNREGISTERASYNCEVENT =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCCREATEMVBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCDESTROYMVBUFFER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCRUNMOTIONESTIMATIONONLY =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCGETLASTERROR =
    Option<unsafe extern "system" fn(NvEncPtr) -> *const std::ffi::c_char>;
pub type PNVENCSETIOCUDASTREAMS =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCGETENCODEPRESETCONFIGEX = Option<
    unsafe extern "system" fn(NvEncPtr, GUID, GUID, u32, *mut NV_ENC_PRESET_CONFIG) -> NVENCSTATUS,
>;
pub type PNVENCGETSEQUENCEPARAMEX = Option<
    unsafe extern "system" fn(
        NvEncPtr,
        *mut c_void,
        *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD,
    ) -> NVENCSTATUS,
>;
pub type PNVENCREGISTERRESOURCE =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_REGISTER_RESOURCE) -> NVENCSTATUS>;
pub type PNVENCUNREGISTERRESOURCE =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncRegisteredPtr) -> NVENCSTATUS>;
pub type PNVENCRECONFIGUREENCODER =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;
pub type PNVENCOPENENCODESESSIONEX = Option<
    unsafe extern "system" fn(
        *mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
        *mut NvEncPtr,
    ) -> NVENCSTATUS,
>;
pub type PNVENCMAPINPUTRESOURCE =
    Option<unsafe extern "system" fn(NvEncPtr, *mut NV_ENC_MAP_INPUT_RESOURCE) -> NVENCSTATUS>;
pub type PNVENCUNMAPINPUTRESOURCE =
    Option<unsafe extern "system" fn(NvEncPtr, NvEncInputPtr) -> NVENCSTATUS>;
pub type PNVENCDESTROYENCODER = Option<unsafe extern "system" fn(NvEncPtr) -> NVENCSTATUS>;
pub type PNVENCINVALIDATEREFFRAMES =
    Option<unsafe extern "system" fn(NvEncPtr, u64) -> NVENCSTATUS>;
pub type PNVENCLOOKAHEADPICTURE =
    Option<unsafe extern "system" fn(NvEncPtr, *mut c_void) -> NVENCSTATUS>;

#[repr(C)]
pub struct NV_ENCODE_API_FUNCTION_LIST {
    pub version: u32,
    pub reserved: u32,
    pub nvEncOpenEncodeSession: PNVENCOPENENCODESESSION,
    pub nvEncGetEncodeGUIDCount: PNVENCGETENCODEGUIDCOUNT,
    pub nvEncGetEncodeProfileGUIDCount: PNVENCGETENCODEPROFILEGUIDCOUNT,
    pub nvEncGetEncodeProfileGUIDs: PNVENCGETENCODEPROFILEGUIDS,
    pub nvEncGetEncodeGUIDs: PNVENCGETENCODEGUIDS,
    pub nvEncGetInputFormatCount: PNVENCGETINPUTFORMATCOUNT,
    pub nvEncGetInputFormats: PNVENCGETINPUTFORMATS,
    pub nvEncGetEncodeCaps: PNVENCGETENCODECAPS,
    pub nvEncGetEncodePresetCount: PNVENCGETENCODEPRESETCOUNT,
    pub nvEncGetEncodePresetGUIDs: PNVENCGETENCODEPRESETGUIDS,
    pub nvEncGetEncodePresetConfig: PNVENCGETENCODEPRESETCONFIG,
    pub nvEncInitializeEncoder: PNVENCINITIALIZEENCODER,
    pub nvEncCreateInputBuffer: PNVENCCREATEINPUTBUFFER,
    pub nvEncDestroyInputBuffer: PNVENCDESTROYINPUTBUFFER,
    pub nvEncCreateBitstreamBuffer: PNVENCCREATEBITSTREAMBUFFER,
    pub nvEncDestroyBitstreamBuffer: PNVENCDESTROYBITSTREAMBUFFER,
    pub nvEncEncodePicture: PNVENCENCODEPICTURE,
    pub nvEncLockBitstream: PNVENCLOCKBITSTREAM,
    pub nvEncUnlockBitstream: PNVENCUNLOCKBITSTREAM,
    pub nvEncLockInputBuffer: PNVENCLOCKINPUTBUFFER,
    pub nvEncUnlockInputBuffer: PNVENCUNLOCKINPUTBUFFER,
    pub nvEncGetEncodeStats: PNVENCGETENCODESTATS,
    pub nvEncGetSequenceParams: PNVENCGETSEQUENCEPARAMS,
    pub nvEncRegisterAsyncEvent: PNVENCREGISTERASYNCEVENT,
    pub nvEncUnregisterAsyncEvent: PNVENCUNREGISTERASYNCEVENT,
    pub nvEncMapInputResource: PNVENCMAPINPUTRESOURCE,
    pub nvEncUnmapInputResource: PNVENCUNMAPINPUTRESOURCE,
    pub nvEncDestroyEncoder: PNVENCDESTROYENCODER,
    pub nvEncInvalidateRefFrames: PNVENCINVALIDATEREFFRAMES,
    pub nvEncOpenEncodeSessionEx: PNVENCOPENENCODESESSIONEX,
    pub nvEncRegisterResource: PNVENCREGISTERRESOURCE,
    pub nvEncUnregisterResource: PNVENCUNREGISTERRESOURCE,
    pub nvEncReconfigureEncoder: PNVENCRECONFIGUREENCODER,
    pub reserved1: *mut c_void,
    pub nvEncCreateMVBuffer: PNVENCCREATEMVBUFFER,
    pub nvEncDestroyMVBuffer: PNVENCDESTROYMVBUFFER,
    pub nvEncRunMotionEstimationOnly: PNVENCRUNMOTIONESTIMATIONONLY,
    pub nvEncGetLastErrorString: PNVENCGETLASTERROR,
    pub nvEncSetIOCudaStreams: PNVENCSETIOCUDASTREAMS,
    pub nvEncGetEncodePresetConfigEx: PNVENCGETENCODEPRESETCONFIGEX,
    pub nvEncGetSequenceParamEx: PNVENCGETSEQUENCEPARAMEX,
    pub nvEncRestoreEncoderState: *mut c_void,
    pub nvEncLookaheadPicture: PNVENCLOOKAHEADPICTURE,
    pub reserved2: [*mut c_void; 275],
}

impl Default for NV_ENCODE_API_FUNCTION_LIST {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

pub type FnNvEncodeAPIGetMaxSupportedVersion = unsafe extern "system" fn(*mut u32) -> NVENCSTATUS;
pub type FnNvEncodeAPICreateInstance =
    unsafe extern "system" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS;

pub fn status_name(code: NVENCSTATUS) -> &'static str {
    match code {
        NV_ENC_SUCCESS => "NV_ENC_SUCCESS",
        NV_ENC_ERR_NO_ENCODE_DEVICE => "NV_ENC_ERR_NO_ENCODE_DEVICE",
        NV_ENC_ERR_UNSUPPORTED_DEVICE => "NV_ENC_ERR_UNSUPPORTED_DEVICE",
        NV_ENC_ERR_INVALID_ENCODERDEVICE => "NV_ENC_ERR_INVALID_ENCODERDEVICE",
        NV_ENC_ERR_INVALID_DEVICE => "NV_ENC_ERR_INVALID_DEVICE",
        NV_ENC_ERR_DEVICE_NOT_EXIST => "NV_ENC_ERR_DEVICE_NOT_EXIST",
        NV_ENC_ERR_INVALID_PTR => "NV_ENC_ERR_INVALID_PTR",
        NV_ENC_ERR_INVALID_PARAM => "NV_ENC_ERR_INVALID_PARAM",
        NV_ENC_ERR_OUT_OF_MEMORY => "NV_ENC_ERR_OUT_OF_MEMORY",
        NV_ENC_ERR_ENCODER_NOT_INITIALIZED => "NV_ENC_ERR_ENCODER_NOT_INITIALIZED",
        NV_ENC_ERR_UNSUPPORTED_PARAM => "NV_ENC_ERR_UNSUPPORTED_PARAM",
        NV_ENC_ERR_INVALID_VERSION => "NV_ENC_ERR_INVALID_VERSION",
        NV_ENC_ERR_NEED_MORE_INPUT => "NV_ENC_ERR_NEED_MORE_INPUT",
        NV_ENC_ERR_NEED_MORE_OUTPUT => "NV_ENC_ERR_NEED_MORE_OUTPUT",
        _ => "NV_ENC_ERR_UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_matching_nvenc_api_profile() {
        let p131 = NvencApiProfile::for_max_driver_version((13 << 4) | 1).unwrap();
        assert_eq!((p131.major, p131.minor), (13, 1));

        let p130 = NvencApiProfile::for_max_driver_version(13 << 4).unwrap();
        assert_eq!((p130.major, p130.minor), (13, 0));

        let p122 = NvencApiProfile::for_max_driver_version((12 << 4) | 2).unwrap();
        assert_eq!((p122.major, p122.minor), (12, 2));

        let p121 = NvencApiProfile::for_max_driver_version((12 << 4) | 1).unwrap();
        assert_eq!((p121.major, p121.minor), (12, 1));

        let p120 = NvencApiProfile::for_max_driver_version(12 << 4).unwrap();
        assert_eq!((p120.major, p120.minor), (12, 0));

        assert!(NvencApiProfile::for_max_driver_version((11 << 4) | 1).is_none());
    }
}
