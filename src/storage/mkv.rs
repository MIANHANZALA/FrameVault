use crate::error::{FrameVaultError, Result};
use crate::settings::VideoCodec;
use crate::storage::{
    annex_b_to_length_prefixed, build_av1c_record, build_avcc_record, build_hvcc_record,
    AudioPacket, ContainerMuxer, MuxConfig, VideoPacket,
};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

const MAX_CLUSTER_DURATION_MS: u64 = 2000;

/// Streaming EBML/Matroska MKV muxer.
/// Clusters are written incrementally so recordings remain recoverable even on abrupt exit.
pub struct MkvMuxer {
    writer: BufWriter<File>,
    config: MuxConfig,
    bytes_written: u64,
    segment_size_pos: u64,
    segment_data_start: u64,
    duration_pos: u64,
    current_cluster_start: Option<u64>,
    current_cluster_size_pos: u64,
    current_cluster_data_start: u64,
    current_cluster_tc_ms: u64,
    last_pts_ms: u64,
}

impl MkvMuxer {
    pub fn create(path: &Path, config: MuxConfig) -> Result<Self> {
        let file = File::create(path)?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);

        // EBML header
        let mut ebml_body = Vec::with_capacity(48);
        write_ebml_uint(&mut ebml_body, 0x4286, 1); // EBMLVersion
        write_ebml_uint(&mut ebml_body, 0x42F7, 1); // EBMLReadVersion
        write_ebml_uint(&mut ebml_body, 0x42F2, 4); // EBMLMaxIDLength
        write_ebml_uint(&mut ebml_body, 0x42F3, 8); // EBMLMaxSizeLength
        write_ebml_str(&mut ebml_body, 0x4282, "matroska");
        write_ebml_uint(&mut ebml_body, 0x4287, 4); // DocTypeVersion
        write_ebml_uint(&mut ebml_body, 0x4285, 2); // DocTypeReadVersion
        let ebml_hdr = make_ebml_element(0x1A45_DFA3, &ebml_body);
        writer.write_all(&ebml_hdr)?;
        let mut pos = ebml_hdr.len() as u64;

