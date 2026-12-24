use crate::error::{FrameVaultError, Result};
use crate::settings::VideoCodec;
use crate::storage::{
    annex_b_to_length_prefixed, build_av1c_record, build_avcc_record, build_hvcc_record,
    AudioPacket, AudioTrackConfig, ContainerMuxer, MuxConfig, VideoPacket,
};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

const VIDEO_TIMESCALE: u32 = 90_000;
const MOVIE_TIMESCALE: u32 = 1000;

struct SampleEntry {
    offset: u64,
    size: u32,
    duration: u32,
    is_sync: bool,
}

struct AudioTrackState {
    config: AudioTrackConfig,
    samples: Vec<SampleEntry>,
    first_pts_100ns: Option<u64>,
    emitted_ticks: u64,
    total_duration: u64,
}

/// Pure-Rust ISO BMFF MP4 muxer with 64-bit `co64` offsets and atomic moov finalization.
pub struct Mp4Muxer {
    writer: BufWriter<File>,
    config: MuxConfig,
    mdat_start: u64,
    mdat_data_start: u64,
    bytes_written: u64,
    video_samples: Vec<SampleEntry>,
    first_video_pts_100ns: Option<u64>,
    emitted_video_ticks: u64,
    total_video_duration: u64,
    audio_tracks: Vec<AudioTrackState>,
    default_video_sample_dur: u32,
    video_codec_config: Vec<u8>,
}

impl Mp4Muxer {
    pub fn create(path: &Path, config: MuxConfig) -> Result<Self> {
        let file = File::create(path)?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);

        let ftyp = build_ftyp(config.codec);
        writer.write_all(&ftyp)?;
        let mdat_start = ftyp.len() as u64;

        // Reserve 16-byte extended-size mdat header (size=1, 'mdat', largesize=u64).
        writer.write_all(&1u32.to_be_bytes())?;
        writer.write_all(b"mdat")?;
        writer.write_all(&0u64.to_be_bytes())?;
        let mdat_data_start = mdat_start + 16;

        let fps = (config.fps_num.max(1) as f64) / (config.fps_den.max(1) as f64);
        let default_video_sample_dur = ((VIDEO_TIMESCALE as f64) / fps).round().max(1.0) as u32;

        let audio_tracks = config
            .audio_tracks
            .iter()
            .cloned()
            .map(|cfg| AudioTrackState {
                config: cfg,
                samples: Vec::with_capacity(4096),
                first_pts_100ns: None,
                emitted_ticks: 0,
                total_duration: 0,
            })
            .collect();

        let video_codec_config = config.video_codec_config.clone();

