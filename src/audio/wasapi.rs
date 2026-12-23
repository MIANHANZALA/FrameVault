use crate::audio::aac::MfAacEncoder;
use crate::audio::{AudioDeviceInfo, SharedAudioControls, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::performance::QpcClock;
use crate::storage::AudioPacket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eMultimedia, eRender, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE,
    WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleFormat {
    Float32,
    Int8,
    Int16,
    Int24,
    Int32,
}
/// Exact 1024-frame stereo 16-bit PCM chunk size required by AAC-LC (1024 * 2ch * 2bytes).
const AAC_PCM_CHUNK_BYTES: usize = 4096;

/// PKEY_Device_FriendlyName
const PKEY_DEVICE_FRIENDLY_NAME: windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY =
    windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0),
        pid: 14,
    };

pub fn enumerate_devices(is_render: bool) -> Vec<AudioDeviceInfo> {
    let mut result = Vec::new();
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            if com_ok {
                CoUninitialize();
            }
            return result;
        };

        let flow = if is_render { eRender } else { eCapture };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eMultimedia)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
            .ok()
            .and_then(|d| get_device_id(&d));

        if let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
            let count = collection.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(dev) = collection.Item(i) {
                    let id = get_device_id(&dev).unwrap_or_default();
                    let name = get_device_name(&dev).unwrap_or_else(|| "Audio Device".into());
                    let is_default = default_id.as_deref() == Some(id.as_str());
                    result.push(AudioDeviceInfo {
                        id,
                        name,
                        is_default,
                    });
                }
            }
        }
        if com_ok {
            CoUninitialize();
        }
    }
    result
}

unsafe fn get_device_id(dev: &IMMDevice) -> Option<String> {
    let raw = dev.GetId().ok()?;
    let s = raw.to_string().ok();
    CoTaskMemFree(Some(raw.0 as *const _));
    s
}

unsafe fn get_device_name(dev: &IMMDevice) -> Option<String> {
    let store = dev.OpenPropertyStore(STGM_READ).ok()?;
    let prop = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok()?;
    let pwstr = PropVariantToStringAlloc(&prop).ok()?;
    let name = pwstr.to_string().ok();
    CoTaskMemFree(Some(pwstr.0 as *const _));
    name
}

#[allow(clippy::too_many_arguments)]
pub fn run_capture_track(
    is_loopback: bool,
    device_id: String,
    track_index: usize,
    bitrate_kbps: u32,
    controls: Arc<SharedAudioControls>,
    clock: QpcClock,
    stop_flag: Arc<AtomicBool>,
    packet_tx: crossbeam_channel::Sender<AudioPacket>,
) {
    run_capture_impl(
        is_loopback,
        device_id,
        track_index,
        bitrate_kbps,
        controls,
        clock,
        stop_flag,
        packet_tx,
        None,
    );
}

#[derive(Debug, Clone)]
pub struct PcmChunk {
    pub pts_100ns: u64,
    pub data: Vec<u8>,
}

pub fn run_capture_pcm_track(
    is_loopback: bool,
    device_id: String,
    controls: Arc<SharedAudioControls>,
    clock: QpcClock,
    stop_flag: Arc<AtomicBool>,
    pcm_tx: crossbeam_channel::Sender<PcmChunk>,
) {
    run_capture_impl(
        is_loopback,
        device_id,
        0,
        0,
        controls,
        clock,
        stop_flag,
        crossbeam_channel::bounded(1).0,
        Some(pcm_tx),
    );
}

