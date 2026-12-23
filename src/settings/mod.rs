use crate::error::{FrameVaultError, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

fn read_valid(path: &Path) -> Result<AppSettings> {
    let parsed: AppSettings = serde_json::from_slice(&fs::read(path)?)?;
    parsed.validate()?;
    Ok(parsed.sanitized())
}
fn replace_file(tmp: &Path, target: &Path) -> Result<()> {
    let a = HSTRING::from(tmp.to_string_lossy().as_ref());
    let b = HSTRING::from(target.to_string_lossy().as_ref());
    unsafe { MoveFileExW(&a, &b, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)? };
    Ok(())
}

pub const REPLAY_DURATION_PRESETS_SEC: &[u32] = &[30, 60, 120, 180, 300, 600, 900, 1800];
pub const MIN_REPLAY_BITRATE_MBPS: u32 = 4;
pub const MAX_REPLAY_BITRATE_MBPS: u32 = 150;
pub const MIN_RECORD_BITRATE_MBPS: u32 = 4;
pub const MAX_RECORD_BITRATE_MBPS: u32 = 200;
pub const MIN_CUSTOM_DIM: u32 = 320;
pub const MAX_CUSTOM_WIDTH: u32 = 7680;
pub const MAX_CUSTOM_HEIGHT: u32 = 4320;
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolutionPreset {
    Native,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "2160p", alias = "4K")]
    P2160,
    Custom,
}