        Ok(Self {
            writer,
            config,
            mdat_start,
            mdat_data_start,
            bytes_written: mdat_data_start,
            video_samples: Vec::with_capacity(4096),
            first_video_pts_100ns: None,
            emitted_video_ticks: 0,
            total_video_duration: 0,
            audio_tracks,
            default_video_sample_dur,
            video_codec_config,
        })
    }

    fn write_sample_bytes(&mut self, data: &[u8]) -> Result<(u64, u32)> {
        let offset = self.bytes_written;
        self.writer.write_all(data)?;
        let size = data.len() as u32;
        self.bytes_written += data.len() as u64;
        Ok((offset, size))
    }

    fn finish_internal(mut self) -> Result<u64> {
        let mdat_size = self.bytes_written.saturating_sub(self.mdat_start);

        // Close any trailing sample durations.
        if let Some(last) = self.video_samples.last_mut() {
            if last.duration == 0 {
                last.duration = self.default_video_sample_dur;
                self.total_video_duration += u64::from(last.duration);
            }
        }
        for track in &mut self.audio_tracks {
            if let Some(last) = track.samples.last_mut() {
                if last.duration == 0 {
                    last.duration = 1024;
                    track.total_duration += 1024;
                }
            }
        }

        // Keep the movie headers and stts tables based on the same exact sums.
        self.total_video_duration = self
            .video_samples
            .iter()
            .map(|s| u64::from(s.duration))
            .sum();
        for track in &mut self.audio_tracks {
            track.total_duration = track.samples.iter().map(|s| u64::from(s.duration)).sum();
        }

        let moov = self.build_moov();
        self.writer.write_all(&moov)?;
        self.bytes_written += moov.len() as u64;

        // Patch mdat largesize.
        self.writer.seek(SeekFrom::Start(self.mdat_start + 8))?;
        self.writer.write_all(&mdat_size.to_be_bytes())?;
        self.writer.flush()?;
        Ok(self.bytes_written)
    }

    fn build_moov(&self) -> Vec<u8> {
        let video_dur_ms = if self.total_video_duration > 0 {
            (self.total_video_duration * u64::from(MOVIE_TIMESCALE)) / u64::from(VIDEO_TIMESCALE)
        } else {
            0
        };
        let mut movie_dur_ms = video_dur_ms;
        for t in &self.audio_tracks {
            let d = (t.total_duration * u64::from(MOVIE_TIMESCALE))
                / u64::from(t.config.sample_rate.max(1));
            movie_dur_ms = movie_dur_ms.max(d);
        }

        let mut payload = Vec::with_capacity(4096);
        let next_track_id = 2 + self.audio_tracks.len() as u32;
        payload.extend_from_slice(&build_mvhd(movie_dur_ms, next_track_id));
        payload.extend_from_slice(&self.build_video_trak(1, video_dur_ms));
        // Media Foundation reverses moov trak boxes into a LIFO list and defaults to Stream 0;
        // emit System Audio (track 2, flags 0x03) last for Windows players, preserving its ID elsewhere.
        for (idx, track) in self.audio_tracks.iter().enumerate().rev() {
            let track_dur_ms = (track.total_duration * u64::from(MOVIE_TIMESCALE))
                / u64::from(track.config.sample_rate.max(1));
            payload.extend_from_slice(&build_audio_trak(
                (idx + 2) as u32,
                track_dur_ms,
                track,
                idx == 0,
            ));
        }
        make_box(b"moov", &payload)
    }

    fn build_video_trak(&self, track_id: u32, duration_ms: u64) -> Vec<u8> {
        let mut trak = Vec::with_capacity(2048);
        trak.extend_from_slice(&build_tkhd(
            track_id,
            duration_ms,
            self.config.width,
            self.config.height,
            false,
            true,
        ));

        let mut mdia = Vec::with_capacity(1536);
        mdia.extend_from_slice(&build_mdhd(VIDEO_TIMESCALE, self.total_video_duration));
        mdia.extend_from_slice(&build_hdlr(b"vide", "FrameVault Video"));

        let mut minf = Vec::with_capacity(1024);
        minf.extend_from_slice(&build_vmhd());
        minf.extend_from_slice(&build_dinf());

        let mut stbl = Vec::with_capacity(1024);
        stbl.extend_from_slice(&self.build_video_stsd());
        stbl.extend_from_slice(&build_stts(&self.video_samples));
        stbl.extend_from_slice(&build_stss(&self.video_samples));
        stbl.extend_from_slice(&build_stsc_one_per_chunk());
        stbl.extend_from_slice(&build_stsz(&self.video_samples));
        stbl.extend_from_slice(&build_co64(&self.video_samples));
        minf.extend_from_slice(&make_box(b"stbl", &stbl));

        mdia.extend_from_slice(&make_box(b"minf", &minf));
        trak.extend_from_slice(&make_box(b"mdia", &mdia));
        make_box(b"trak", &trak)
    }

    fn build_video_stsd(&self) -> Vec<u8> {
        let (fourcc, config_box) = match self.config.codec {
            VideoCodec::H264 => {
                let rec = build_avcc_record(&self.video_codec_config);
                (b"avc1", make_box(b"avcC", &rec))
            }
            VideoCodec::Hevc => {
                let rec = build_hvcc_record(&self.video_codec_config);
                (b"hvc1", make_box(b"hvcC", &rec))
            }
            VideoCodec::Av1 => {
                let rec = build_av1c_record(&self.video_codec_config);
                (b"av01", make_box(b"av1C", &rec))
            }
        };

        let mut entry = Vec::with_capacity(128 + config_box.len());
        entry.extend_from_slice(&[0u8; 6]); // reserved
        entry.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
        entry.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
        entry.extend_from_slice(&(self.config.width as u16).to_be_bytes());
        entry.extend_from_slice(&(self.config.height as u16).to_be_bytes());
        entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizres 72 dpi
        entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertres 72 dpi
        entry.extend_from_slice(&0u32.to_be_bytes()); // reserved
        entry.extend_from_slice(&1u16.to_be_bytes()); // frame_count
        entry.extend_from_slice(&[0u8; 32]); // compressorname
        entry.extend_from_slice(&0x0018u16.to_be_bytes()); // depth = 24
        entry.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined
        entry.extend_from_slice(&config_box);
        // BT.709 primaries/transfer/matrix with limited-range Y'CbCr.
        let mut color_payload = Vec::with_capacity(11);
        color_payload.extend_from_slice(b"nclx");
        color_payload.extend_from_slice(&1u16.to_be_bytes()); // colour_primaries: BT.709
        color_payload.extend_from_slice(&1u16.to_be_bytes()); // transfer_characteristics: BT.709
        color_payload.extend_from_slice(&1u16.to_be_bytes()); // matrix_coefficients: BT.709
        color_payload.push(0); // full_range_flag = 0
        entry.extend_from_slice(&make_box(b"colr", &color_payload));

        let mut stsd = Vec::with_capacity(16 + entry.len());
        stsd.extend_from_slice(&1u32.to_be_bytes()); // entry_count
        stsd.extend_from_slice(&make_box(fourcc, &entry));
        make_full_box(b"stsd", 0, 0, &stsd)
    }
}

