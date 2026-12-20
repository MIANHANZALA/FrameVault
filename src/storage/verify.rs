use crate::error::{FrameVaultError, Result};
use std::path::Path;
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::{
    MFCreateSourceReaderFromURL, MFShutdown, MFStartup, MFSTARTUP_NOSOCKET, MF_MT_FRAME_SIZE,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

#[derive(Debug, Clone)]
pub struct MediaVerifyResult {
    pub width: u32,
    pub height: u32,
    pub samples_read: u32,
    pub audio_samples_read: u32,
}

/// Opens a generated MP4/MKV file with Windows Media Foundation's native Source Reader
/// to verify that Windows media players can parse and read both video and AAC audio samples.
pub fn verify_media_file(path: &Path) -> Result<MediaVerifyResult> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mf_res = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        if let Err(e) = mf_res {
            if com_ok {
                CoUninitialize();
            }
            return Err(FrameVaultError::MuxError {
                format: "MF".into(),
                message: format!("MFStartup failed: {e}"),
            });
        }

        let res = (|| -> Result<MediaVerifyResult> {
            let url = HSTRING::from(path.to_string_lossy().as_ref());
            let reader =
                MFCreateSourceReaderFromURL(&url, None).map_err(|e| FrameVaultError::MuxError {
                    format: "MF".into(),
                    message: format!("MFCreateSourceReaderFromURL failed: {e}"),
                })?;

            let media_type = reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
                .map_err(|e| FrameVaultError::MuxError {
                    format: "MF".into(),
                    message: format!("GetNativeMediaType failed: {e}"),
                })?;

            let packed_size = media_type.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            let width = (packed_size >> 32) as u32;
            let height = (packed_size & 0xFFFF_FFFF) as u32;

            let mut samples_read = 0u32;
            for _ in 0..5 {
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut timestamp = 0i64;
                let mut sample = None;
                let hr = reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    Some(&mut stream_idx),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                );
                if hr.is_err() {
                    break;
                }
                if sample.is_some() {
                    samples_read += 1;
                }
                if (flags & 0x0000_0002) != 0 {
                    break;
                }
            }

            let mut audio_samples_read = 0u32;
            if reader
                .GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0)
                .is_ok()
            {
                for _ in 0..5 {
                    let mut stream_idx = 0u32;
                    let mut flags = 0u32;
                    let mut timestamp = 0i64;
                    let mut sample = None;
                    let hr = reader.ReadSample(
                        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                        0,
                        Some(&mut stream_idx),
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    );
                    if hr.is_err() {
                        break;
                    }
                    if sample.is_some() {
                        audio_samples_read += 1;
                    }
                    if (flags & 0x0000_0002) != 0 {
                        break;
                    }
                }
            }

            Ok(MediaVerifyResult {
                width,
                height,
                samples_read,
                audio_samples_read,
            })
        })();

        let _ = MFShutdown();
        if com_ok {
            CoUninitialize();
        }
        res
    }
}
