pub mod mkv;
pub mod mp4;
pub mod recent;
pub mod verify;

use crate::error::{FrameVaultError, Result};
use crate::settings::{ContainerFormat, VideoCodec};
use std::path::Path;
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

/// Encoded video access unit ready for muxing.
#[derive(Debug, Clone)]
pub struct VideoPacket {
    pub data: Vec<u8>,
    /// Presentation timestamp in 100-nanosecond ticks relative to stream start.
    pub pts_100ns: u64,
    /// Decode timestamp in 100-nanosecond ticks (equals pts for no B-frames).
    pub dts_100ns: u64,
    pub is_keyframe: bool,
}

/// Encoded AAC-LC audio access unit ready for muxing.
#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub track_index: usize,
    pub data: Vec<u8>,
    /// Presentation timestamp in 100-nanosecond ticks relative to stream start.
    pub pts_100ns: u64,
}

#[derive(Debug, Clone)]
pub struct AudioTrackConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub audio_specific_config: Vec<u8>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct MuxConfig {
    pub format: ContainerFormat,
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    /// Codec-specific header bytes:
    /// - H.264: Annex B SPS/PPS bytes (converted to avcC automatically)
    /// - HEVC: Annex B VPS/SPS/PPS bytes (converted to hvcC automatically)
    /// - AV1: Sequence header OBU bytes
    pub video_codec_config: Vec<u8>,
    pub audio_tracks: Vec<AudioTrackConfig>,
}

/// Common interface implemented by both the MP4 and MKV container muxers.
pub trait ContainerMuxer: Send {
    fn write_video(&mut self, packet: &VideoPacket) -> Result<()>;
    fn write_audio(&mut self, packet: &AudioPacket) -> Result<()>;
    fn finalize(self: Box<Self>) -> Result<u64>;
}

pub fn create_muxer(path: &Path, config: MuxConfig) -> Result<Box<dyn ContainerMuxer>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match config.format {
        ContainerFormat::Mp4 => Ok(Box::new(mp4::Mp4Muxer::create(path, config)?)),
        ContainerFormat::Mkv => Ok(Box::new(mkv::MkvMuxer::create(path, config)?)),
    }
}

/// Returns available disk space in MB for the volume containing `path`.
pub fn available_disk_space_mb(path: &Path) -> u64 {
    let check_path = if path.exists() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let h = HSTRING::from(check_path.to_string_lossy().as_ref());
    let mut free_bytes_available = 0u64;
    let mut total_bytes = 0u64;
    let mut total_free_bytes = 0u64;
    unsafe {
        if GetDiskFreeSpaceExW(
            &h,
            Some(&mut free_bytes_available),
            Some(&mut total_bytes),
            Some(&mut total_free_bytes),
        )
        .is_ok()
        {
            free_bytes_available / (1024 * 1024)
        } else {
            u64::MAX
        }
    }
}

/// Ensures at least `required_mb` is free at `path`.
pub fn ensure_disk_space(path: &Path, required_mb: u64) -> Result<()> {
    let available_mb = available_disk_space_mb(path);
    if available_mb < required_mb {
        return Err(FrameVaultError::DiskFull {
            path: path.to_path_buf(),
            available_mb,
            required_mb,
        });
    }
    Ok(())
}

/// Splits an Annex B bitstream into individual NAL units (without start codes).
pub fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;

    while i + 2 < data.len() {
        let is_4 = i + 3 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1;
        let is_3 = !is_4 && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1;
        if is_4 || is_3 {
            if let Some(s) = start {
                if s < i {
                    nals.push(&data[s..i]);
                }
            }
            let sc_len = if is_4 { 4 } else { 3 };
            i += sc_len;
            start = Some(i);
            continue;
        }
        i += 1;
    }

    if let Some(s) = start {
        if s < data.len() {
            nals.push(&data[s..]);
        }
    } else if !data.is_empty() {
        nals.push(data);
    }

    nals
}