impl ContainerMuxer for Mp4Muxer {
    fn write_video(&mut self, packet: &VideoPacket) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        if self.video_codec_config.is_empty() && packet.is_keyframe {
            self.video_codec_config = packet.data.clone();
        }

        let payload = match self.config.codec {
            VideoCodec::H264 | VideoCodec::Hevc => annex_b_to_length_prefixed(&packet.data),
            VideoCodec::Av1 => packet.data.clone(),
        };
        if payload.is_empty() {
            return Ok(());
        }

        // Quantize cumulative time so sub-tick rounding cannot accumulate per frame.
        if let Some(origin) = self.first_video_pts_100ns {
            let target_ticks = ((packet.pts_100ns.saturating_sub(origin) as u128
                * u128::from(VIDEO_TIMESCALE)
                + 5_000_000)
                / 10_000_000) as u64;
            let dur = target_ticks
                .saturating_sub(self.emitted_video_ticks)
                .max(1)
                .min(u64::from(VIDEO_TIMESCALE * 10)) as u32;
            if let Some(prev) = self.video_samples.last_mut() {
                prev.duration = dur;
                self.total_video_duration += u64::from(dur);
                self.emitted_video_ticks += u64::from(dur);
            }
        } else {
            self.first_video_pts_100ns = Some(packet.pts_100ns);
        }

        let (offset, size) = self.write_sample_bytes(&payload)?;
        self.video_samples.push(SampleEntry {
            offset,
            size,
            duration: 0,
            is_sync: packet.is_keyframe,
        });
        Ok(())
    }

    fn write_audio(&mut self, packet: &AudioPacket) -> Result<()> {
        if packet.track_index >= self.audio_tracks.len() {
            return Err(FrameVaultError::MuxError {
                format: "MP4".into(),
                message: format!("Invalid audio track index {}", packet.track_index),
            });
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        let (offset, size) = self.write_sample_bytes(&packet.data)?;
        let track = &mut self.audio_tracks[packet.track_index];
        if let Some(origin) = track.first_pts_100ns {
            let target_ticks = ((packet.pts_100ns.saturating_sub(origin) as u128
                * u128::from(track.config.sample_rate)
                + 5_000_000)
                / 10_000_000) as u64;
            let dur = target_ticks
                .saturating_sub(track.emitted_ticks)
                .max(1)
                .min(8192) as u32;
            if let Some(prev) = track.samples.last_mut() {
                prev.duration = dur;
                track.total_duration += u64::from(dur);
                track.emitted_ticks += u64::from(dur);
            }
        } else {
            track.first_pts_100ns = Some(packet.pts_100ns);
        }
        track.samples.push(SampleEntry {
            offset,
            size,
            duration: 0,
            is_sync: true,
        });
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<u64> {
        let _ = self.mdat_data_start;
        self.finish_internal()
    }
}

fn make_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn make_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(version);
    body.push(((flags >> 16) & 0xFF) as u8);
    body.push(((flags >> 8) & 0xFF) as u8);
    body.push((flags & 0xFF) as u8);
    body.extend_from_slice(payload);
    make_box(fourcc, &body)
}