        // Segment header with 8-byte placeholder size (patched on finalize).
        writer.write_all(&[0x18, 0x53, 0x80, 0x67])?;
        pos += 4;
        let segment_size_pos = pos;
        writer.write_all(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF])?; // unknown size
        pos += 8;
        let segment_data_start = pos;

        // Segment Info
        let mut info_body = Vec::with_capacity(96);
        write_ebml_uint(&mut info_body, 0x2AD7B1, 1_000_000); // TimecodeScale = 1ms
        write_ebml_str(&mut info_body, 0x4D80, "FrameVault");
        write_ebml_str(&mut info_body, 0x5741, "FrameVault MKV Muxer");
        let duration_rel_offset = info_body.len() + 3; // ID (2) + size byte (1)
        info_body.extend_from_slice(&[0x44, 0x89, 0x88]); // Duration (f64)
        info_body.extend_from_slice(&0f64.to_be_bytes());
        let info_el = make_ebml_element(0x1549_A966, &info_body);
        let duration_pos =
            pos + info_header_len(info_body.len()) as u64 + duration_rel_offset as u64;
        writer.write_all(&info_el)?;
        pos += info_el.len() as u64;

        // Tracks
        let tracks_el = build_tracks_element(&config);
        writer.write_all(&tracks_el)?;
        pos += tracks_el.len() as u64;
        writer.flush()?;

        Ok(Self {
            writer,
            config,
            bytes_written: pos,
            segment_size_pos,
            segment_data_start,
            duration_pos,
            current_cluster_start: None,
            current_cluster_size_pos: 0,
            current_cluster_data_start: 0,
            current_cluster_tc_ms: 0,
            last_pts_ms: 0,
        })
    }

    fn close_current_cluster(&mut self) -> Result<()> {
        if self.current_cluster_start.take().is_some() {
            let size = self
                .bytes_written
                .saturating_sub(self.current_cluster_data_start);
            let cur = self.bytes_written;
            self.writer
                .seek(SeekFrom::Start(self.current_cluster_size_pos))?;
            self.writer.write_all(&encode_vint8(size))?;
            self.writer.seek(SeekFrom::Start(cur))?;
        }
        Ok(())
    }

    fn ensure_cluster(&mut self, pts_ms: u64, force_new: bool) -> Result<()> {
        let need_new = self.current_cluster_start.is_none()
            || force_new
            || pts_ms.saturating_sub(self.current_cluster_tc_ms) >= MAX_CLUSTER_DURATION_MS;
        if !need_new {
            return Ok(());
        }
        self.close_current_cluster()?;

        let start = self.bytes_written;
        self.writer.write_all(&[0x1F, 0x43, 0xB6, 0x75])?; // Cluster ID
        let size_pos = start + 4;
        self.writer
            .write_all(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF])?;
        let data_start = start + 12;

        let mut tc_el = Vec::with_capacity(12);
        write_ebml_uint(&mut tc_el, 0xE7, pts_ms);
        self.writer.write_all(&tc_el)?;

        self.bytes_written = data_start + tc_el.len() as u64;
        self.current_cluster_start = Some(start);
        self.current_cluster_size_pos = size_pos;
        self.current_cluster_data_start = data_start;
        self.current_cluster_tc_ms = pts_ms;
        Ok(())
    }

    fn write_simple_block(
        &mut self,
        track_num: u8,
        pts_ms: u64,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<()> {
        let rel_tc = pts_ms
            .saturating_sub(self.current_cluster_tc_ms)
            .min(i16::MAX as u64) as i16;
        let flags: u8 = if is_keyframe { 0x80 } else { 0x00 };

        let block_body_len = 4 + payload.len();
        let mut header = Vec::with_capacity(16);
        header.push(0xA3); // SimpleBlock ID
        header.extend_from_slice(&encode_vint(block_body_len as u64));
        header.push(0x80 | track_num); // Track number vint (1..126)
        header.extend_from_slice(&rel_tc.to_be_bytes());
        header.push(flags);

        self.writer.write_all(&header)?;
        self.writer.write_all(payload)?;
        self.bytes_written += (header.len() + payload.len()) as u64;
        self.last_pts_ms = self.last_pts_ms.max(pts_ms);
        Ok(())
    }

    fn finish_internal(mut self) -> Result<u64> {
        self.close_current_cluster()?;
        let seg_size = self.bytes_written.saturating_sub(self.segment_data_start);

        // Patch duration (f64 ms).
        let dur_ms = self.last_pts_ms as f64;
        self.writer.seek(SeekFrom::Start(self.duration_pos))?;
        self.writer.write_all(&dur_ms.to_be_bytes())?;

        // Patch Segment size.
        self.writer.seek(SeekFrom::Start(self.segment_size_pos))?;
        self.writer.write_all(&encode_vint8(seg_size))?;
        self.writer.flush()?;
        Ok(self.bytes_written)
    }
}

impl ContainerMuxer for MkvMuxer {
    fn write_video(&mut self, packet: &VideoPacket) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let pts_ms = packet.pts_100ns / 10_000;
        self.ensure_cluster(pts_ms, packet.is_keyframe)?;

        let payload = match self.config.codec {
            VideoCodec::H264 | VideoCodec::Hevc => annex_b_to_length_prefixed(&packet.data),
            VideoCodec::Av1 => packet.data.clone(),
        };
        if payload.is_empty() {
            return Ok(());
        }
        self.write_simple_block(1, pts_ms, packet.is_keyframe, &payload)
    }

    fn write_audio(&mut self, packet: &AudioPacket) -> Result<()> {
        if packet.track_index >= self.config.audio_tracks.len() {
            return Err(FrameVaultError::MuxError {
                format: "MKV".into(),
                message: format!("Invalid audio track index {}", packet.track_index),
            });
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        let pts_ms = packet.pts_100ns / 10_000;
        self.ensure_cluster(pts_ms, false)?;
        let track_num = (packet.track_index + 2) as u8;
        self.write_simple_block(track_num, pts_ms, true, &packet.data)
    }

    fn finalize(self: Box<Self>) -> Result<u64> {
        self.finish_internal()
    }
}

