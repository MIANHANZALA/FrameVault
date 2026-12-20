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
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let encoder = match MfAacEncoder::new(AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, bitrate_kbps) {
        Ok(e) => Some(e),
        Err(err) => {
            warn!(track = track_index, "AAC encoder init failed: {err}");
            None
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
) -> std::result::Result<(), String> {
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
        info!(is_loopback, device = %active_name, "Opened WASAPI endpoint");

        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate IAudioClient: {e}"))?;

        let mix_fmt_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("GetMixFormat: {e}"))?;
        let mix_fmt = *mix_fmt_ptr;
        let is_float = is_ieee_float(&mix_fmt, mix_fmt_ptr);
        let src_channels = mix_fmt.nChannels.max(1) as usize;
        let src_rate = mix_fmt.nSamplesPerSec.max(1);
        let block_align = mix_fmt.nBlockAlign.max(1) as usize;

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
                            is_float,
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
                        }
                        pcm_accum.extend_from_slice(pcm_scratch);
                        flush_aac_chunks(
                            encoder,
                            track_index,
                            pcm_accum,
                            accum_start_pts,
                            packet_tx,
                        );
                    }
                }

                // For loopback, Windows sends NO packets when nothing is playing on the endpoint.
                // Emit continuous silence chunks aligned to the QPC clock so MP4/MKV audio stays in sync.
                if is_loopback && !drained_any && encoder.is_some() {
                    if let Some(last_ts) = *accum_start_pts {
                        let now = clock.elapsed_100ns();
                        if now.saturating_sub(last_ts) >= 213_333 {
                            pcm_accum.resize(pcm_accum.len() + AAC_PCM_CHUNK_BYTES, 0);
                            flush_aac_chunks(
                                encoder,
                                track_index,
                                pcm_accum,
                                accum_start_pts,
                                packet_tx,
                            );
                        }
                    } else {
                        *accum_start_pts = Some(clock.elapsed_100ns());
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

unsafe fn is_ieee_float(fmt: &WAVEFORMATEX, ptr: *const WAVEFORMATEX) -> bool {
    if fmt.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
        return true;
    }
    if fmt.wFormatTag == WAVE_FORMAT_PCM as u16 {
        return false;
    }
    if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
        let ext_subformat_ptr = (ptr as *const u8).add(std::mem::size_of::<WAVEFORMATEX>() + 6);
        let guid_bytes = std::slice::from_raw_parts(ext_subformat_ptr, 16);
        return guid_bytes[0] == 0x03 && guid_bytes[1] == 0x00 && guid_bytes[2] == 0x00;
    }
    fmt.wBitsPerSample == 32
}

#[allow(clippy::too_many_arguments)]
fn convert_to_48k_stereo_i16(
    src: &[u8],
    frames: usize,
    src_ch: usize,
    src_rate: u32,
    is_float: bool,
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

    let step = (frames as f64) / (out_frames.max(1) as f64);
    for i in 0..out_frames {
        let src_idx = ((i as f64) * step).floor() as usize;
        let idx = src_idx.min(frames - 1);
        let (l, r) = read_stereo_sample(src, idx, src_ch, is_float);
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
fn read_stereo_sample(src: &[u8], frame_idx: usize, ch: usize, is_float: bool) -> (f32, f32) {
    if is_float {
        let stride = ch * 4;
        let base = frame_idx * stride;
        if base + 4 > src.len() {
            return (0.0, 0.0);
        }
        let l = f32::from_le_bytes([src[base], src[base + 1], src[base + 2], src[base + 3]]);
        let r = if ch >= 2 && base + 8 <= src.len() {
            f32::from_le_bytes([src[base + 4], src[base + 5], src[base + 6], src[base + 7]])
        } else {
            l
        };
        (l, r)
    } else {
        let stride = ch * 2;
        let base = frame_idx * stride;
        if base + 2 > src.len() {
            return (0.0, 0.0);
        }
        let l = i16::from_le_bytes([src[base], src[base + 1]]) as f32 / 32768.0;
        let r = if ch >= 2 && base + 4 <= src.len() {
            i16::from_le_bytes([src[base + 2], src[base + 3]]) as f32 / 32768.0
        } else {
            l
        };
        (l, r)
    }
}