fn build_ftyp(codec: VideoCodec) -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(&0x0000_0200u32.to_be_bytes());
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(b"iso2");
    match codec {
        VideoCodec::H264 => payload.extend_from_slice(b"avc1"),
        VideoCodec::Hevc => payload.extend_from_slice(b"hvc1"),
        VideoCodec::Av1 => payload.extend_from_slice(b"av01"),
    }
    payload.extend_from_slice(b"mp41");
    make_box(b"ftyp", &payload)
}

fn build_mvhd(duration_ms: u64, next_track_id: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(112);
    p.extend_from_slice(&0u64.to_be_bytes()); // creation_time
    p.extend_from_slice(&0u64.to_be_bytes()); // modification_time
    p.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
    p.extend_from_slice(&duration_ms.to_be_bytes());
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    p.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    p.extend_from_slice(&[0u8; 10]); // reserved
                                     // Unity matrix
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0x4000_0000u32.to_be_bytes());
    p.extend_from_slice(&[0u8; 24]); // pre_defined
    p.extend_from_slice(&next_track_id.to_be_bytes());
    make_full_box(b"mvhd", 1, 0, &p)
}

fn build_tkhd(
    track_id: u32,
    duration_ms: u64,
    width: u32,
    height: u32,
    is_audio: bool,
    enabled: bool,
) -> Vec<u8> {
    let mut p = Vec::with_capacity(96);
    p.extend_from_slice(&0u64.to_be_bytes()); // creation_time
    p.extend_from_slice(&0u64.to_be_bytes()); // modification_time
    p.extend_from_slice(&track_id.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes()); // reserved
    p.extend_from_slice(&duration_ms.to_be_bytes());
    p.extend_from_slice(&[0u8; 8]); // reserved
    p.extend_from_slice(&0u16.to_be_bytes()); // layer
    p.extend_from_slice(&(if is_audio { 1u16 } else { 0u16 }).to_be_bytes()); // alternate_group
    p.extend_from_slice(&(if is_audio { 0x0100u16 } else { 0u16 }).to_be_bytes()); // volume
    p.extend_from_slice(&0u16.to_be_bytes()); // reserved
                                              // Unity matrix
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0x4000_0000u32.to_be_bytes());
    p.extend_from_slice(&(width << 16).to_be_bytes());
    p.extend_from_slice(&(height << 16).to_be_bytes());
    let flags = if enabled { 0x0000_0003 } else { 0x0000_0002 };
    make_full_box(b"tkhd", 1, flags, &p)
}

fn build_mdhd(timescale: u32, duration: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&0u64.to_be_bytes());
    p.extend_from_slice(&0u64.to_be_bytes());
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&0x55C4u16.to_be_bytes()); // 'und'
    p.extend_from_slice(&0u16.to_be_bytes());
    make_full_box(b"mdhd", 1, 0, &p)
}

fn build_hdlr(handler_type: &[u8; 4], name: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(32 + name.len());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(handler_type);
    p.extend_from_slice(&[0u8; 12]);
    p.extend_from_slice(name.as_bytes());
    p.push(0);
    make_full_box(b"hdlr", 0, 0, &p)
}

fn build_vmhd() -> Vec<u8> {
    make_full_box(b"vmhd", 0, 1, &[0u8; 8])
}

fn build_smhd() -> Vec<u8> {
    make_full_box(b"smhd", 0, 0, &[0u8; 4])
}

