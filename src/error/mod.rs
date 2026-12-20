use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, FrameVaultError>;

#[derive(Debug, Error)]
pub enum FrameVaultError {
    #[error("No NVIDIA GPU detected. FrameVault requires an NVIDIA GPU with NVENC support.")]
    NoNvidiaGpu,

    #[error("NVIDIA NVENC is unavailable: {0}")]
    NvencUnavailable(String),

    #[error("NVENC error (code {code}): {message}")]
    NvencError { code: i32, message: String },

    #[error("Codec {codec} is not supported by this NVIDIA GPU.")]
    UnsupportedCodec { codec: String },

    #[error("Display capture failed ({backend}): {message}")]
    CaptureFailed { backend: String, message: String },

    #[error("Display '{0}' was not found or disconnected.")]
    DisplayNotFound(String),

    #[error("DXGI access lost; recovery required.")]
    DxgiAccessLost,

    #[error("GPU device removed or reset (HRESULT 0x{0:08X}).")]
    DeviceLost(u32),

    #[error("Hybrid GPU (Optimus) transfer failed: {0}")]
    OptimusTransfer(String),

    #[error("Audio capture error ({device}): {message}")]
    AudioFailed { device: String, message: String },

    #[error("Media Foundation AAC encoder error: {0}")]
    AudioEncoder(String),

    #[error("Container muxing error ({format}): {message}")]
    MuxError { format: String, message: String },

    #[error("Insufficient disk space at '{path}' ({available_mb} MB available, {required_mb} MB required).")]
    DiskFull {
        path: PathBuf,
        available_mb: u64,
        required_mb: u64,
    },

    #[error("Invalid setting: {0}")]
    InvalidSettings(String),

    #[error("Hotkey conflict or registration failed for '{0}'.")]
    HotkeyFailed(String),

    #[error("Instant Replay is not active or buffer is empty.")]
    ReplayUnavailable,

    #[error("Recording state error: {0}")]
    RecordingState(String),

    #[error("Screenshot error: {0}")]
    ScreenshotFailed(String),

    #[error("Windows API error: {0}")]
    Win32(#[from] windows::core::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

impl FrameVaultError {
    pub fn is_recoverable_capture_error(&self) -> bool {
        matches!(self, Self::DxgiAccessLost | Self::DeviceLost(_))
    }

    pub fn user_title(&self) -> &'static str {
        match self {
            Self::NoNvidiaGpu | Self::NvencUnavailable(_) => "NVIDIA NVENC Unavailable",
            Self::NvencError { .. } => "Encoder Error",
            Self::UnsupportedCodec { .. } => "Unsupported Codec",
            Self::CaptureFailed { .. } | Self::DxgiAccessLost | Self::DeviceLost(_) => {
                "Display Capture Error"
            }
            Self::DisplayNotFound(_) => "Display Not Found",
            Self::OptimusTransfer(_) => "Hybrid GPU Transfer Error",
            Self::AudioFailed { .. } | Self::AudioEncoder(_) => "Audio Error",
            Self::MuxError { .. } => "File Output Error",
            Self::DiskFull { .. } => "Disk Full",
            Self::InvalidSettings(_) => "Invalid Settings",
            Self::HotkeyFailed(_) => "Hotkey Error",
            Self::ReplayUnavailable => "Instant Replay Unavailable",
            Self::RecordingState(_) => "Recording Error",
            Self::ScreenshotFailed(_) => "Screenshot Error",
            Self::Win32(_) | Self::Io(_) | Self::Serialization(_) => "System Error",
        }
    }
}
