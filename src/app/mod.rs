use crate::audio::{
    enumerate_input_devices, enumerate_output_devices, AudioDeviceInfo, AudioLevels,
    SharedAudioControls,
};
use crate::capture::{enumerate_displays, DisplayInfo};
use crate::encoder::{detect_capabilities, NvencCapabilities};
use crate::error::Result;
use crate::performance::{GpuMonitor, GpuTelemetry, ProcessMetrics, ProcessSampler};
use crate::recording::RecordingSession;
use crate::replay::{ReplayEngine, SavedReplayInfo};
use crate::screenshot::capture_screenshot;
use crate::settings::{replay_buffer_dir, AppSettings};
use crate::storage::recent::{scan_recent_captures, RecentCapture};
use crate::tray::set_start_with_windows;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineRunState {
    Idle,
    Starting,
    Active,
    Stopping,
    Error(String),
}

/// Decoupled application engine controller owned independently of UI rendering.
pub struct EngineController {
    pub settings: AppSettings,
    pub displays: Vec<DisplayInfo>,
    pub output_devices: Vec<AudioDeviceInfo>,
    pub input_devices: Vec<AudioDeviceInfo>,
    pub nvenc: std::result::Result<NvencCapabilities, String>,
    pub audio_controls: Arc<SharedAudioControls>,
    pub recording: Option<RecordingSession>,
    pub replay: Option<ReplayEngine>,
    recording_state: EngineRunState,
    replay_state: EngineRunState,
    pub recent: Vec<RecentCapture>,
    pub last_status: String,
    pub last_error: Option<String>,
    sampler: ProcessSampler,
    pub metrics: ProcessMetrics,
    pub gpu_monitor: GpuMonitor,
    pub gpu_telemetry: GpuTelemetry,
}