fn build_dinf() -> Vec<u8> {
    let url = make_full_box(b"url ", 0, 1, &[]);
    let mut dref = Vec::with_capacity(8 + url.len());
    dref.extend_from_slice(&1u32.to_be_bytes());
    dref.extend_from_slice(&url);
    make_box(b"dinf", &make_full_box(b"dref", 0, 0, &dref))
}

fn build_audio_trak(
    track_id: u32,
    duration_ms: u64,
    track: &AudioTrackState,
    is_primary_audio: bool,
) -> Vec<u8> {
    let mut trak = Vec::with_capacity(1024);
    trak.extend_from_slice(&build_tkhd(
        track_id,
        duration_ms,
        0,
        0,
        true,
        is_primary_audio,
    ));

    let mut mdia = Vec::with_capacity(768);
    mdia.extend_from_slice(&build_mdhd(track.config.sample_rate, track.total_duration));
    mdia.extend_from_slice(&build_hdlr(b"soun", &track.config.name));

    let mut minf = Vec::with_capacity(512);
    minf.extend_from_slice(&build_smhd());
    minf.extend_from_slice(&build_dinf());

    let mut stbl = Vec::with_capacity(512);
    stbl.extend_from_slice(&build_audio_stsd(track_id, &track.config));
    stbl.extend_from_slice(&build_stts(&track.samples));
    stbl.extend_from_slice(&build_stsc_one_per_chunk());
    stbl.extend_from_slice(&build_stsz(&track.samples));
    stbl.extend_from_slice(&build_co64(&track.samples));
    minf.extend_from_slice(&make_box(b"stbl", &stbl));

    mdia.extend_from_slice(&make_box(b"minf", &minf));
    trak.extend_from_slice(&make_box(b"mdia", &mdia));
    make_box(b"trak", &trak)
}

fn build_audio_stsd(track_id: u32, cfg: &AudioTrackConfig) -> Vec<u8> {
    let esds = build_esds(track_id as u16, &cfg.audio_specific_config);
    let mut entry = Vec::with_capacity(32 + esds.len());
    entry.extend_from_slice(&[0u8; 6]); // reserved
    entry.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    entry.extend_from_slice(&[0u8; 8]); // reserved
    entry.extend_from_slice(&cfg.channels.to_be_bytes());
    entry.extend_from_slice(&16u16.to_be_bytes()); // sampleSize
    entry.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    entry.extend_from_slice(&0u16.to_be_bytes()); // reserved
    entry.extend_from_slice(&(cfg.sample_rate << 16).to_be_bytes());
    entry.extend_from_slice(&esds);

    let mut stsd = Vec::with_capacity(16 + entry.len());
    stsd.extend_from_slice(&1u32.to_be_bytes());
    stsd.extend_from_slice(&make_box(b"mp4a", &entry));
    make_full_box(b"stsd", 0, 0, &stsd)
}

fn build_esds(es_id: u16, asc: &[u8]) -> Vec<u8> {
    let dec_spec_len = asc.len();
    let dec_cfg_len = 13 + 2 + dec_spec_len;
    let es_len = 3 + 2 + dec_cfg_len + 3;

    let mut p = Vec::with_capacity(es_len + 4);
    p.push(0x03); // ES_DescrTag
    p.push(es_len as u8);
    p.extend_from_slice(&es_id.to_be_bytes()); // ES_ID
    p.push(0x00); // flags

    p.push(0x04); // DecoderConfigDescrTag
    p.push(dec_cfg_len as u8);
    p.push(0x40); // objectTypeIndication = MPEG-4 Audio
    p.push(0x15); // streamType = audio
    p.extend_from_slice(&[0x00, 0x00, 0x00]); // bufferSizeDB
    p.extend_from_slice(&192_000u32.to_be_bytes()); // maxBitrate
    p.extend_from_slice(&192_000u32.to_be_bytes()); // avgBitrate

    p.push(0x05); // DecSpecificInfoTag
    p.push(dec_spec_len as u8);
    p.extend_from_slice(asc);

    p.push(0x06); // SLConfigDescrTag
    p.push(0x01);
    p.push(0x02);
    make_full_box(b"esds", 0, 0, &p)
}