#[allow(clippy::too_many_arguments)]
fn run_capture_impl(
    is_loopback: bool,
    device_id: String,
    track_index: usize,
    bitrate_kbps: u32,
    controls: Arc<SharedAudioControls>,
    clock: QpcClock,
    stop_flag: Arc<AtomicBool>,
    packet_tx: crossbeam_channel::Sender<AudioPacket>,
    pcm_tx: Option<crossbeam_channel::Sender<PcmChunk>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let encoder = if pcm_tx.is_some() {
        None
    } else {
        match MfAacEncoder::new(AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, bitrate_kbps) {
            Ok(e) => Some(e),
            Err(err) => {
                warn!(track = track_index, "AAC encoder init failed: {err}");
                None
            }
        }
    };

    let mut pcm_scratch: Vec<u8> = Vec::with_capacity(16_384);
    let mut pcm_accum: Vec<u8> = Vec::with_capacity(16_384);
    let mut accum_start_pts: Option<u64> = None;

    while !stop_flag.load(Ordering::Relaxed) {
        let res = capture_loop_once(
            is_loopback,
            &device_id,
            track_index,
            encoder.as_ref(),
            &controls,
            clock,
            &stop_flag,
            &packet_tx,
            &mut pcm_scratch,
            &mut pcm_accum,
            &mut accum_start_pts,
            pcm_tx.as_ref(),
        );
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if let Err(msg) = res {
            debug!(
                track = track_index,
                is_loopback, "WASAPI reinit needed: {msg}"
            );
            if is_loopback {
                controls.set_sys_peak(0.0);
            } else {
                controls.set_mic_peak(0.0);
            }
            std::thread::sleep(Duration::from_millis(350));
        }
    }

    if is_loopback {
        controls.set_sys_peak(0.0);
    } else {
        controls.set_mic_peak(0.0);
    }
    unsafe {
        CoUninitialize();
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_loop_once(
    is_loopback: bool,
    device_id: &str,
    track_index: usize,
    encoder: Option<&MfAacEncoder>,
    controls: &Arc<SharedAudioControls>,
    clock: QpcClock,
    stop_flag: &Arc<AtomicBool>,
    packet_tx: &crossbeam_channel::Sender<AudioPacket>,
    pcm_scratch: &mut Vec<u8>,
    pcm_accum: &mut Vec<u8>,
    accum_start_pts: &mut Option<u64>,
    pcm_tx: Option<&crossbeam_channel::Sender<PcmChunk>>,
) -> std::result::Result<(), String> {
    pcm_accum.clear();
    *accum_start_pts = None;
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;

        let flow = if is_loopback { eRender } else { eCapture };
        let use_default = device_id.trim().is_empty();
        let device: IMMDevice = if use_default {
            enumerator
                .GetDefaultAudioEndpoint(flow, eMultimedia)
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
                .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?
        } else {
            let h = HSTRING::from(device_id);
            enumerator
                .GetDevice(&h)
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eMultimedia))
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
                .map_err(|e| format!("GetDevice: {e}"))?
        };

        let active_id = get_device_id(&device).unwrap_or_default();
        let active_name = get_device_name(&device).unwrap_or_else(|| "Audio Device".into());

        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate IAudioClient: {e}"))?;

        let mix_fmt_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("GetMixFormat: {e}"))?;
        let mix_fmt = *mix_fmt_ptr;
        let format_tag = mix_fmt.wFormatTag;
        let sample_format = sample_format(&mix_fmt, mix_fmt_ptr);
        let bits_per_sample = mix_fmt.wBitsPerSample;
        let src_channels = mix_fmt.nChannels.max(1) as usize;
        let src_rate = mix_fmt.nSamplesPerSec.max(1);
        let block_align = mix_fmt.nBlockAlign.max(1) as usize;
        info!(endpoint = %active_name, is_loopback, wFormatTag = format_tag, nChannels = src_channels, nSamplesPerSec = src_rate, wBitsPerSample = bits_per_sample, ?sample_format, "Opened WASAPI endpoint");

        // Loopback capture MUST NOT require AUDCLNT_STREAMFLAGS_EVENTCALLBACK on many Windows
        // headphone/USB drivers (Initialize fails or never signals events). Use a lightweight
        // 10 ms drain loop for loopback; prefer event callback for microphone with fallback.
        let buffer_duration_100ns = 1_000_000i64; // 100 ms shared-mode buffer
        let mut use_event = !is_loopback;
        let init_flags = if is_loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        };

        if let Err(e) = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            init_flags,
            buffer_duration_100ns,
            0,
            mix_fmt_ptr,
            None,
        ) {
            if !is_loopback {
                // Retry microphone without event callback if the driver rejected it.
                use_event = false;
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        0,
                        buffer_duration_100ns,
                        0,
                        mix_fmt_ptr,
                        None,
                    )
                    .map_err(|e2| {
                        CoTaskMemFree(Some(mix_fmt_ptr as *const _));
                        format!("IAudioClient::Initialize fallback failed: {e2}")
                    })?;
            } else {
                CoTaskMemFree(Some(mix_fmt_ptr as *const _));
                return Err(format!("IAudioClient::Initialize loopback failed: {e}"));
            }
        }
        CoTaskMemFree(Some(mix_fmt_ptr as *const _));

        let event = if use_event {
            let ev = CreateEventW(None, false, false, PCWSTR::null())
                .map_err(|e| format!("CreateEventW: {e}"))?;
            if let Err(e) = client.SetEventHandle(ev) {
                let _ = CloseHandle(ev);
                return Err(format!("SetEventHandle: {e}"));
            }
            Some(ev)
        } else {
            None
        };

        let capture: IAudioCaptureClient = match client.GetService() {
            Ok(c) => c,
            Err(e) => {
                if let Some(ev) = event {
                    let _ = CloseHandle(ev);
                }
                return Err(format!("GetService IAudioCaptureClient: {e}"));
            }
        };

        if let Err(e) = client.Start() {
            if let Some(ev) = event {
                let _ = CloseHandle(ev);
            }
            return Err(format!("IAudioClient::Start: {e}"));
        }

        let mut last_default_check = Instant::now();
        let loop_res = (|| -> std::result::Result<(), String> {
            while !stop_flag.load(Ordering::Relaxed) {
                if let Some(ev) = event {
                    let wait = WaitForSingleObject(ev, 25);
                    if wait != WAIT_OBJECT_0 {
                        continue;
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }

                // Periodically detect headphone/default-device switches.
                if use_default && last_default_check.elapsed() >= Duration::from_secs(2) {
                    last_default_check = Instant::now();
                    if let Ok(cur_dev) = enumerator
                        .GetDefaultAudioEndpoint(flow, eMultimedia)
                        .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
                    {
                        if let Some(cur_id) = get_device_id(&cur_dev) {
                            if !cur_id.is_empty() && cur_id != active_id {
                                return Err("Default audio endpoint changed".into());
                            }
                        }
                    }
                }

                let mut drained_any = false;
                loop {
                    let next_frames = capture
                        .GetNextPacketSize()
                        .map_err(|e| format!("GetNextPacketSize: {e}"))?;
                    if next_frames == 0 {
                        break;
                    }
                    drained_any = true;

                    let mut data_ptr = std::ptr::null_mut();
                    let mut frames_available = 0u32;
                    let mut buf_flags = 0u32;
                    capture
                        .GetBuffer(
                            &mut data_ptr,
                            &mut frames_available,
                            &mut buf_flags,
                            None,
                            None,
                        )
                        .map_err(|e| format!("GetBuffer: {e}"))?;

                    let enabled = if is_loopback {
                        controls.sys_enabled.load(Ordering::Relaxed)
                    } else {
                        controls.mic_enabled.load(Ordering::Relaxed)
                    };
                    let vol_pct = if is_loopback {
                        controls.sys_volume_pct.load(Ordering::Relaxed)
                    } else {
                        controls.mic_volume_pct.load(Ordering::Relaxed)
                    };
                    let gain = if enabled { vol_pct as f32 / 100.0 } else { 0.0 };

                    let silent = (buf_flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                    let pts_100ns = clock.elapsed_100ns();
                    pcm_scratch.clear();
                    let mut peak = 0.0f32;

                    if frames_available > 0 {
                        let byte_len = frames_available as usize * block_align;
                        let src_bytes = if !silent && !data_ptr.is_null() {
                            std::slice::from_raw_parts(data_ptr, byte_len)
                        } else {
                            &[]
                        };

                        convert_to_48k_stereo_i16(
                            src_bytes,
                            frames_available as usize,
                            src_channels,
                            src_rate,
                            sample_format,
                            bits_per_sample,
                            gain,
                            pcm_scratch,
                            &mut peak,
                        );
                    }

                    let _ = capture.ReleaseBuffer(frames_available);

                    if is_loopback {
                        controls.set_sys_peak(peak);
                    } else {
                        controls.set_mic_peak(peak);
                    }

                    if !pcm_scratch.is_empty() {
                        if accum_start_pts.is_none() {
                            *accum_start_pts = Some(pts_100ns);
                        } else if pts_100ns.saturating_sub(accum_start_pts.unwrap_or(pts_100ns))
                            > 2_000_000
                        {
                            *accum_start_pts = Some(pts_100ns);
                            pcm_accum.clear();
                        }
                        pcm_accum.extend_from_slice(pcm_scratch);
                        flush_pcm_or_aac(
                            encoder,
                            pcm_tx,
                            track_index,
                            pcm_accum,
                            accum_start_pts,
                            packet_tx,
                            pts_100ns,
                        );
                    }
                }

                // For loopback, Windows sends NO packets when nothing is playing on the endpoint.
                // Emit continuous silence chunks aligned to the QPC clock so MP4/MKV audio stays in sync.
                if is_loopback && !drained_any && (encoder.is_some() || pcm_tx.is_some()) {
                    let now = clock.elapsed_100ns();
                    let chunks = resync_loopback_pacer(accum_start_pts, now);
                    if chunks == 0 {
                        pcm_accum.clear();
                    }
                    for _ in 0..chunks {
                        pcm_accum.resize(pcm_accum.len() + AAC_PCM_CHUNK_BYTES, 0);
                        flush_pcm_or_aac(
                            encoder,
                            pcm_tx,
                            track_index,
                            pcm_accum,
                            accum_start_pts,
                            packet_tx,
                            now,
                        );
                    }
                }
            }
            Ok(())
        })();

        let _ = client.Stop();
        if let Some(ev) = event {
            let _ = CloseHandle(ev);
        }
        loop_res
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_pcm_or_aac(
    encoder: Option<&MfAacEncoder>,
    pcm_tx: Option<&crossbeam_channel::Sender<PcmChunk>>,
    track_index: usize,
    pcm_accum: &mut Vec<u8>,
    accum_start_pts: &mut Option<u64>,
    packet_tx: &crossbeam_channel::Sender<AudioPacket>,
    fallback_pts: u64,
) {
    if let Some(tx) = pcm_tx {
        while pcm_accum.len() >= AAC_PCM_CHUNK_BYTES {
            let ts = accum_start_pts.unwrap_or(fallback_pts);
            let _ = tx.try_send(PcmChunk {
                pts_100ns: ts,
                data: pcm_accum[..AAC_PCM_CHUNK_BYTES].to_vec(),
            });
            pcm_accum.drain(..AAC_PCM_CHUNK_BYTES);
            *accum_start_pts = Some(ts + 213_333);
        }
    } else {
        flush_aac_chunks(encoder, track_index, pcm_accum, accum_start_pts, packet_tx);
    }
}

fn flush_aac_chunks(
    encoder: Option<&MfAacEncoder>,
    track_index: usize,
    pcm_accum: &mut Vec<u8>,
    accum_start_pts: &mut Option<u64>,
    packet_tx: &crossbeam_channel::Sender<AudioPacket>,
) {
    let Some(enc) = encoder else {
        pcm_accum.clear();
        return;
    };
    while pcm_accum.len() >= AAC_PCM_CHUNK_BYTES {
        let ts = accum_start_pts.unwrap_or(0);
        if let Ok(aus) = enc.encode_pcm_i16(&pcm_accum[..AAC_PCM_CHUNK_BYTES], ts) {
            for (data, out_ts) in aus {
                let _ = packet_tx.try_send(AudioPacket {
                    track_index,
                    data,
                    pts_100ns: out_ts,
                });
            }
        }
        pcm_accum.drain(..AAC_PCM_CHUNK_BYTES);
        // 1024 samples at 48 kHz = 213,333.33 ticks (100 ns units).
        *accum_start_pts = Some(ts + 213_333);
    }
}

fn resync_loopback_pacer(accum_start_pts: &mut Option<u64>, now: u64) -> usize {
    if let Some(last) = *accum_start_pts {
        if now.saturating_sub(last) > 2_000_000 {
            *accum_start_pts = Some(now);
            return 0;
        }
        return (now.saturating_sub(last) / 213_333).min(8) as usize;
    }
    *accum_start_pts = Some(now);
    0
}

unsafe fn sample_format(fmt: &WAVEFORMATEX, ptr: *const WAVEFORMATEX) -> SampleFormat {
    let tag = if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
        let ext_subformat_ptr = (ptr as *const u8).add(std::mem::size_of::<WAVEFORMATEX>() + 6);
        let raw = std::slice::from_raw_parts(ext_subformat_ptr, 16);
        let float = windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00AA00389B71);
        let pcm = windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00AA00389B71);
        if raw == std::slice::from_raw_parts(&float as *const _ as *const u8, 16) {
            WAVE_FORMAT_IEEE_FLOAT
        } else if raw == std::slice::from_raw_parts(&pcm as *const _ as *const u8, 16) {
            WAVE_FORMAT_PCM as u16
        } else {
            fmt.wFormatTag
        }
    } else {
        fmt.wFormatTag
    };
    if tag == WAVE_FORMAT_IEEE_FLOAT {
        SampleFormat::Float32
    } else {
        match fmt.wBitsPerSample {
            8 => SampleFormat::Int8,
            16 => SampleFormat::Int16,
            24 => SampleFormat::Int24,
            _ => SampleFormat::Int32,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn convert_to_48k_stereo_i16(
    src: &[u8],
    frames: usize,
    src_ch: usize,
    src_rate: u32,
    sample_format: SampleFormat,
    bits_per_sample: u16,
    gain: f32,
    out: &mut Vec<u8>,
    peak: &mut f32,
) {
    if frames == 0 {
        return;
    }
    let out_frames = if src_rate == AUDIO_SAMPLE_RATE {
        frames
    } else {
        ((frames as u64 * u64::from(AUDIO_SAMPLE_RATE)) / u64::from(src_rate.max(1))) as usize
    };
    if src.is_empty() || gain <= 0.0001 {
        out.resize(out_frames * 4, 0);
        return;
    }
    out.reserve(out_frames * 4);

    let step = f64::from(src_rate) / f64::from(AUDIO_SAMPLE_RATE);
    for i in 0..out_frames {
        let pos = i as f64 * step;
        let idx = (pos.floor() as usize).min(frames - 1);
        let idx2 = (idx + 1).min(frames - 1);
        let frac = (pos - pos.floor()) as f32;
        let (l0, r0) = read_stereo_sample(src, idx, src_ch, sample_format, bits_per_sample);
        let (l1, r1) = read_stereo_sample(src, idx2, src_ch, sample_format, bits_per_sample);
        let (l, r) = (l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac);
        let sl = (l * gain).clamp(-1.0, 1.0);
        let sr = (r * gain).clamp(-1.0, 1.0);
        let p = sl.abs().max(sr.abs());
        if p > *peak {
            *peak = p;
        }
        let il = (sl * 32767.0) as i16;
        let ir = (sr * 32767.0) as i16;
        out.extend_from_slice(&il.to_le_bytes());
        out.extend_from_slice(&ir.to_le_bytes());
    }
}

#[inline]
fn read_stereo_sample(
    src: &[u8],
    frame_idx: usize,
    ch: usize,
    sample_format: SampleFormat,
    bits: u16,
) -> (f32, f32) {
    let bps = if sample_format == SampleFormat::Float32 {
        4
    } else {
        usize::from(bits.div_ceil(8)).clamp(1, 4)
    };
    let base = frame_idx * ch * bps;
    let mut c = [0.0f32; 8];
    for (i, v) in c.iter_mut().enumerate().take(ch.min(8)) {
        let at = base + i * bps;
        if at + bps > src.len() {
            break;
        }
        *v = if sample_format == SampleFormat::Float32 {
            f32::from_le_bytes(src[at..at + 4].try_into().unwrap())
        } else {
            read_pcm_sample(&src[at..at + bps], bits)
        };
    }
    if ch == 1 {
        return (c[0], c[0]);
    }
    if ch <= 2 {
        return (c[0], c[1]);
    }
    const K: f32 = 0.70710677;
    let l = c[0] + c[2] * K + c[4] * K + c[6] * K;
    let r = c[1] + c[2] * K + c[5] * K + c[7] * K;
    (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
}

#[inline]
fn read_pcm_sample(bytes: &[u8], bits: u16) -> f32 {
    match bits {
        8 => (bytes[0] as f32 - 128.0) / 128.0,
        16 if bytes.len() >= 2 => i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32768.0,
        24 if bytes.len() >= 3 => {
            let sign = if bytes[2] & 0x80 != 0 { 0xff } else { 0 };
            let value = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], sign]);
            value as f32 / 8_388_608.0
        }
        32 if bytes.len() >= 4 => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_format_detects_pcm_float_and_extensible() {
        unsafe {
            let mut base = [0u8; 18];
            let mut fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                nChannels: 2,
                nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 384_000,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            assert_eq!(
                sample_format(&fmt, base.as_ptr().cast()),
                SampleFormat::Float32
            );
            fmt.wFormatTag = WAVE_FORMAT_PCM as u16;
            fmt.wBitsPerSample = 16;
            assert_eq!(
                sample_format(&fmt, base.as_ptr().cast()),
                SampleFormat::Int16
            );
            fmt.wBitsPerSample = 24;
            assert_eq!(
                sample_format(&fmt, base.as_ptr().cast()),
                SampleFormat::Int24
            );
            fmt.wBitsPerSample = 32;
            assert_eq!(
                sample_format(&fmt, base.as_ptr().cast()),
                SampleFormat::Int32
            );
            let mut ext = [0u8; 40];
            let f = windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00AA00389B71);
            let p = windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00AA00389B71);
            for (guid, expected) in [(f, SampleFormat::Float32), (p, SampleFormat::Int16)] {
                fmt.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
                fmt.wBitsPerSample = 16;
                fmt.cbSize = 22;
                std::ptr::copy_nonoverlapping(
                    (&fmt as *const WAVEFORMATEX).cast::<u8>(),
                    ext.as_mut_ptr(),
                    18,
                );
                std::ptr::copy_nonoverlapping(
                    (&guid as *const windows::core::GUID).cast::<u8>(),
                    ext.as_mut_ptr().add(24),
                    16,
                );
                assert_eq!(sample_format(&fmt, ext.as_ptr().cast()), expected);
            }
            base[0] = 1;
        }
    }
    #[test]
    fn loopback_pacer_resyncs_after_long_gap() {
        let mut pts = Some(100);
        assert_eq!(resync_loopback_pacer(&mut pts, 2_000_101), 0);
        assert_eq!(pts, Some(2_000_101));
        assert_eq!(resync_loopback_pacer(&mut pts, 2_000_101 + 1_999_999), 8);
    }
    #[test]
    fn pcm_sample_variants_decode() {
        assert!((read_pcm_sample(&[0, 0, 0], 24)).abs() < 0.001);
        assert_eq!(read_pcm_sample(&[0, 0], 16), 0.0);
        assert_eq!(read_pcm_sample(&[0, 0, 0, 0], 32), 0.0);
    }
    #[test]
    fn multichannel_downmix_includes_center_and_surround() {
        let v: Vec<u8> = [0.0f32, 0.0, 0.5, 0.0, 0.5, 0.5, 0.0, 0.0]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let (l, r) = read_stereo_sample(&v, 0, 6, SampleFormat::Float32, 32);
        assert!(l > 0.7 && r > 0.3);
        let (l7, r7) = read_stereo_sample(&v, 0, 8, SampleFormat::Float32, 32);
        assert!(l7 >= l && r7 >= r);
    }
    #[test]
    fn linear_resampling_runs_at_both_rates() {
        for rate in [44_100, 96_000] {
            let n = rate as usize / 100;
            let mut input = Vec::new();
            for i in 0..n {
                let x = (i as f32 / n as f32) * 0.8;
                input.extend(x.to_le_bytes());
                input.extend(x.to_le_bytes());
            }
            let mut out = Vec::new();
            let mut peak = 0.0;
            convert_to_48k_stereo_i16(
                &input,
                n,
                2,
                rate,
                SampleFormat::Float32,
                32,
                1.0,
                &mut out,
                &mut peak,
            );
            assert_eq!(out.len(), 480 * 4);
            assert!(peak > 0.7);
        }
    }
}
