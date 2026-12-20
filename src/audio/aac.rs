use crate::error::{FrameVaultError, Result};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFTransform, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Audio, MFShutdown, MFStartup, MFSTARTUP_NOSOCKET,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// CLSID_AACMFTEncoder ({93AF0C51-2275-45d2-A35B-F2BA21CAED00})
const CLSID_AAC_MFT_ENCODER: GUID = GUID::from_u128(0x93AF0C51_2275_45D2_A35B_F2BA21CAED00);

/// Hardware-light Windows Media Foundation AAC-LC encoder (48 kHz stereo 16-bit PCM -> raw AAC-LC).
pub struct MfAacEncoder {
    mft: Option<IMFTransform>,
    provides_samples: bool,
    output_buffer_size: u32,
}

impl MfAacEncoder {
    pub fn new(sample_rate: u32, channels: u16, bitrate_kbps: u32) -> Result<Self> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| FrameVaultError::AudioEncoder(format!("MFStartup failed: {e}")))?;

            let mft: IMFTransform = CoCreateInstance(
                &CLSID_AAC_MFT_ENCODER,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .map_err(|e| {
                FrameVaultError::AudioEncoder(format!("Failed to create AAC MFT encoder: {e}"))
            })?;

            // Input: 16-bit PCM
            let in_type = MFCreateMediaType()
                .map_err(|e| FrameVaultError::AudioEncoder(format!("MFCreateMediaType: {e}")))?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))?;
            mft.SetInputType(0, &in_type, 0).map_err(|e| {
                FrameVaultError::AudioEncoder(format!("AAC MFT SetInputType failed: {e}"))
            })?;

            // Output: raw AAC-LC frames (payload type 0)
            let out_type = MFCreateMediaType()
                .map_err(|e| FrameVaultError::AudioEncoder(format!("MFCreateMediaType: {e}")))?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))?;
            let bytes_per_sec = (bitrate_kbps.clamp(96, 192) * 1000) / 8;
            out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // raw_data_block (for MP4/MKV)
            mft.SetOutputType(0, &out_type, 0).map_err(|e| {
                FrameVaultError::AudioEncoder(format!("AAC MFT SetOutputType failed: {e}"))
            })?;

            let stream_info = mft.GetOutputStreamInfo(0)?;
            let provides_samples =
                (stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let output_buffer_size = stream_info.cbSize.max(4096);

            let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            Ok(Self {
                mft: Some(mft),
                provides_samples,
                output_buffer_size,
            })
        }
    }

    /// Encodes 16-bit interleaved stereo PCM bytes into zero or more raw AAC-LC access units.
    pub fn encode_pcm_i16(&self, pcm_bytes: &[u8], pts_100ns: u64) -> Result<Vec<(Vec<u8>, u64)>> {
        if pcm_bytes.is_empty() {
            return Ok(Vec::new());
        }
        unsafe {
            let mem_buf = MFCreateMemoryBuffer(pcm_bytes.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            mem_buf.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))?;
            std::ptr::copy_nonoverlapping(pcm_bytes.as_ptr(), ptr, pcm_bytes.len());
            mem_buf.Unlock()?;
            mem_buf.SetCurrentLength(pcm_bytes.len() as u32)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&mem_buf)?;
            sample.SetSampleTime(pts_100ns as i64)?;
            let frames = (pcm_bytes.len() / 4) as u64; // 16-bit stereo
            let dur_100ns = (frames * 10_000_000) / 48_000;
            sample.SetSampleDuration(dur_100ns as i64)?;

            let mft = self
                .mft
                .as_ref()
                .ok_or_else(|| FrameVaultError::AudioEncoder("AAC encoder closed".into()))?;
            mft.ProcessInput(0, &sample, 0).map_err(|e| {
                FrameVaultError::AudioEncoder(format!("AAC ProcessInput failed: {e}"))
            })?;

            self.drain_output(pts_100ns)
        }
    }

    unsafe fn drain_output(&self, fallback_pts: u64) -> Result<Vec<(Vec<u8>, u64)>> {
        let mut results = Vec::new();
        loop {
            let sample = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample()?;
                let buf = MFCreateMemoryBuffer(self.output_buffer_size)?;
                s.AddBuffer(&buf)?;
                Some(s)
            };

            let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let mft = self
                .mft
                .as_ref()
                .ok_or_else(|| FrameVaultError::AudioEncoder("AAC encoder closed".into()))?;
            let hr = mft.ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status);

            let returned_sample = std::mem::ManuallyDrop::take(&mut out_buf.pSample);
            let _ = std::mem::ManuallyDrop::take(&mut out_buf.pEvents);

            if hr.is_err() {
                // MF_E_TRANSFORM_NEED_MORE_INPUT is expected when waiting for next PCM chunk.
                break;
            }

            if let Some(s) = returned_sample {
                let ts = s
                    .GetSampleTime()
                    .map(|t| t.max(0) as u64)
                    .unwrap_or(fallback_pts);
                if let Ok(contiguous) = s.ConvertToContiguousBuffer() {
                    let mut ptr = std::ptr::null_mut();
                    let mut max_len = 0u32;
                    let mut cur_len = 0u32;
                    if contiguous
                        .Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))
                        .is_ok()
                    {
                        if cur_len > 0 && !ptr.is_null() {
                            let slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                            results.push((slice.to_vec(), ts));
                        }
                        let _ = contiguous.Unlock();
                    }
                }
            }
        }
        Ok(results)
    }
}

impl Drop for MfAacEncoder {
    fn drop(&mut self) {
        unsafe {
            if let Some(mft) = self.mft.take() {
                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                drop(mft);
            }
            let _ = MFShutdown();
        }
    }
}