fn build_stts(samples: &[SampleEntry]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        let d = s.duration.max(1);
        if let Some(last) = runs.last_mut() {
            if last.1 == d {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, d));
    }
    let mut p = Vec::with_capacity(4 + runs.len() * 8);
    p.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (count, delta) in runs {
        p.extend_from_slice(&count.to_be_bytes());
        p.extend_from_slice(&delta.to_be_bytes());
    }
    make_full_box(b"stts", 0, 0, &p)
}

fn build_stss(samples: &[SampleEntry]) -> Vec<u8> {
    let sync: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_sync)
        .map(|(i, _)| (i + 1) as u32)
        .collect();
    let mut p = Vec::with_capacity(4 + sync.len() * 4);
    p.extend_from_slice(&(sync.len() as u32).to_be_bytes());
    for idx in sync {
        p.extend_from_slice(&idx.to_be_bytes());
    }
    make_full_box(b"stss", 0, 0, &p)
}

fn build_stsc_one_per_chunk() -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
    p.extend_from_slice(&1u32.to_be_bytes()); // samples_per_chunk
    p.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    make_full_box(b"stsc", 0, 0, &p)
}

fn build_stsz(samples: &[SampleEntry]) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + samples.len() * 4);
    p.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&s.size.to_be_bytes());
    }
    make_full_box(b"stsz", 0, 0, &p)
}