fn build_tracks_element(config: &MuxConfig) -> Vec<u8> {
    let mut tracks = Vec::with_capacity(512);

    // Video track (TrackNumber = 1)
    let mut vt = Vec::with_capacity(256);
    write_ebml_uint(&mut vt, 0xD7, 1); // TrackNumber
    write_ebml_uint(&mut vt, 0x73C5, 1); // TrackUID
    write_ebml_uint(&mut vt, 0x83, 1); // TrackType = video
    write_ebml_uint(&mut vt, 0x9C, 0); // FlagLacing = 0

    let (codec_id, codec_private) = match config.codec {
        VideoCodec::H264 => (
            "V_MPEG4/ISO/AVC",
            build_avcc_record(&config.video_codec_config),
        ),
        VideoCodec::Hevc => (
            "V_MPEGH/ISO/HEVC",
            build_hvcc_record(&config.video_codec_config),
        ),
        VideoCodec::Av1 => ("V_AV1", build_av1c_record(&config.video_codec_config)),
    };
    write_ebml_str(&mut vt, 0x86, codec_id);
    if !codec_private.is_empty() {
        write_ebml_bin(&mut vt, 0x63A2, &codec_private);
    }

    let frame_dur_ns =
        (1_000_000_000u64 * u64::from(config.fps_den.max(1))) / u64::from(config.fps_num.max(1));
    write_ebml_uint(&mut vt, 0x23E383, frame_dur_ns);

    let mut video_info = Vec::with_capacity(24);
    write_ebml_uint(&mut video_info, 0xB0, u64::from(config.width));
    write_ebml_uint(&mut video_info, 0xBA, u64::from(config.height));
    let mut color = Vec::with_capacity(24);
    write_ebml_uint(&mut color, 0x55B1, 1); // MatrixCoefficients: BT.709
    write_ebml_uint(&mut color, 0x55B9, 1); // Range: broadcast/limited
    write_ebml_uint(&mut color, 0x55BA, 1); // TransferCharacteristics: BT.709
    write_ebml_uint(&mut color, 0x55BB, 1); // Primaries: BT.709
    video_info.extend_from_slice(&make_ebml_element(0x55B0, &color)); // Colour
    vt.extend_from_slice(&make_ebml_element(0xE0, &video_info));
    tracks.extend_from_slice(&make_ebml_element(0xAE, &vt));

    // Audio tracks (TrackNumber = 2, 3, ...)
    for (idx, a) in config.audio_tracks.iter().enumerate() {
        let tn = (idx + 2) as u64;
        let mut at = Vec::with_capacity(128);
        write_ebml_uint(&mut at, 0xD7, tn);
        write_ebml_uint(&mut at, 0x73C5, tn);
        write_ebml_uint(&mut at, 0x83, 2); // TrackType = audio
        write_ebml_uint(&mut at, 0x9C, 0);
        write_ebml_str(&mut at, 0x536E, &a.name);
        write_ebml_str(&mut at, 0x86, "A_AAC");
        write_ebml_bin(&mut at, 0x63A2, &a.audio_specific_config);

        let mut audio_info = Vec::with_capacity(24);
        write_ebml_f64(&mut audio_info, 0xB5, f64::from(a.sample_rate));
        write_ebml_uint(&mut audio_info, 0x9F, u64::from(a.channels));
        write_ebml_uint(&mut audio_info, 0x6264, 16);
        at.extend_from_slice(&make_ebml_element(0xE1, &audio_info));
        tracks.extend_from_slice(&make_ebml_element(0xAE, &at));
    }

    make_ebml_element(0x1654_AE6B, &tracks)
}

fn info_header_len(body_len: usize) -> usize {
    4 + encode_vint(body_len as u64).len()
}

fn make_ebml_element(id: u32, payload: &[u8]) -> Vec<u8> {
    let id_bytes = encode_id(id);
    let size_bytes = encode_vint(payload.len() as u64);
    let mut out = Vec::with_capacity(id_bytes.len() + size_bytes.len() + payload.len());
    out.extend_from_slice(&id_bytes);
    out.extend_from_slice(&size_bytes);
    out.extend_from_slice(payload);
    out
}

fn write_ebml_uint(out: &mut Vec<u8>, id: u32, val: u64) {
    let bytes = val.to_be_bytes();
    let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    let el = make_ebml_element(id, &bytes[first_nz..]);
    out.extend_from_slice(&el);
}

fn write_ebml_f64(out: &mut Vec<u8>, id: u32, val: f64) {
    let el = make_ebml_element(id, &val.to_be_bytes());
    out.extend_from_slice(&el);
}

fn write_ebml_str(out: &mut Vec<u8>, id: u32, val: &str) {
    let el = make_ebml_element(id, val.as_bytes());
    out.extend_from_slice(&el);
}

fn write_ebml_bin(out: &mut Vec<u8>, id: u32, val: &[u8]) {
    let el = make_ebml_element(id, val);
    out.extend_from_slice(&el);
}