impl EngineController {
    pub fn new() -> Self {
        // Clean any leftover temp segments from a prior crash.
        crate::replay::cleanup_stale_segments(&replay_buffer_dir());

        let mut settings = AppSettings::load();
        let displays = enumerate_displays().unwrap_or_default();
        if settings.selected_display.is_empty() {
            if let Some(first) = displays.first() {
                settings.selected_display = first.device_name.clone();
            }
        }
        let output_devices = enumerate_output_devices();
        let input_devices = enumerate_input_devices();
        let nvenc = detect_capabilities().map_err(|e| e.to_string());
        let audio_controls = SharedAudioControls::from_settings(&settings.audio);
        let recent = scan_recent_captures(
            &PathBuf::from(&settings.recording.save_path),
            &PathBuf::from(&settings.general.screenshot_path),
            30,
        );

        let nv_luid = nvenc.as_ref().ok().map(|c| c.adapter_luid);
        let gpu_monitor = GpuMonitor::start(nv_luid);
        let gpu_telemetry = gpu_monitor.snapshot();

        let mut controller = Self {
            settings,
            displays,
            output_devices,
            input_devices,
            nvenc,
            audio_controls,
            recording: None,
            replay: None,
            recording_state: EngineRunState::Idle,
            replay_state: EngineRunState::Idle,
            recent,
            last_status: "Ready".to_string(),
            last_error: None,
            sampler: ProcessSampler::new(),
            metrics: ProcessMetrics::default(),
            gpu_monitor,
            gpu_telemetry,
        };

        if let Err(err) = &controller.nvenc {
            controller.last_error = Some(err.clone());
            controller.last_status = "NVENC Unavailable".to_string();
        } else if controller.settings.replay.enabled {
            controller.start_replay_internal();
        }

        controller
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn recording_state(&self) -> EngineRunState {
        self.recording_state.clone()
    }
    pub fn replay_state(&self) -> EngineRunState {
        self.replay_state.clone()
    }

    pub fn is_replay_running(&self) -> bool {
        self.replay.is_some()
    }

    pub fn recording_elapsed_sec(&self) -> u64 {
        self.recording
            .as_ref()
            .map(|r| r.elapsed_sec())
            .unwrap_or(0)
    }

    pub fn audio_levels(&self) -> AudioLevels {
        self.audio_controls.levels()
    }

    pub fn refresh_metrics(&mut self) {
        self.metrics = self.sampler.sample();
        self.gpu_telemetry = self.gpu_monitor.snapshot();
    }

    pub fn refresh_recent(&mut self) {
        self.recent = scan_recent_captures(
            &PathBuf::from(&self.settings.recording.save_path),
            &PathBuf::from(&self.settings.general.screenshot_path),
            30,
        );
    }

    pub fn selected_display_info(&self) -> Option<&DisplayInfo> {
        self.displays
            .iter()
            .find(|d| d.device_name == self.settings.selected_display)
            .or_else(|| self.displays.first())
    }

    pub fn save_settings(&mut self) -> Result<()> {
        self.audio_controls.update(&self.settings.audio);
        let _ = set_start_with_windows(self.settings.general.start_with_windows);
        self.settings.save()?;
        Ok(())
    }

    pub fn toggle_recording(&mut self) {
        if self.recording.is_some() {
            self.stop_recording();
        } else {
            self.start_recording();
        }
    }

    pub fn start_recording(&mut self) {
        if self.recording.is_some() {
            return;
        }
        if let Err(err) = &self.nvenc {
            self.last_error = Some(err.clone());
            self.last_status = "NVENC Unavailable".to_string();
            return;
        }
        self.recording_state = EngineRunState::Starting;
        match RecordingSession::start(&self.settings, Arc::clone(&self.audio_controls)) {
            Ok(session) => {
                info!(path = %session.output_path.display(), "Manual recording started");
                self.recording = Some(session);
                self.recording_state = EngineRunState::Active;
                self.last_error = None;
                self.last_status = "Recording".to_string();
            }
            Err(e) => {
                self.recording_state = EngineRunState::Error(e.to_string());
                warn!("Failed to start recording: {e}");
                self.last_error = Some(e.to_string());
                self.last_status = "Recording Error".to_string();
            }
        }
    }

    pub fn stop_recording(&mut self) {
        if self.recording.is_some() {
            self.recording_state = EngineRunState::Stopping;
        }
        if let Some(session) = self.recording.take() {
            match session.stop() {
                Ok(res) => {
                    self.last_error = None;
                    self.recording_state = EngineRunState::Idle;
                    self.last_status = format!(
                        "Saved {}",
                        res.path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("recording")
                    );
                    self.refresh_recent();
                }
                Err(e) => {
                    self.recording_state = EngineRunState::Error(e.to_string());
                    self.last_error = Some(e.to_string());
                    self.last_status = "Save Error".to_string();
                }
            }
        }
    }

    pub fn set_replay_enabled(&mut self, enabled: bool) {
        self.settings.replay.enabled = enabled;
        if enabled {
            self.start_replay_internal();
        } else if let Some(r) = self.replay.take() {
            self.replay_state = EngineRunState::Stopping;
            r.stop();
            self.replay_state = EngineRunState::Idle;
            self.last_status = "Instant Replay paused".to_string();
        }
        let _ = self.save_settings();
    }

    pub fn restart_replay_if_enabled(&mut self) {
        if let Some(r) = self.replay.take() {
            self.replay_state = EngineRunState::Stopping;
            r.stop();
            self.replay_state = EngineRunState::Idle;
        }
        if self.settings.replay.enabled {
            self.start_replay_internal();
        }
    }

    fn start_replay_internal(&mut self) {
        if self.replay.is_some() || self.nvenc.is_err() {
            return;
        }
        self.replay_state = EngineRunState::Starting;
        match ReplayEngine::start(&self.settings, Arc::clone(&self.audio_controls)) {
            Ok(engine) => {
                self.replay = Some(engine);
                self.replay_state = EngineRunState::Active;
                self.last_error = None;
                self.last_status = "Replay buffer active".to_string();
            }
            Err(e) => {
                self.replay_state = EngineRunState::Error(e.to_string());
                self.last_error = Some(e.to_string());
                self.last_status = "Replay unavailable".to_string();
            }
        }
    }

    pub fn save_replay(&mut self) {
        let Some(engine) = &self.replay else {
            self.last_status = "Instant Replay is disabled".to_string();
            return;
        };
        let out_dir = PathBuf::from(&self.settings.recording.save_path);
        match engine.save_replay(&out_dir, self.settings.recording.format) {
            Ok(info) => self.on_replay_save_finished(Ok(info)),
            Err(e) => self.on_replay_save_finished(Err(e)),
        }
    }

    pub fn save_replay_async<F>(&mut self, on_complete: F)
    where
        F: FnOnce(Result<SavedReplayInfo>) + Send + 'static,
    {
        let Some(engine) = &self.replay else {
            self.last_error = Some("Instant Replay is disabled".to_string());
            self.last_status = "Instant Replay is disabled".to_string();
            on_complete(Err(crate::error::FrameVaultError::ReplayUnavailable));
            return;
        };
        let out_dir = PathBuf::from(&self.settings.recording.save_path);
        match engine.save_replay_async(&out_dir, self.settings.recording.format, on_complete) {
            Ok(new_gen) => {
                self.last_error = None;
                self.last_status = format!("Saving replay… (Buffer #{new_gen} active)");
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.last_status = "Replay save failed".to_string();
            }
        }
    }

    pub fn on_replay_save_finished(&mut self, res: Result<SavedReplayInfo>) {
        match res {
            Ok(info) => {
                let name = info
                    .path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("replay");
                self.last_error = None;
                self.last_status = format!("Saved {name} (New buffer #{})", info.new_generation_id);
                self.refresh_recent();
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.last_status = "Replay save failed".to_string();
            }
        }
    }

    pub fn take_screenshot(&mut self) {
        let out_dir = PathBuf::from(&self.settings.general.screenshot_path);
        match capture_screenshot(&self.settings.selected_display, &out_dir) {
            Ok(path) => {
                self.last_error = None;
                self.last_status = format!(
                    "Screenshot {}",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                );
                self.refresh_recent();
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.last_status = "Screenshot failed".to_string();
            }
        }
    }

    pub fn toggle_mic(&mut self) {
        self.settings.audio.mic_enabled = !self.settings.audio.mic_enabled;
        let _ = self.save_settings();
        self.last_status = if self.settings.audio.mic_enabled {
            "Microphone enabled".to_string()
        } else {
            "Microphone muted".to_string()
        };
    }

    pub fn toggle_system_audio(&mut self) {
        self.settings.audio.system_enabled = !self.settings.audio.system_enabled;
        let _ = self.save_settings();
    }

    pub fn shutdown(&mut self) {
        if let Some(rec) = self.recording.take() {
            self.recording_state = EngineRunState::Stopping;
            let _ = rec.stop();
            self.recording_state = EngineRunState::Idle;
        }
        if let Some(rep) = self.replay.take() {
            self.replay_state = EngineRunState::Stopping;
            rep.stop();
            self.replay_state = EngineRunState::Idle;
        }
        let _ = self.settings.save();
    }
}

impl Default for EngineController {
    fn default() -> Self {
        Self::new()
    }
}