/// Converts an Annex B video sample into 4-byte length-prefixed MP4 sample format.
pub fn annex_b_to_length_prefixed(data: &[u8]) -> Vec<u8> {
    let nals = split_annex_b_nals(data);
    let total: usize = nals.iter().map(|n| 4 + n.len()).sum();
    let mut out = Vec::with_capacity(total);
    for nal in nals {
        let len = nal.len() as u32;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// Builds an ISO BMFF `avcC` decoder configuration record from Annex B SPS/PPS NALs.
pub fn build_avcc_record(annex_b: &[u8]) -> Vec<u8> {
    let mut sps_list = Vec::new();
    let mut pps_list = Vec::new();
    for nal in split_annex_b_nals(annex_b) {
        if nal.is_empty() {
            continue;
        }
        match nal[0] & 0x1F {
            7 => sps_list.push(nal),
            8 => pps_list.push(nal),
            _ => {}
        }
    }
    if sps_list.is_empty() {
        return Vec::new();
    }
    let sps = sps_list[0];
    let profile = sps.get(1).copied().unwrap_or(100);
    let compat = sps.get(2).copied().unwrap_or(0);
    let level = sps.get(3).copied().unwrap_or(40);

    let mut out = Vec::with_capacity(64);
    out.push(1); // configurationVersion
    out.push(profile);
    out.push(compat);
    out.push(level);
    out.push(0xFF); // 4-byte NAL length size
    out.push(0xE0 | (sps_list.len().min(31) as u8));
    for s in sps_list.iter().take(31) {
        out.extend_from_slice(&(s.len() as u16).to_be_bytes());
        out.extend_from_slice(s);
    }
    out.push(pps_list.len().min(255) as u8);
    for p in pps_list.iter().take(255) {
        out.extend_from_slice(&(p.len() as u16).to_be_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// Builds an ISO BMFF `hvcC` decoder configuration record from Annex B VPS/SPS/PPS NALs.
pub fn build_hvcc_record(annex_b: &[u8]) -> Vec<u8> {
    let mut vps_list = Vec::new();
    let mut sps_list = Vec::new();
    let mut pps_list = Vec::new();
    for nal in split_annex_b_nals(annex_b) {
        if nal.len() < 2 {
            continue;
        }
        let nal_type = (nal[0] >> 1) & 0x3F;
        match nal_type {
            32 => vps_list.push(nal),
            33 => sps_list.push(nal),
            34 => pps_list.push(nal),
            _ => {}
        }
    }

    let mut out = Vec::with_capacity(128);
    out.push(1); // configurationVersion
                 // general_profile_space (2) | general_tier_flag (1) | general_profile_idc (5)
    out.push(0x01); // Main profile
    out.extend_from_slice(&0x6000_0000u32.to_be_bytes()); // profile_compatibility_flags
    out.extend_from_slice(&[0x90, 0x00, 0x00, 0x00, 0x00, 0x00]); // constraint_indicator_flags
    out.push(153); // general_level_idc (5.1)
    out.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc
    out.push(0xFC); // parallelismType
    out.push(0xFD); // chromaFormat (4:2:0)
    out.push(0xF8); // bitDepthLumaMinus8 (0)
    out.push(0xF8); // bitDepthChromaMinus8 (0)
    out.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate
    out.push(0x0F); // constantFrameRate=0, numTemporalLayers=1, temporalIdNested=1, lengthSizeMinusOne=3

    let mut arrays = Vec::new();
    if !vps_list.is_empty() {
        arrays.push((32u8, vps_list));
    }
    if !sps_list.is_empty() {
        arrays.push((33u8, sps_list));
    }
    if !pps_list.is_empty() {
        arrays.push((34u8, pps_list));
    }
    out.push(arrays.len() as u8);
    for (nal_type, list) in arrays {
        out.push(0x80 | (nal_type & 0x3F)); // array_completeness = 1
        out.extend_from_slice(&(list.len() as u16).to_be_bytes());
        for nal in list {
            out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            out.extend_from_slice(nal);
        }
    }
    out
}

/// Builds a minimal ISO BMFF `av1C` decoder configuration record.
pub fn build_av1c_record(seq_header_obu: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + seq_header_obu.len());
    out.push(0x81); // marker=1, version=1
    out.push(0x08); // seq_profile=0 (Main), seq_level_idx_0=8 (4.0)
    out.push(0x0C); // 8-bit 4:2:0
    out.push(0x00);
    out.extend_from_slice(seq_header_obu);
    out
}

/// Generates a unique timestamped filename like `FrameVault_Replay_2026-12-20_18-45-01_123.mp4`.
pub fn generate_capture_filename(prefix: &str, ext: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::System::SystemInformation::GetLocalTime;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let st = unsafe { GetLocalTime() };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) % 1000;
    format!(
        "{prefix}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}_{:03}_{seq:03}.{ext}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_disk_space_rejects_impossibly_large_requirement() {
        let dir = std::env::temp_dir();
        let res = ensure_disk_space(&dir, u64::MAX / 2);
        assert!(matches!(res, Err(FrameVaultError::DiskFull { .. })));
    }
}