impl ResolutionPreset {
    pub fn resolve(self, native_w: u32, native_h: u32, custom_w: u32, custom_h: u32) -> (u32, u32) {
        let (w, h) = match self {
            Self::Native => (native_w, native_h),
            Self::P720 => (1280, 720),
            Self::P1080 => (1920, 1080),
            Self::P1440 => (2560, 1440),
            Self::P2160 => (3840, 2160),
            Self::Custom => (custom_w, custom_h),
        };
        // NVENC NV12 requires even dimensions.
        (w & !1, h & !1)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P1440 => "1440p",
            Self::P2160 => "4K",
            Self::Custom => "Custom",
        }
    }

    pub fn display_label(self, custom_w: u32, custom_h: u32) -> String {
        match self {
            Self::Custom => format!("{custom_w}×{custom_h}"),
            other => other.label().to_string(),
        }
    }

    pub fn all() -> &'static [ResolutionPreset] {
        &[
            Self::Native,
            Self::P720,
            Self::P1080,
            Self::P1440,
            Self::P2160,
            Self::Custom,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FpsPreset {
    #[serde(rename = "30")]
    F30,
    #[serde(rename = "60")]
    F60,
    #[serde(rename = "120")]
    F120,
    Custom,
}

impl FpsPreset {
    pub fn resolve(self, custom_fps: u32) -> u32 {
        match self {
            Self::F30 => 30,
            Self::F60 => 60,
            Self::F120 => 120,
            Self::Custom => custom_fps.clamp(MIN_FPS, MAX_FPS),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::F30 => "30",
            Self::F60 => "60",
            Self::F120 => "120",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    #[serde(rename = "H.264")]
    H264,
    #[serde(rename = "HEVC")]
    Hevc,
    #[serde(rename = "AV1")]
    Av1,
}

impl VideoCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    pub fn all() -> &'static [VideoCodec] {
        &[Self::H264, Self::Hevc, Self::Av1]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContainerFormat {
    #[serde(rename = "MP4")]
    Mp4,
    #[serde(rename = "MKV")]
    Mkv,
}

impl ContainerFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioTrackMode {
    #[serde(rename = "single")]
    SingleMixed,
    #[serde(rename = "separate")]
    SeparateTracks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NvencPreset {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
}

impl NvencPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::P1 => "P1 (Fastest)",
            Self::P2 => "P2",
            Self::P3 => "P3 (Low Load)",
            Self::P4 => "P4 (Balanced)",
            Self::P5 => "P5 (Quality)",
            Self::P6 => "P6",
            Self::P7 => "P7 (Best)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InstantReplaySettings {
    pub enabled: bool,
    pub duration_sec: u32,
    pub resolution: ResolutionPreset,
    pub custom_width: u32,
    pub custom_height: u32,
    pub fps: FpsPreset,
    pub custom_fps: u32,
    pub bitrate_mbps: u32,
    pub codec: VideoCodec,
    pub preset: NvencPreset,
    pub audio_track_mode: AudioTrackMode,
    pub include_system_audio: bool,
    pub include_microphone: bool,
    pub audio_bitrate_kbps: u32,
}

impl Default for InstantReplaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_sec: 300,
            resolution: ResolutionPreset::Native,
            custom_width: 1920,
            custom_height: 1080,
            fps: FpsPreset::F60,
            custom_fps: 90,
            bitrate_mbps: 50,
            codec: VideoCodec::Hevc,
            preset: NvencPreset::P4,
            audio_track_mode: AudioTrackMode::SingleMixed,
            include_system_audio: true,
            include_microphone: true,
            audio_bitrate_kbps: 192,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    pub resolution: ResolutionPreset,
    pub custom_width: u32,
    pub custom_height: u32,
    pub fps: FpsPreset,
    pub custom_fps: u32,
    pub bitrate_mbps: u32,
    pub codec: VideoCodec,
    pub preset: NvencPreset,
    pub format: ContainerFormat,
    pub save_path: String,
    pub audio_track_mode: AudioTrackMode,
    pub include_system_audio: bool,
    pub include_microphone: bool,
    pub audio_bitrate_kbps: u32,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            resolution: ResolutionPreset::Native,
            custom_width: 2560,
            custom_height: 1440,
            fps: FpsPreset::F60,
            custom_fps: 120,
            bitrate_mbps: 45,
            codec: VideoCodec::Hevc,
            preset: NvencPreset::P4,
            format: ContainerFormat::Mp4,
            save_path: default_videos_dir().to_string_lossy().to_string(),
            audio_track_mode: AudioTrackMode::SingleMixed,
            include_system_audio: true,
            include_microphone: true,
            audio_bitrate_kbps: 192,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub system_enabled: bool,
    pub system_device_id: String,
    pub system_device_name: String,
    pub system_volume: u32,
    pub mic_enabled: bool,
    pub mic_device_id: String,
    pub mic_device_name: String,
    pub mic_volume: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            system_enabled: true,
            system_device_id: String::new(),
            system_device_name: "Default Output Device".to_string(),
            system_volume: 85,
            mic_enabled: true,
            mic_device_id: String::new(),
            mic_device_name: "Default Input Device".to_string(),
            mic_volume: 75,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutSettings {
    pub record: String,
    pub save_replay: String,
    pub screenshot: String,
    pub toggle_mic: String,
    pub toggle_replay: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            record: "Alt+F9".to_string(),
            save_replay: "Alt+F10".to_string(),
            screenshot: "Alt+F11".to_string(),
            toggle_mic: "Alt+M".to_string(),
            toggle_replay: "Alt+Shift+F10".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub start_with_windows: bool,
    pub minimize_to_tray: bool,
    pub screenshot_path: String,
    pub shortcuts: ShortcutSettings,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            start_with_windows: false,
            minimize_to_tray: true,
            screenshot_path: default_pictures_dir().to_string_lossy().to_string(),
            shortcuts: ShortcutSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub selected_display: String,
    pub replay: InstantReplaySettings,
    pub recording: RecordingSettings,
    pub audio: AudioSettings,
    pub general: GeneralSettings,
}

impl AppSettings {
    pub fn validate(&self) -> Result<()> {
        if !(30..=1800).contains(&self.replay.duration_sec) {
            return Err(FrameVaultError::InvalidSettings(
                "Replay duration must be between 30 seconds and 30 minutes.".into(),
            ));
        }
        if !(MIN_REPLAY_BITRATE_MBPS..=MAX_REPLAY_BITRATE_MBPS).contains(&self.replay.bitrate_mbps)
        {
            return Err(FrameVaultError::InvalidSettings(format!(
                "Replay bitrate must be between {MIN_REPLAY_BITRATE_MBPS} and {MAX_REPLAY_BITRATE_MBPS} Mbps."
            )));
        }
        if !(MIN_RECORD_BITRATE_MBPS..=MAX_RECORD_BITRATE_MBPS)
            .contains(&self.recording.bitrate_mbps)
        {
            return Err(FrameVaultError::InvalidSettings(format!(
                "Recording bitrate must be between {MIN_RECORD_BITRATE_MBPS} and {MAX_RECORD_BITRATE_MBPS} Mbps."
            )));
        }
        validate_dimensions(
            self.replay.custom_width,
            self.replay.custom_height,
            "Replay",
        )?;
        validate_dimensions(
            self.recording.custom_width,
            self.recording.custom_height,
            "Recording",
        )?;
        if !(MIN_FPS..=MAX_FPS).contains(&self.replay.custom_fps) {
            return Err(FrameVaultError::InvalidSettings(format!(
                "Replay custom FPS must be between {MIN_FPS} and {MAX_FPS}."
            )));
        }
        if !(MIN_FPS..=MAX_FPS).contains(&self.recording.custom_fps) {
            return Err(FrameVaultError::InvalidSettings(format!(
                "Recording custom FPS must be between {MIN_FPS} and {MAX_FPS}."
            )));
        }
        if !matches!(self.replay.audio_bitrate_kbps, 96 | 128 | 160 | 192) {
            return Err(FrameVaultError::InvalidSettings(
                "Replay audio bitrate must be 96, 128, 160, or 192 kbps.".into(),
            ));
        }
        if self.recording.save_path.trim().is_empty() {
            return Err(FrameVaultError::InvalidSettings(
                "Recording save location cannot be empty.".into(),
            ));
        }
        if self.general.screenshot_path.trim().is_empty() {
            return Err(FrameVaultError::InvalidSettings(
                "Screenshot save location cannot be empty.".into(),
            ));
        }
        if self.audio.system_volume > 100 || self.audio.mic_volume > 100 {
            return Err(FrameVaultError::InvalidSettings(
                "Audio volume must be between 0 and 100%.".into(),
            ));
        }
        Ok(())
    }

    pub fn sanitized(mut self) -> Self {
        self.replay.duration_sec = self.replay.duration_sec.clamp(30, 1800);
        self.replay.bitrate_mbps = self
            .replay
            .bitrate_mbps
            .clamp(MIN_REPLAY_BITRATE_MBPS, MAX_REPLAY_BITRATE_MBPS);
        self.recording.bitrate_mbps = self
            .recording
            .bitrate_mbps
            .clamp(MIN_RECORD_BITRATE_MBPS, MAX_RECORD_BITRATE_MBPS);
        self.replay.custom_width = self
            .replay
            .custom_width
            .clamp(MIN_CUSTOM_DIM, MAX_CUSTOM_WIDTH)
            & !1;
        self.replay.custom_height = self
            .replay
            .custom_height
            .clamp(MIN_CUSTOM_DIM, MAX_CUSTOM_HEIGHT)
            & !1;
        self.recording.custom_width = self
            .recording
            .custom_width
            .clamp(MIN_CUSTOM_DIM, MAX_CUSTOM_WIDTH)
            & !1;
        self.recording.custom_height = self
            .recording
            .custom_height
            .clamp(MIN_CUSTOM_DIM, MAX_CUSTOM_HEIGHT)
            & !1;
        self.replay.custom_fps = self.replay.custom_fps.clamp(MIN_FPS, MAX_FPS);
        self.recording.custom_fps = self.recording.custom_fps.clamp(MIN_FPS, MAX_FPS);
        self.audio.system_volume = self.audio.system_volume.min(100);
        self.audio.mic_volume = self.audio.mic_volume.min(100);
        if !matches!(self.replay.audio_bitrate_kbps, 96 | 128 | 160 | 192) {
            self.replay.audio_bitrate_kbps = 192;
        }
        if !matches!(self.recording.audio_bitrate_kbps, 96 | 128 | 160 | 192) {
            self.recording.audio_bitrate_kbps = 192;
        }
        if self.recording.save_path.trim().is_empty() {
            self.recording.save_path = default_videos_dir().to_string_lossy().to_string();
        }
        if self.general.screenshot_path.trim().is_empty() {
            self.general.screenshot_path = default_pictures_dir().to_string_lossy().to_string();
        }
        self
    }

    pub fn load() -> Self {
        let path = settings_file_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<AppSettings>(&text) {
                return parsed.sanitized();
            }
        }
        Self::default()
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        match read_valid(path) {
            Ok(s) => Ok(s),
            Err(primary) => {
                let backup = path.with_extension("bak");
                read_valid(&backup).map_err(|_| primary)
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = settings_file_path();
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        let result = (|| -> Result<()> {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(data.as_bytes())?;
            f.sync_all()?;
            if path.exists() && read_valid(path).is_ok() {
                fs::copy(path, path.with_extension("bak"))?;
            }
            replace_file(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        Ok(())
    }

    pub fn estimated_replay_disk_mb(&self) -> u64 {
        let video_mb =
            (u64::from(self.replay.bitrate_mbps) * u64::from(self.replay.duration_sec)) / 8;
        let audio_tracks =
            u64::from(self.replay.include_system_audio) + u64::from(self.replay.include_microphone);
        let audio_mb = (audio_tracks
            * u64::from(self.replay.audio_bitrate_kbps)
            * u64::from(self.replay.duration_sec))
            / 8000;
        video_mb + audio_mb
    }

    pub fn estimated_recording_mb_per_min(&self) -> u64 {
        let video_mb = (u64::from(self.recording.bitrate_mbps) * 60) / 8;
        let audio_tracks = u64::from(self.recording.include_system_audio)
            + u64::from(self.recording.include_microphone);
        let audio_mb = (audio_tracks * u64::from(self.recording.audio_bitrate_kbps) * 60) / 8000;
        video_mb + audio_mb
    }
}

pub fn validate_custom_resolution(
    width: u32,
    height: u32,
    codec: VideoCodec,
) -> Result<(u32, u32)> {
    let max_w = if codec == VideoCodec::H264 {
        4096
    } else {
        MAX_CUSTOM_WIDTH
    };
    let max_h = if codec == VideoCodec::H264 {
        4096
    } else {
        MAX_CUSTOM_HEIGHT
    };
    if !(MIN_CUSTOM_DIM..=max_w).contains(&width) || !(MIN_CUSTOM_DIM..=max_h).contains(&height) {
        return Err(FrameVaultError::InvalidSettings(format!(
            "Custom resolution must be {MIN_CUSTOM_DIM}–{max_w} × {MIN_CUSTOM_DIM}–{max_h} for {}.",
            codec.label()
        )));
    }
    Ok((width & !1, height & !1))
}

pub fn validate_bitrate(mbps: u32, is_replay: bool) -> Result<u32> {
    let (min, max, label) = if is_replay {
        (MIN_REPLAY_BITRATE_MBPS, MAX_REPLAY_BITRATE_MBPS, "Replay")
    } else {
        (
            MIN_RECORD_BITRATE_MBPS,
            MAX_RECORD_BITRATE_MBPS,
            "Recording",
        )
    };
    if !(min..=max).contains(&mbps) {
        return Err(FrameVaultError::InvalidSettings(format!(
            "{label} bitrate must be between {min} and {max} Mbps."
        )));
    }
    Ok(mbps)
}

pub fn validate_custom_fps(fps: u32) -> Result<u32> {
    if !(MIN_FPS..=MAX_FPS).contains(&fps) {
        return Err(FrameVaultError::InvalidSettings(format!(
            "Custom FPS must be between {MIN_FPS} and {MAX_FPS}."
        )));
    }
    Ok(fps)
}

fn validate_dimensions(w: u32, h: u32, label: &str) -> Result<()> {
    if !(MIN_CUSTOM_DIM..=MAX_CUSTOM_WIDTH).contains(&w)
        || !(MIN_CUSTOM_DIM..=MAX_CUSTOM_HEIGHT).contains(&h)
    {
        return Err(FrameVaultError::InvalidSettings(format!(
            "{label} custom resolution must be between {MIN_CUSTOM_DIM}x{MIN_CUSTOM_DIM} and {MAX_CUSTOM_WIDTH}x{MAX_CUSTOM_HEIGHT}."
        )));
    }
    Ok(())
}

pub fn settings_file_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("FrameVault").join("settings.json")
}

pub fn replay_buffer_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FrameVault").join("replay_buffer")
}

pub fn default_videos_dir() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    profile.join("Videos").join("FrameVault")
}

pub fn default_pictures_dir() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    profile.join("Pictures").join("FrameVault")
}

pub fn format_duration_short(sec: u32) -> String {
    if sec < 60 {
        format!("{sec}s")
    } else {
        let m = sec / 60;
        let s = sec % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m {s:02}s")
        }
    }
}

pub fn format_duration_hms(sec: u64) -> String {
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEST_ID: AtomicU64 = AtomicU64::new(0);
    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "fv_settings_{}_{}",
                std::process::id(),
                TEST_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn default_settings_are_valid() {
        let s = AppSettings::default();
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validation_rejects_bad_bitrate_and_duration() {
        let mut s = AppSettings::default();
        s.replay.duration_sec = 5;
        assert!(s.validate().is_err());

        s.replay.duration_sec = 300;
        s.replay.bitrate_mbps = 500;
        assert!(s.validate().is_err());

        s.replay.bitrate_mbps = 50;
        s.recording.custom_width = 100;
        assert!(s.validate().is_err());
    }

    #[test]
    fn resolution_ensures_even_dimensions() {
        assert_eq!(
            ResolutionPreset::Custom.resolve(2560, 1440, 1921, 1081),
            (1920, 1080)
        );
        assert_eq!(
            ResolutionPreset::P1080.resolve(2560, 1440, 0, 0),
            (1920, 1080)
        );
        assert_eq!(
            ResolutionPreset::Native.resolve(2560, 1440, 0, 0),
            (2560, 1440)
        );
    }

    #[test]
    fn settings_round_trip_file() {
        let dir = std::env::temp_dir().join("framevault_settings_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.replay.duration_sec = 120;
        s.replay.codec = VideoCodec::Av1;
        s.recording.format = ContainerFormat::Mkv;
        s.save_to(&path).unwrap();
        let loaded = AppSettings::load_from(&path).unwrap();
        assert_eq!(loaded.replay.duration_sec, 120);
        assert_eq!(loaded.replay.codec, VideoCodec::Av1);
        assert_eq!(loaded.recording.format, ContainerFormat::Mkv);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_resolution_and_fps_validation() {
        assert_eq!(
            validate_custom_resolution(1921, 1081, VideoCodec::Hevc).unwrap(),
            (1920, 1080)
        );
        assert!(validate_custom_resolution(100, 720, VideoCodec::Hevc).is_err());
        assert!(validate_custom_resolution(7680, 4320, VideoCodec::Hevc).is_ok());
        assert!(validate_custom_resolution(5120, 2880, VideoCodec::H264).is_err());
        assert_eq!(validate_custom_fps(90).unwrap(), 90);
        assert!(validate_custom_fps(5).is_err());
        assert!(validate_custom_fps(300).is_err());
    }

    #[test]
    fn custom_bitrate_supports_four_mbps_and_persists_independently() {
        for br in [4, 5, 6, 7, 8, 50, 150] {
            assert_eq!(validate_bitrate(br, true).unwrap(), br);
            assert_eq!(validate_bitrate(br, false).unwrap(), br);
        }
        assert!(validate_bitrate(3, true).is_err());
        assert!(validate_bitrate(151, true).is_err());
        assert!(validate_bitrate(3, false).is_err());
        assert!(validate_bitrate(201, false).is_err());

        let dir = std::env::temp_dir().join("framevault_bitrate_persist_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.replay.bitrate_mbps = 4;
        s.recording.bitrate_mbps = 7;
        s.save_to(&path).unwrap();
        let loaded = AppSettings::load_from(&path).unwrap();
        assert_eq!(loaded.replay.bitrate_mbps, 4);
        assert_eq!(loaded.recording.bitrate_mbps, 7);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_values_persist_across_preset_switches() {
        let dir = std::env::temp_dir().join("framevault_custom_persist_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");

        let mut s = AppSettings::default();
        s.replay.resolution = ResolutionPreset::Custom;
        s.replay.custom_width = 1600;
        s.replay.custom_height = 900;
        s.replay.fps = FpsPreset::Custom;
        s.replay.custom_fps = 75;
        // Switch preset — stored custom values stay intact.
        s.replay.resolution = ResolutionPreset::P1080;
        s.replay.fps = FpsPreset::F60;
        s.save_to(&path).unwrap();

        let loaded = AppSettings::load_from(&path).unwrap();
        assert_eq!(loaded.replay.resolution, ResolutionPreset::P1080);
        assert_eq!(loaded.replay.custom_width, 1600);
        assert_eq!(loaded.replay.custom_height, 900);
        assert_eq!(loaded.replay.fps, FpsPreset::F60);
        assert_eq!(loaded.replay.custom_fps, 75);
        assert_eq!(
            ResolutionPreset::Custom.display_label(1600, 900),
            "1600×900"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_save_preserves_previous_valid_backup() {
        let t = TestDir::new();
        let p = t.0.join("settings.json");
        let mut a = AppSettings::default();
        a.replay.duration_sec = 60;
        a.save_to(&p).unwrap();
        let mut b = a.clone();
        b.replay.duration_sec = 120;
        b.save_to(&p).unwrap();
        assert_eq!(AppSettings::load_from(&p).unwrap().replay.duration_sec, 120);
        assert_eq!(
            AppSettings::load_from(&p.with_extension("bak"))
                .unwrap()
                .replay
                .duration_sec,
            60
        );
    }
    #[test]
    fn truncated_primary_recovers_from_backup() {
        let t = TestDir::new();
        let p = t.0.join("settings.json");
        let mut a = AppSettings::default();
        a.replay.duration_sec = 90;
        a.save_to(&p).unwrap();
        let mut b = a.clone();
        b.replay.duration_sec = 180;
        b.save_to(&p).unwrap();
        fs::write(&p, b"{ truncated").unwrap();
        assert_eq!(AppSettings::load_from(&p).unwrap().replay.duration_sec, 90);
    }
    #[test]
    fn save_failure_on_directory_target_keeps_target_intact() {
        let t = TestDir::new();
        let p = t.0.join("settings.json");
        fs::create_dir(&p).unwrap();
        let marker = p.join("keep.txt");
        fs::write(&marker, b"keep").unwrap();
        assert!(AppSettings::default().save_to(&p).is_err());
        assert!(p.is_dir());
        assert_eq!(fs::read(marker).unwrap(), b"keep");
    }
}