fn build_co64(samples: &[SampleEntry]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + samples.len() * 8);
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&s.offset.to_be_bytes());
    }
    make_full_box(b"co64", 0, 0, &p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ContainerFormat;

    #[test]
    fn mp4_separate_audio_tracks_marks_primary_enabled_and_secondary_inactive() {
        let config = |name: &str| AudioTrackConfig {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: vec![0x11, 0x90],
            name: name.into(),
        };
        let primary = AudioTrackState {
            config: config("System Audio"),
            samples: Vec::new(),
            first_pts_100ns: None,
            emitted_ticks: 0,
            total_duration: 0,
        };
        let secondary = AudioTrackState {
            config: config("Microphone"),
            samples: Vec::new(),
            first_pts_100ns: None,
            emitted_ticks: 0,
            total_duration: 0,
        };

        for (track_id, track, enabled) in [(2, &primary, true), (3, &secondary, false)] {
            let trak = build_audio_trak(track_id, 0, track, enabled);
            let tkhd = trak.windows(4).position(|w| w == b"tkhd").unwrap();
            let flags = (u32::from(trak[tkhd + 5]) << 16)
                | (u32::from(trak[tkhd + 6]) << 8)
                | u32::from(trak[tkhd + 7]);
            assert_eq!(flags, if enabled { 0x000003 } else { 0x000002 });

            let esds = trak.windows(4).position(|w| w == b"esds").unwrap();
            let es_id = u16::from_be_bytes(trak[esds + 10..esds + 12].try_into().unwrap());
            assert_eq!(es_id, track_id as u16);
        }

        let dir = std::env::temp_dir().join("framevault_mp4_track_order_test");
        let path = dir.join("test.mp4");
        std::fs::create_dir_all(&dir).unwrap();
        let muxer = Mp4Muxer::create(
            &path,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::H264,
                width: 16,
                height: 16,
                fps_num: 30,
                fps_den: 1,
                video_codec_config: vec![],
                audio_tracks: vec![primary.config.clone(), secondary.config.clone()],
            },
        )
        .unwrap();
        let moov = muxer.build_moov();
        let esds_positions: Vec<_> = moov
            .windows(4)
            .enumerate()
            .filter_map(|(i, w)| (w == b"esds").then_some(i))
            .collect();
        let (track_3_pos, track_2_pos) = esds_positions
            .iter()
            .map(|&pos| {
                let es_id = u16::from_be_bytes(moov[pos + 10..pos + 12].try_into().unwrap());
                (es_id, pos)
            })
            .fold(
                (None, None),
                |(track_3, track_2), (es_id, pos)| match es_id {
                    3 => (Some(pos), track_2),
                    2 => (track_3, Some(pos)),
                    _ => (track_3, track_2),
                },
            );
        let (track_3_pos, track_2_pos) = (track_3_pos.unwrap(), track_2_pos.unwrap());
        assert!(track_2_pos > track_3_pos);
        drop(muxer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mp4_muxer_writes_valid_structure() {
        let dir = std::env::temp_dir().join("framevault_mp4_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mp4");

        let cfg = MuxConfig {
            format: ContainerFormat::Mp4,
            codec: VideoCodec::H264,
            width: 1280,
            height: 720,
            fps_num: 60,
            fps_den: 1,
            video_codec_config: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x20, 0, 0, 0, 1, 0x68, 0xEE],
            audio_tracks: vec![AudioTrackConfig {
                sample_rate: 48_000,
                channels: 2,
                audio_specific_config: vec![0x11, 0x90],
                name: "System".into(),
            }],
        };

        let mut muxer = Mp4Muxer::create(&path, cfg).unwrap();
        muxer
            .write_video(&VideoPacket {
                data: vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00],
                pts_100ns: 0,
                dts_100ns: 0,
                is_keyframe: true,
            })
            .unwrap();
        muxer
            .write_audio(&AudioPacket {
                track_index: 0,
                data: vec![0xDE, 0xAD, 0xBE, 0xEF],
                pts_100ns: 0,
            })
            .unwrap();
        muxer
            .write_video(&VideoPacket {
                data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x24],
                pts_100ns: 166_667,
                dts_100ns: 166_667,
                is_keyframe: false,
            })
            .unwrap();

        let bytes = Box::new(muxer).finalize().unwrap();
        assert!(bytes > 100);
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(&raw[4..8], b"ftyp");
        assert!(raw.windows(4).any(|w| w == b"moov"));
        assert!(raw.windows(4).any(|w| w == b"avcC"));
        assert!(raw.windows(4).any(|w| w == b"co64"));
        let colr = raw.windows(4).position(|w| w == b"colr").unwrap();
        assert_eq!(&raw[colr + 4..colr + 8], b"nclx");
        assert_eq!(&raw[colr + 8..colr + 14], &[0, 1, 0, 1, 0, 1]);
        assert_eq!(raw[colr + 14], 0); // limited-range flag
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thirty_minute_video_audio_timeline_stays_in_sync() {
        let dir = std::env::temp_dir().join(format!("framevault_mp4_drift_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("timeline.mp4");
        let mut muxer = Mp4Muxer::create(
            &path,
            MuxConfig {
                format: ContainerFormat::Mp4,
                codec: VideoCodec::Av1,
                width: 16,
                height: 16,
                fps_num: 60,
                fps_den: 1,
                video_codec_config: vec![0x81, 0, 0, 0],
                audio_tracks: vec![AudioTrackConfig {
                    sample_rate: 48_000,
                    channels: 2,
                    audio_specific_config: vec![0x11, 0x90],
                    name: "System".into(),
                }],
            },
        )
        .unwrap();
        for i in 0..108_000u64 {
            muxer
                .write_video(&VideoPacket {
                    data: vec![0, 0, 0, 1],
                    pts_100ns: i * 10_000_000 / 60,
                    dts_100ns: i * 10_000_000 / 60,
                    is_keyframe: i == 0,
                })
                .unwrap();
        }
        for i in 0..84_375u64 {
            muxer
                .write_audio(&AudioPacket {
                    track_index: 0,
                    data: vec![0; 4],
                    pts_100ns: i * 1024 * 10_000_000 / 48_000,
                })
                .unwrap();
        }
        let video_ticks = muxer.total_video_duration + u64::from(muxer.default_video_sample_dur);
        let audio_ticks = muxer.audio_tracks[0].total_duration + 1024;
        let video_dur_s = video_ticks as f64 / f64::from(VIDEO_TIMESCALE);
        let audio_dur_s = audio_ticks as f64 / 48_000.0;
        assert!(
            (video_dur_s - audio_dur_s).abs() * 1000.0 <= 5.0,
            "video={video_dur_s:.6}s audio={audio_dur_s:.6}s"
        );
        Box::new(muxer).finalize().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
