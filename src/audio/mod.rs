pub mod aac;
pub mod wasapi;
use crate::audio::aac::MfAacEncoder;

use crate::error::Result;
use crate::performance::QpcClock;
use crate::settings::{AudioSettings, AudioTrackMode};
use crate::storage::{AudioPacket, AudioTrackConfig};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;

fn mixed_frame_pts_100ns(start_pts: u64, frame_idx: u64) -> u64 {
    start_pts + (frame_idx * 10_240_000_000) / u64::from(AUDIO_SAMPLE_RATE)
}

/// Adds two interleaved signed 16-bit stereo buffers with independent gains and saturation.
fn mix_pcm_i16(a: &[u8], b: &[u8], gain_a: f32, gain_b: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(a.len().max(b.len()));
    for i in (0..a.len().max(b.len())).step_by(2) {
        let sample = |buf: &[u8]| {
            if i + 1 < buf.len() {
                i16::from_le_bytes([buf[i], buf[i + 1]]) as f32
            } else {
                0.0
            }
        };
        let mixed = (sample(a) * gain_a + sample(b) * gain_b)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&mixed.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod mixer_tests {
    use super::*;
    #[test]
    fn mixed_pcm_combines_and_clamps_with_gain() {
        let a = [20_000i16, -20_000]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        let b = [20_000i16, -20_000]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        let out = mix_pcm_i16(&a, &b, 1.0, 1.0);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), i16::MIN);
    }

    #[test]
    fn clock_locked_frame_pts_has_exact_1024_sample_spacing() {
        let start_pts = 123_456;
        let last_pts = mixed_frame_pts_100ns(start_pts, 1000);
        let expected_duration = (1000 * 1024 * 10_000_000u64) / u64::from(AUDIO_SAMPLE_RATE);
        assert!(last_pts - start_pts >= expected_duration - 1);
        assert!(last_pts - start_pts <= expected_duration + 1);

        for frame_idx in 0..1000 {
            let delta = mixed_frame_pts_100ns(start_pts, frame_idx + 1)
                - mixed_frame_pts_100ns(start_pts, frame_idx);
            assert!((213_333..=213_334).contains(&delta));
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct AudioLevels {
    pub system_peak: f32,
    pub mic_peak: f32,
}

/// Shared lock-free audio state read by both capture threads and UI.
#[derive(Debug)]
pub struct SharedAudioControls {
    pub sys_enabled: AtomicBool,
    pub mic_enabled: AtomicBool,
    pub sys_volume_pct: AtomicU32,
    pub mic_volume_pct: AtomicU32,
    /// Peak levels stored as f32 bits for lock-free reads.
    sys_peak_bits: AtomicU32,
    mic_peak_bits: AtomicU32,
}

impl SharedAudioControls {
    pub fn from_settings(s: &AudioSettings) -> Arc<Self> {
        Arc::new(Self {
            sys_enabled: AtomicBool::new(s.system_enabled),
            mic_enabled: AtomicBool::new(s.mic_enabled),
            sys_volume_pct: AtomicU32::new(s.system_volume.min(100)),
            mic_volume_pct: AtomicU32::new(s.mic_volume.min(100)),
            sys_peak_bits: AtomicU32::new(0.0f32.to_bits()),
            mic_peak_bits: AtomicU32::new(0.0f32.to_bits()),
        })
    }

    pub fn update(&self, s: &AudioSettings) {
        self.sys_enabled.store(s.system_enabled, Ordering::Relaxed);
        self.mic_enabled.store(s.mic_enabled, Ordering::Relaxed);
        self.sys_volume_pct
            .store(s.system_volume.min(100), Ordering::Relaxed);
        self.mic_volume_pct
            .store(s.mic_volume.min(100), Ordering::Relaxed);
    }

    pub fn set_sys_peak(&self, peak: f32) {
        self.sys_peak_bits
            .store(peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_mic_peak(&self, peak: f32) {
        self.mic_peak_bits
            .store(peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn levels(&self) -> AudioLevels {
        AudioLevels {
            system_peak: f32::from_bits(self.sys_peak_bits.load(Ordering::Relaxed)),
            mic_peak: f32::from_bits(self.mic_peak_bits.load(Ordering::Relaxed)),
        }
    }
}

pub fn enumerate_output_devices() -> Vec<AudioDeviceInfo> {
    wasapi::enumerate_devices(true)
}

pub fn enumerate_input_devices() -> Vec<AudioDeviceInfo> {
    wasapi::enumerate_devices(false)
}

/// Active audio capture session emitting AAC-LC `AudioPacket`s aligned to `clock`.
pub struct AudioSession {
    stop_flag: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub track_configs: Vec<AudioTrackConfig>,
}

impl AudioSession {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        audio_settings: &AudioSettings,
        controls: Arc<SharedAudioControls>,
        include_system: bool,
        include_mic: bool,
        track_mode: AudioTrackMode,
        bitrate_kbps: u32,
        clock: QpcClock,
        packet_tx: crossbeam_channel::Sender<AudioPacket>,
    ) -> Result<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        let mut track_configs = Vec::new();

        // Standard AAC-LC 48 kHz stereo AudioSpecificConfig (0x11, 0x90).
        let asc = vec![0x11, 0x90];

        let want_sys = include_system;
        let want_mic = include_mic;
        if !want_sys && !want_mic {
            return Ok(Self {
                stop_flag,
                threads,
                track_configs,
            });
        }

        match (want_sys, want_mic, track_mode) {
            (true, true, AudioTrackMode::SeparateTracks) => {
                track_configs.push(AudioTrackConfig {
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    audio_specific_config: asc.clone(),
                    name: "System Audio".to_string(),
                });
                track_configs.push(AudioTrackConfig {
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    audio_specific_config: asc,
                    name: "Microphone".to_string(),
                });

                let sys_dev = audio_settings.system_device_id.clone();
                let mic_dev = audio_settings.mic_device_id.clone();
                let sf1 = Arc::clone(&stop_flag);
                let sf2 = Arc::clone(&stop_flag);
                let ctrl1 = Arc::clone(&controls);
                let ctrl2 = Arc::clone(&controls);
                let tx1 = packet_tx.clone();
                let tx2 = packet_tx;

                threads.push(thread::Builder::new().name("fv-audio-sys".into()).spawn(
                    move || {
                        wasapi::run_capture_track(
                            true,
                            sys_dev,
                            0,
                            bitrate_kbps,
                            ctrl1,
                            clock,
                            sf1,
                            tx1,
                        );
                    },
                )?);
                threads.push(thread::Builder::new().name("fv-audio-mic".into()).spawn(
                    move || {
                        wasapi::run_capture_track(
                            false,
                            mic_dev,
                            1,
                            bitrate_kbps,
                            ctrl2,
                            clock,
                            sf2,
                            tx2,
                        );
                    },
                )?);
            }
            (true, true, AudioTrackMode::SingleMixed) => {
                track_configs.push(AudioTrackConfig {
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    audio_specific_config: asc,
                    name: "System + Mic (Mixed)".to_string(),
                });
                let sys_dev = audio_settings.system_device_id.clone();
                let mic_dev = audio_settings.mic_device_id.clone();
                let (sys_tx, sys_rx) = crossbeam_channel::bounded(64);
                let (mic_tx, mic_rx) = crossbeam_channel::bounded(64);
                let sf = Arc::clone(&stop_flag);
                let ctrl = Arc::clone(&controls);
                threads.push(
                    thread::Builder::new()
                        .name("fv-audio-mix-sys".into())
                        .spawn(move || {
                            wasapi::run_capture_pcm_track(true, sys_dev, ctrl, clock, sf, sys_tx)
                        })?,
                );
                let sf = Arc::clone(&stop_flag);
                let ctrl = Arc::clone(&controls);
                threads.push(
                    thread::Builder::new()
                        .name("fv-audio-mix-mic".into())
                        .spawn(move || {
                            wasapi::run_capture_pcm_track(false, mic_dev, ctrl, clock, sf, mic_tx)
                        })?,
                );
                let sf = Arc::clone(&stop_flag);
                threads.push(thread::Builder::new().name("fv-audio-mixer".into()).spawn(
                    move || {
                        const MIX_CHUNK_BYTES: usize = 4096;
                        const MIX_BUF_CAP: usize = MIX_CHUNK_BYTES * 4;
                        let com_initialized =
                            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                        if !com_initialized {
                            return;
                        }
                        let Ok(encoder) =
                            MfAacEncoder::new(AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, bitrate_kbps)
                        else {
                            unsafe { CoUninitialize() };
                            return;
                        };
                        let mut sys_buf: Vec<u8> = Vec::with_capacity(MIX_BUF_CAP * 2);
                        let mut mic_buf: Vec<u8> = Vec::with_capacity(MIX_BUF_CAP * 2);
                        let mut start_pts = clock.elapsed_100ns();
                        let mut emitted_frames: u64 = 0;
                        while !sf.load(Ordering::Relaxed) {
                            while let Ok(chunk) = sys_rx.try_recv() {
                                sys_buf.extend_from_slice(&chunk.data);
                            }
                            while let Ok(chunk) = mic_rx.try_recv() {
                                mic_buf.extend_from_slice(&chunk.data);
                            }
                            for buf in [&mut sys_buf, &mut mic_buf] {
                                if buf.len() > MIX_BUF_CAP {
                                    let excess = buf.len() - MIX_BUF_CAP;
                                    let drop_bytes = ((excess + 3) / 4 * 4).min(buf.len());
                                    buf.drain(..drop_bytes);
                                }
                            }

                            let mut next_pts = mixed_frame_pts_100ns(start_pts, emitted_frames);
                            let now = clock.elapsed_100ns();
                            if now < next_pts {
                                let wait_us = ((next_pts - now) / 10).min(5_000);
                                thread::sleep(std::time::Duration::from_micros(wait_us.max(500)));
                                continue;
                            }
                            if now.saturating_sub(next_pts) > 2_000_000 {
                                start_pts = now;
                                emitted_frames = 0;
                                next_pts = now;
                            }

                            let sys = if sys_buf.len() >= MIX_CHUNK_BYTES {
                                sys_buf.drain(..MIX_CHUNK_BYTES).collect::<Vec<_>>()
                            } else {
                                sys_buf.clear();
                                vec![0u8; MIX_CHUNK_BYTES]
                            };
                            let mic = if mic_buf.len() >= MIX_CHUNK_BYTES {
                                mic_buf.drain(..MIX_CHUNK_BYTES).collect::<Vec<_>>()
                            } else {
                                mic_buf.clear();
                                vec![0u8; MIX_CHUNK_BYTES]
                            };
                            let mixed = mix_pcm_i16(&sys, &mic, 1.0, 1.0);
                            if let Ok(aus) = encoder.encode_pcm_i16(&mixed, next_pts) {
                                for (data, pts_100ns) in aus {
                                    let _ = packet_tx.try_send(AudioPacket {
                                        track_index: 0,
                                        data,
                                        pts_100ns,
                                    });
                                }
                            }
                            emitted_frames += 1;
                        }
                        // Keep channels drained while capture observes stop, then capture threads exit and drop senders.
                        drop(sys_rx);
                        drop(mic_rx);
                        unsafe { CoUninitialize() };
                    },
                )?);
            }
            (true, false, _) => {
                track_configs.push(AudioTrackConfig {
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    audio_specific_config: asc,
                    name: "System Audio".to_string(),
                });
                let sys_dev = audio_settings.system_device_id.clone();
                let sf = Arc::clone(&stop_flag);
                let ctrl = Arc::clone(&controls);
                threads.push(thread::Builder::new().name("fv-audio-sys".into()).spawn(
                    move || {
                        wasapi::run_capture_track(
                            true,
                            sys_dev,
                            0,
                            bitrate_kbps,
                            ctrl,
                            clock,
                            sf,
                            packet_tx,
                        );
                    },
                )?);
            }
            (false, true, _) => {
                track_configs.push(AudioTrackConfig {
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    audio_specific_config: asc,
                    name: "Microphone".to_string(),
                });
                let mic_dev = audio_settings.mic_device_id.clone();
                let sf = Arc::clone(&stop_flag);
                let ctrl = Arc::clone(&controls);
                threads.push(thread::Builder::new().name("fv-audio-mic".into()).spawn(
                    move || {
                        wasapi::run_capture_track(
                            false,
                            mic_dev,
                            0,
                            bitrate_kbps,
                            ctrl,
                            clock,
                            sf,
                            packet_tx,
                        );
                    },
                )?);
            }
            (false, false, _) => {}
        }

        Ok(Self {
            stop_flag,
            threads,
            track_configs,
        })
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}