fn encode_id(id: u32) -> Vec<u8> {
    let b = id.to_be_bytes();
    let first = b.iter().position(|&x| x != 0).unwrap_or(3);
    b[first..].to_vec()
}

fn encode_vint(val: u64) -> Vec<u8> {
    if val < (1 << 7) - 1 {
        vec![0x80 | (val as u8)]
    } else if val < (1 << 14) - 1 {
        vec![0x40 | ((val >> 8) as u8), (val & 0xFF) as u8]
    } else if val < (1 << 21) - 1 {
        vec![
            0x20 | ((val >> 16) as u8),
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    } else if val < (1 << 28) - 1 {
        vec![
            0x10 | ((val >> 24) as u8),
            ((val >> 16) & 0xFF) as u8,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    } else {
        encode_vint8(val).to_vec()
    }
}

fn encode_vint8(val: u64) -> [u8; 8] {
    let mut b = (val & 0x00FF_FFFF_FFFF_FFFF).to_be_bytes();
    b[0] = 0x01;
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ContainerFormat;
    use crate::storage::AudioTrackConfig;

    #[test]
    fn mkv_muxer_writes_valid_ebml_structure() {
        let dir = std::env::temp_dir().join("framevault_mkv_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mkv");

        let cfg = MuxConfig {
            format: ContainerFormat::Mkv,
            codec: VideoCodec::Hevc,
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            video_codec_config: vec![0, 0, 0, 1, 0x40, 0x01, 0x0C, 0, 0, 0, 1, 0x42, 0x01, 0x01],
            audio_tracks: vec![AudioTrackConfig {
                sample_rate: 48_000,
                channels: 2,
                audio_specific_config: vec![0x11, 0x90],
                name: "System".into(),
            }],
        };

        let mut muxer = MkvMuxer::create(&path, cfg).unwrap();
        muxer
            .write_video(&VideoPacket {
                data: vec![0, 0, 0, 1, 0x26, 0x01, 0xAA, 0xBB],
                pts_100ns: 0,
                dts_100ns: 0,
                is_keyframe: true,
            })
            .unwrap();
        muxer
            .write_audio(&AudioPacket {
                track_index: 0,
                data: vec![0x11, 0x22, 0x33],
                pts_100ns: 100_000,
            })
            .unwrap();

        let bytes = Box::new(muxer).finalize().unwrap();
        assert!(bytes > 100);
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(&raw[0..4], &[0x1A, 0x45, 0xDF, 0xA3]);
        assert!(raw.windows(8).any(|w| w == b"matroska"));
        assert!(raw.windows(10).any(|w| w == b"FrameVault"));
        // Video Colour metadata: BT.709 matrix, limited range, transfer and primaries.
        for encoded in [
            &[0x55, 0xB1, 0x81, 0x01][..], // MatrixCoefficients
            &[0x55, 0xB9, 0x81, 0x01][..], // Range
            &[0x55, 0xBA, 0x81, 0x01][..], // TransferCharacteristics
            &[0x55, 0xBB, 0x81, 0x01][..], // Primaries
        ] {
            assert!(raw.windows(encoded.len()).any(|w| w == encoded));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_mkv_remains_structurally_readable() {
        let dir = std::env::temp_dir().join("framevault_mkv_recover_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("interrupted.mkv");

        let cfg = MuxConfig {
            format: ContainerFormat::Mkv,
            codec: VideoCodec::H264,
            width: 1280,
            height: 720,
            fps_num: 60,
            fps_den: 1,
            video_codec_config: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x20, 0, 0, 0, 1, 0x68, 0xEE],
            audio_tracks: Vec::new(),
        };

        let mut muxer = MkvMuxer::create(&path, cfg).unwrap();
        muxer
            .write_video(&VideoPacket {
                data: vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00],
                pts_100ns: 0,
                dts_100ns: 0,
                is_keyframe: true,
            })
            .unwrap();
        muxer.writer.flush().unwrap();
        // Simulate abrupt crash without calling finalize().
        drop(muxer);

        let raw = std::fs::read(&path).unwrap();
        assert_eq!(&raw[0..4], &[0x1A, 0x45, 0xDF, 0xA3]); // EBML header intact
        assert!(raw.windows(4).any(|w| w == [0x1F, 0x43, 0xB6, 0x75])); // Cluster written
        let _ = std::fs::remove_dir_all(&dir);
    }
}
