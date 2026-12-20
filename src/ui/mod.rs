pub mod notify;
pub mod theme;

use crate::app::EngineController;
use crate::settings::{
    format_duration_hms, format_duration_short, validate_bitrate, validate_custom_fps,
    validate_custom_resolution, AudioTrackMode, ContainerFormat, FpsPreset, ResolutionPreset,
    VideoCodec, MAX_RECORD_BITRATE_MBPS, MAX_REPLAY_BITRATE_MBPS, MIN_RECORD_BITRATE_MBPS,
    MIN_REPLAY_BITRATE_MBPS, REPLAY_DURATION_PRESETS_SEC,
};
use crate::shortcuts::{HotkeyAction, HotkeyManager};
use crate::storage::recent::CaptureKind;
use crate::tray::{
    TrayIcon, TRAY_MENU_EXIT, TRAY_MENU_OPEN, TRAY_MENU_RECORD, TRAY_MENU_SAVE_REPLAY,
    TRAY_MENU_SCREENSHOT, WM_TRAY_ICON,
};
use notify::{show_notification, NotifyKind};
use theme::*;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    KillTimer, LoadCursorW, LoadIconW, PostQuitMessage, RegisterClassW, SetTimer, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, HICON, IDC_ARROW, IDI_APPLICATION,
    MSG, SW_HIDE, SW_RESTORE, SW_SHOW, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_HOTKEY,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SIZE,
    WM_SYSKEYDOWN, WM_TIMER, WS_OVERLAPPEDWINDOW,
};

const TIMER_UI_REFRESH: usize = 1;
const WM_REPLAY_SAVE_DONE: u32 = 0x8000 + 47;
const RAIL_W: f32 = 224.0;
const STATUS_H: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Dashboard,
    Replay,
    Recording,
    Audio,
    General,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecentFilter {
    All,
    Recording,
    Replay,
    Screenshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditField {
    ReplayCustomW,
    ReplayCustomH,
    ReplayCustomFps,
    ReplayBitrate,
    RecCustomW,
    RecCustomH,
    RecCustomFps,
    RecBitrate,
}

#[derive(Debug, Clone)]
enum Action {
    SwitchView(View),
    ToggleRecording,
    SaveReplay,
    TakeScreenshot,
    ToggleReplayEnabled,
    CycleDisplay,
    ToggleSysAudio,
    ToggleMicAudio,
    CycleSysDevice,
    CycleMicDevice,
    AdjustSysVol(i32),
    AdjustMicVol(i32),
    SetRecentFilter(RecentFilter),
    OpenCapture(usize),
    OpenCaptureFolder(usize),
    DeleteCapture(usize),
    SetReplayDuration(u32),
    SetReplayResolution(ResolutionPreset),
    SetReplayFps(FpsPreset),
    AdjustReplayCustomFps(i32),
    AdjustReplayBitrate(i32),
    SetReplayCodec(VideoCodec),
    SetReplayAudioTrack(AudioTrackMode),
    ToggleReplayIncludeSys,
    ToggleReplayIncludeMic,
    CycleReplayAudioBitrate,
    SetRecResolution(ResolutionPreset),
    SetRecFps(FpsPreset),
    AdjustRecCustomFps(i32),
    AdjustRecBitrate(i32),
    SetRecCodec(VideoCodec),
    SetRecFormat(ContainerFormat),
    FocusEdit(EditField),
    ApplyCustomInputs(bool), // true = replay, false = recording
    BrowseRecPath,
    OpenRecPath,
    ToggleStartWithWindows,
    ToggleMinimizeToTray,
    BrowseShotPath,
    OpenShotPath,
    ListenShortcut(usize),
    ResetShortcuts,
}

#[derive(Debug, Clone)]
struct HitBox {
    rect: D2D_RECT_F,
    action: Action,
}

struct AppUiState {
    hwnd: HWND,
    engine: EngineController,
    hotkeys: HotkeyManager,
    tray: Option<TrayIcon>,
    d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    fmt_title: IDWriteTextFormat,
    fmt_heading: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_bold: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_mono: IDWriteTextFormat,
    fmt_mono_sm: IDWriteTextFormat,
    view: View,
    filter: RecentFilter,
    hitboxes: Vec<HitBox>,
    hover_x: f32,
    hover_y: f32,
    width_dip: f32,
    height_dip: f32,
    dpi_scale: f32,
    listening_shortcut: Option<usize>,
    active_edit: Option<EditField>,
    edit_buf: String,
    edit_error: Option<String>,
    is_hidden: bool,
    force_exit: bool,
    replay_done_rx:
        crossbeam_channel::Receiver<crate::error::Result<crate::replay::SavedReplayInfo>>,
    replay_done_tx: crossbeam_channel::Sender<crate::error::Result<crate::replay::SavedReplayInfo>>,
}

impl AppUiState {
    fn new(hwnd: HWND, icon: Option<HICON>) -> windows::core::Result<Self> {
        let engine = EngineController::new();
        let mut hotkeys = HotkeyManager::new(hwnd);
        let _warnings = hotkeys.apply(&engine.settings.general.shortcuts);
        let tray = TrayIcon::new(hwnd, icon, "FrameVault — Ready").ok();

        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let make_fmt =
            |family: &str, size: f32, weight| -> windows::core::Result<IDWriteTextFormat> {
                unsafe {
                    let fmt = dwrite.CreateTextFormat(
                        &HSTRING::from(family),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("en-US"),
                    )?;
                    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    Ok(fmt)
                }
            };

        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
        let dpi_scale = dpi / 96.0;
        let replay_done = crossbeam_channel::unbounded();

        let fmt_title = make_fmt("Segoe UI", 17.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let fmt_heading = make_fmt("Segoe UI", 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let fmt_body = make_fmt("Segoe UI", 12.5, DWRITE_FONT_WEIGHT_NORMAL)?;
        let fmt_body_bold = make_fmt("Segoe UI", 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let fmt_small = make_fmt("Segoe UI", 11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let fmt_mono = make_fmt("Cascadia Mono", 12.0, DWRITE_FONT_WEIGHT_BOLD)?;
        let fmt_mono_sm = make_fmt("Cascadia Mono", 10.5, DWRITE_FONT_WEIGHT_NORMAL)?;

        Ok(Self {
            hwnd,
            engine,
            hotkeys,
            tray,
            d2d_factory,
            dwrite,
            rt: None,
            fmt_title,
            fmt_heading,
            fmt_body,
            fmt_body_bold,
            fmt_small,
            fmt_mono,
            fmt_mono_sm,
            view: View::Dashboard,
            filter: RecentFilter::All,
            hitboxes: Vec::with_capacity(64),
            hover_x: -1.0,
            hover_y: -1.0,
            width_dip: 1080.0,
            height_dip: 720.0,
            dpi_scale,
            listening_shortcut: None,
            active_edit: None,
            edit_buf: String::new(),
            edit_error: None,
            is_hidden: false,
            force_exit: false,
            replay_done_rx: replay_done.1,
            replay_done_tx: replay_done.0,
        })
    }

    fn ensure_rt(&mut self) -> Option<ID2D1HwndRenderTarget> {
        if let Some(rt) = &self.rt {
            return Some(rt.clone());
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1) as u32;
        let h = (rc.bottom - rc.top).max(1) as u32;
        let props = D2D1_RENDER_TARGET_PROPERTIES::default();
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U {
                width: w,
                height: h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { self.d2d_factory.CreateHwndRenderTarget(&props, &hwnd_props) }.ok()?;
        let dpi = self.dpi_scale * 96.0;
        unsafe {
            rt.SetDpi(dpi, dpi);
        }
        self.width_dip = w as f32 / self.dpi_scale;
        self.height_dip = h as f32 / self.dpi_scale;
        self.rt = Some(rt.clone());
        Some(rt)
    }

    fn resize(&mut self, w_px: u32, h_px: u32) {
        self.width_dip = w_px.max(1) as f32 / self.dpi_scale;
        self.height_dip = h_px.max(1) as f32 / self.dpi_scale;
        if let Some(rt) = &self.rt {
            let _ = unsafe {
                rt.Resize(&D2D_SIZE_U {
                    width: w_px.max(1),
                    height: h_px.max(1),
                })
            };
        }
    }

    fn invalidate(&self) {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, None, false);
        }
    }

    fn update_tray_tooltip(&self) {
        if let Some(tray) = &self.tray {
            let tip = if self.engine.is_recording() {
                format!(
                    "FrameVault — Recording {}",
                    format_duration_hms(self.engine.recording_elapsed_sec())
                )
            } else if self.engine.is_replay_running() {
                "FrameVault — Instant Replay ON".to_string()
            } else {
                "FrameVault — Standby".to_string()
            };
            tray.update_tooltip(&tip);
        }
    }

    fn execute(&mut self, action: Action) {
        match action {
            Action::SwitchView(v) => {
                self.view = v;
                self.listening_shortcut = None;
                self.active_edit = None;
                self.edit_error = None;
            }
            Action::ToggleRecording => {
                let was_rec = self.engine.is_recording();
                self.engine.toggle_recording();
                if self.engine.is_recording() && !was_rec {
                    show_notification(
                        NotifyKind::Recording,
                        "Recording Started",
                        "Capturing full display with NVENC.",
                    );
                } else if was_rec && !self.engine.is_recording() {
                    if let Some(err) = &self.engine.last_error {
                        show_notification(NotifyKind::Error, "Recording Failed", err.clone());
                    } else {
                        show_notification(
                            NotifyKind::Success,
                            "Recording Saved",
                            self.engine.last_status.clone(),
                        );
                    }
                } else if let Some(err) = &self.engine.last_error {
                    show_notification(NotifyKind::Error, "Recording Failed", err.clone());
                }
            }
            Action::SaveReplay => {
                let tx = self.replay_done_tx.clone();
                let hwnd_raw = self.hwnd.0 as isize;
                let was_replay_enabled = self.engine.is_replay_running();
                self.engine.save_replay_async(move |res| {
                    let _ = tx.send(res);
                    unsafe {
                        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            hwnd,
                            WM_REPLAY_SAVE_DONE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                });
                if !was_replay_enabled {
                    show_notification(
                        NotifyKind::Error,
                        "Instant Replay Disabled",
                        "Enable Instant Replay before saving a clip.",
                    );
                } else if let Some(err) = self.engine.last_error.clone() {
                    show_notification(NotifyKind::Error, "Instant Replay Failed", err);
                }
            }
            Action::TakeScreenshot => {
                self.engine.take_screenshot();
                if let Some(err) = &self.engine.last_error {
                    show_notification(NotifyKind::Error, "Screenshot Failed", err.clone());
                } else {
                    show_notification(
                        NotifyKind::Success,
                        "Screenshot Captured",
                        self.engine.last_status.clone(),
                    );
                }
            }
            Action::ToggleReplayEnabled => {
                let next = !self.engine.settings.replay.enabled;
                self.engine.set_replay_enabled(next);
                show_notification(
                    if next {
                        NotifyKind::Success
                    } else {
                        NotifyKind::Info
                    },
                    if next {
                        "Instant Replay Enabled"
                    } else {
                        "Instant Replay Disabled"
                    },
                    if next {
                        "Rolling NVENC buffer is active."
                    } else {
                        "Rolling replay buffer paused."
                    },
                );
            }
            Action::CycleDisplay => {
                if self.engine.displays.len() > 1 {
                    let cur = self
                        .engine
                        .displays
                        .iter()
                        .position(|d| d.device_name == self.engine.settings.selected_display)
                        .unwrap_or(0);
                    let next = (cur + 1) % self.engine.displays.len();
                    self.engine.settings.selected_display =
                        self.engine.displays[next].device_name.clone();
                    let _ = self.engine.save_settings();
                    self.engine.restart_replay_if_enabled();
                }
            }
            Action::ToggleSysAudio => self.engine.toggle_system_audio(),
            Action::ToggleMicAudio => self.engine.toggle_mic(),
            Action::CycleSysDevice => {
                if !self.engine.output_devices.is_empty() {
                    let cur = self
                        .engine
                        .output_devices
                        .iter()
                        .position(|d| d.id == self.engine.settings.audio.system_device_id)
                        .unwrap_or(0);
                    let next = (cur + 1) % self.engine.output_devices.len();
                    self.engine.settings.audio.system_device_id =
                        self.engine.output_devices[next].id.clone();
                    self.engine.settings.audio.system_device_name =
                        self.engine.output_devices[next].name.clone();
                    let _ = self.engine.save_settings();
                }
            }
            Action::CycleMicDevice => {
                if !self.engine.input_devices.is_empty() {
                    let cur = self
                        .engine
                        .input_devices
                        .iter()
                        .position(|d| d.id == self.engine.settings.audio.mic_device_id)
                        .unwrap_or(0);
                    let next = (cur + 1) % self.engine.input_devices.len();
                    self.engine.settings.audio.mic_device_id =
                        self.engine.input_devices[next].id.clone();
                    self.engine.settings.audio.mic_device_name =
                        self.engine.input_devices[next].name.clone();
                    let _ = self.engine.save_settings();
                }
            }
            Action::AdjustSysVol(delta) => {
                let v =
                    (self.engine.settings.audio.system_volume as i32 + delta).clamp(0, 100) as u32;
                self.engine.settings.audio.system_volume = v;
                let _ = self.engine.save_settings();
            }
            Action::AdjustMicVol(delta) => {
                let v = (self.engine.settings.audio.mic_volume as i32 + delta).clamp(0, 100) as u32;
                self.engine.settings.audio.mic_volume = v;
                let _ = self.engine.save_settings();
            }
            Action::SetRecentFilter(f) => self.filter = f,
            Action::OpenCapture(idx) => {
                if let Some(cap) = self.filtered_recent().get(idx) {
                    shell_open(&cap.path.to_string_lossy());
                }
            }
            Action::OpenCaptureFolder(idx) => {
                if let Some(cap) = self.filtered_recent().get(idx) {
                    if let Some(parent) = cap.path.parent() {
                        shell_open(&parent.to_string_lossy());
                    }
                }
            }
            Action::DeleteCapture(idx) => {
                if let Some(cap) = self.filtered_recent().get(idx).cloned() {
                    let _ = std::fs::remove_file(&cap.path);
                    self.engine.refresh_recent();
                }
            }
            Action::SetReplayDuration(sec) => {
                self.engine.settings.replay.duration_sec = sec;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::SetReplayResolution(r) => {
                self.engine.settings.replay.resolution = r;
                if r != ResolutionPreset::Custom
                    && matches!(
                        self.active_edit,
                        Some(EditField::ReplayCustomW | EditField::ReplayCustomH)
                    )
                {
                    self.active_edit = None;
                }
                self.edit_error = None;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::SetReplayFps(f) => {
                self.engine.settings.replay.fps = f;
                if f != FpsPreset::Custom && self.active_edit == Some(EditField::ReplayCustomFps) {
                    self.active_edit = None;
                }
                self.edit_error = None;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::AdjustReplayCustomFps(delta) => {
                let v =
                    (self.engine.settings.replay.custom_fps as i32 + delta).clamp(15, 240) as u32;
                self.engine.settings.replay.custom_fps = v;
                self.edit_error = None;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::AdjustReplayBitrate(delta) => {
                let v = (self.engine.settings.replay.bitrate_mbps as i32 + delta).clamp(
                    MIN_REPLAY_BITRATE_MBPS as i32,
                    MAX_REPLAY_BITRATE_MBPS as i32,
                ) as u32;
                self.engine.settings.replay.bitrate_mbps = v;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::SetReplayCodec(c) => {
                self.engine.settings.replay.codec = c;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::SetReplayAudioTrack(m) => {
                self.engine.settings.replay.audio_track_mode = m;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::ToggleReplayIncludeSys => {
                self.engine.settings.replay.include_system_audio =
                    !self.engine.settings.replay.include_system_audio;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::ToggleReplayIncludeMic => {
                self.engine.settings.replay.include_microphone =
                    !self.engine.settings.replay.include_microphone;
                let _ = self.engine.save_settings();
                self.engine.restart_replay_if_enabled();
            }
            Action::CycleReplayAudioBitrate => {
                let cur = self.engine.settings.replay.audio_bitrate_kbps;
                let next = match cur {
                    96 => 128,
                    128 => 160,
                    160 => 192,
                    _ => 96,
                };
                self.engine.settings.replay.audio_bitrate_kbps = next;
                let _ = self.engine.save_settings();
            }
            Action::SetRecResolution(r) => {
                self.engine.settings.recording.resolution = r;
                if r != ResolutionPreset::Custom
                    && matches!(
                        self.active_edit,
                        Some(EditField::RecCustomW | EditField::RecCustomH)
                    )
                {
                    self.active_edit = None;
                }
                self.edit_error = None;
                let _ = self.engine.save_settings();
            }
            Action::SetRecFps(f) => {
                self.engine.settings.recording.fps = f;
                if f != FpsPreset::Custom && self.active_edit == Some(EditField::RecCustomFps) {
                    self.active_edit = None;
                }
                self.edit_error = None;
                let _ = self.engine.save_settings();
            }
            Action::AdjustRecCustomFps(delta) => {
                let v = (self.engine.settings.recording.custom_fps as i32 + delta).clamp(15, 240)
                    as u32;
                self.engine.settings.recording.custom_fps = v;
                self.edit_error = None;
                let _ = self.engine.save_settings();
            }
            Action::FocusEdit(field) => {
                self.commit_active_edit();
                self.active_edit = Some(field);
                self.edit_buf = self.field_current_text(field);
                self.edit_error = None;
                self.listening_shortcut = None;
            }
            Action::ApplyCustomInputs(is_replay) => {
                self.commit_active_edit();
                if is_replay && self.edit_error.is_none() {
                    self.engine.restart_replay_if_enabled();
                }
            }
            Action::AdjustRecBitrate(delta) => {
                let v = (self.engine.settings.recording.bitrate_mbps as i32 + delta).clamp(
                    MIN_RECORD_BITRATE_MBPS as i32,
                    MAX_RECORD_BITRATE_MBPS as i32,
                ) as u32;
                self.engine.settings.recording.bitrate_mbps = v;
                let _ = self.engine.save_settings();
            }
            Action::SetRecCodec(c) => {
                self.engine.settings.recording.codec = c;
                let _ = self.engine.save_settings();
            }
            Action::SetRecFormat(f) => {
                self.engine.settings.recording.format = f;
                let _ = self.engine.save_settings();
            }
            Action::BrowseRecPath => {
                if let Some(path) = pick_folder_dialog(self.hwnd, "Select Recording Save Location")
                {
                    self.engine.settings.recording.save_path = path;
                    let _ = self.engine.save_settings();
                    self.engine.refresh_recent();
                }
            }
            Action::OpenRecPath => {
                let _ = std::fs::create_dir_all(&self.engine.settings.recording.save_path);
                shell_open(&self.engine.settings.recording.save_path);
            }
            Action::ToggleStartWithWindows => {
                self.engine.settings.general.start_with_windows =
                    !self.engine.settings.general.start_with_windows;
                let _ = self.engine.save_settings();
            }
            Action::ToggleMinimizeToTray => {
                self.engine.settings.general.minimize_to_tray =
                    !self.engine.settings.general.minimize_to_tray;
                let _ = self.engine.save_settings();
            }
            Action::BrowseShotPath => {
                if let Some(path) = pick_folder_dialog(self.hwnd, "Select Screenshot Save Location")
                {
                    self.engine.settings.general.screenshot_path = path;
                    let _ = self.engine.save_settings();
                    self.engine.refresh_recent();
                }
            }
            Action::OpenShotPath => {
                let _ = std::fs::create_dir_all(&self.engine.settings.general.screenshot_path);
                shell_open(&self.engine.settings.general.screenshot_path);
            }
            Action::ListenShortcut(idx) => {
                self.listening_shortcut = Some(idx);
            }
            Action::ResetShortcuts => {
                self.engine.settings.general.shortcuts = Default::default();
                let _ = self.hotkeys.apply(&self.engine.settings.general.shortcuts);
                let _ = self.engine.save_settings();
                self.listening_shortcut = None;
            }
        }
        self.update_tray_tooltip();
        self.invalidate();
    }

    fn filtered_recent(&self) -> Vec<crate::storage::recent::RecentCapture> {
        self.engine
            .recent
            .iter()
            .filter(|c| match self.filter {
                RecentFilter::All => true,
                RecentFilter::Recording => c.kind == CaptureKind::Recording,
                RecentFilter::Replay => c.kind == CaptureKind::Replay,
                RecentFilter::Screenshot => c.kind == CaptureKind::Screenshot,
            })
            .cloned()
            .collect()
    }

    fn handle_shortcut_keydown(&mut self, vk: u32) -> bool {
        let Some(idx) = self.listening_shortcut else {
            return false;
        };
        if vk == 0x1B {
            // ESC cancels
            self.listening_shortcut = None;
            self.invalidate();
            return true;
        }
        // Ignore bare modifier presses
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C) {
            return true;
        }
        let mut parts = Vec::new();
        unsafe {
            if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                parts.push("Ctrl".to_string());
            }
            if GetKeyState(VK_MENU.0 as i32) < 0 {
                parts.push("Alt".to_string());
            }
            if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                parts.push("Shift".to_string());
            }
        }
        if let Some(key_name) = vk_to_name(vk) {
            parts.push(key_name);
            let spec = parts.join("+");
            match idx {
                0 => self.engine.settings.general.shortcuts.record = spec,
                1 => self.engine.settings.general.shortcuts.save_replay = spec,
                2 => self.engine.settings.general.shortcuts.screenshot = spec,
                3 => self.engine.settings.general.shortcuts.toggle_mic = spec,
                4 => self.engine.settings.general.shortcuts.toggle_replay = spec,
                _ => {}
            }
            let _ = self.hotkeys.apply(&self.engine.settings.general.shortcuts);
            let _ = self.engine.save_settings();
        }
        self.listening_shortcut = None;
        self.invalidate();
        true
    }

    fn paint(&mut self) {
        let Some(rt) = self.ensure_rt() else {
            return;
        };
        self.hitboxes.clear();
        let w = self.width_dip;
        let h = self.height_dip;
        let content_x = RAIL_W;
        let content_w = (w - RAIL_W).max(320.0);
        let content_h = (h - STATUS_H).max(200.0);

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&BG_APP));

            // Left navigation rail
            fill_rect(&rt, rect(0.0, 0.0, RAIL_W, content_h), BG_CHROME);
            fill_rect(
                &rt,
                rect(RAIL_W - 1.0, 0.0, RAIL_W, content_h),
                BORDER_SUBTLE,
            );
            self.draw_nav_rail(&rt, content_h);

            // Active view
            let pad = 22.0;
            let vx = content_x + pad;
            let vw = (content_w - pad * 2.0).max(260.0);
            match self.view {
                View::Dashboard => self.draw_dashboard(&rt, vx, 18.0, vw, content_h - 32.0),
                View::Replay => self.draw_replay_settings(&rt, vx, 18.0, vw),
                View::Recording => self.draw_recording_settings(&rt, vx, 18.0, vw),
                View::Audio => self.draw_audio_settings(&rt, vx, 18.0, vw),
                View::General => self.draw_general_settings(&rt, vx, 18.0, vw),
            }

            // Bottom status bar
            self.draw_status_bar(&rt, w, h);

            let res = rt.EndDraw(None, None);
            if res.is_err() {
                self.rt = None;
            }
        }
    }

    fn draw_nav_rail(&mut self, rt: &ID2D1HwndRenderTarget, rail_h: f32) {
        // Brand mini header
        draw_logo(rt, 14.0, 14.0, 26.0);
        draw_text(
            rt,
            &self.fmt_heading,
            "FrameVault",
            rect(48.0, 12.0, RAIL_W - 12.0, 34.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            "Capture",
            rect(16.0, 56.0, RAIL_W - 16.0, 74.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let nav_items = [
            (View::Dashboard, "Dashboard", 78.0),
            (View::Replay, "Instant Replay", 132.0),
            (View::Recording, "Recording", 168.0),
            (View::Audio, "Audio", 204.0),
            (View::General, "General", 240.0),
        ];
        draw_text(
            rt,
            &self.fmt_small,
            "Settings",
            rect(16.0, 114.0, RAIL_W - 16.0, 130.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        for (v, label, y) in nav_items {
            let r = rect(8.0, y, RAIL_W - 8.0, y + 32.0);
            let active = self.view == v;
            let hovered = hit(r, self.hover_x, self.hover_y);
            if active {
                fill_round(rt, r, 5.0, ACCENT_SOFT);
                stroke_round(rt, r, 5.0, ACCENT_BORDER, 1.0);
                fill_rect(rt, rect(8.0, y + 6.0, 10.5, y + 26.0), ACCENT);
            } else if hovered {
                fill_round(rt, r, 5.0, rgba(255, 255, 255, 0.04));
            }
            draw_text(
                rt,
                if active {
                    &self.fmt_body_bold
                } else {
                    &self.fmt_body
                },
                label,
                rect(22.0, y, RAIL_W - 44.0, y + 32.0),
                if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            if v == View::Replay {
                let on = self.engine.is_replay_running();
                let badge_r = rect(RAIL_W - 44.0, y + 8.0, RAIL_W - 14.0, y + 24.0);
                fill_round(rt, badge_r, 3.0, if on { ACCENT_SOFT } else { BG_INPUT });
                draw_text(
                    rt,
                    &self.fmt_mono_sm,
                    if on { "ON" } else { "OFF" },
                    badge_r,
                    if on { ACCENT } else { TEXT_MUTED },
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
            }
            self.hitboxes.push(HitBox {
                rect: r,
                action: Action::SwitchView(v),
            });
        }

        // Rail footer — Compact System & NVIDIA GPU Telemetry Panel
        let fy = rail_h - 176.0;
        fill_rect(rt, rect(12.0, fy, RAIL_W - 12.0, fy + 1.0), BORDER_SUBTLE);
        let gpu_tel = &self.engine.gpu_telemetry;
        let stale = gpu_tel.is_stale();
        let gpu_label = if gpu_tel.nvml_available {
            gpu_tel.compact_name()
        } else {
            match &self.engine.nvenc {
                Ok(c) => c
                    .adapter_name
                    .trim_start_matches("NVIDIA GeForce ")
                    .to_string(),
                Err(_) => "NVENC Unavailable".to_string(),
            }
        };
        draw_text(
            rt,
            &self.fmt_small,
            &gpu_label,
            rect(12.0, fy + 6.0, RAIL_W - 10.0, fy + 24.0),
            if self.engine.nvenc.is_ok() {
                ACCENT
            } else {
                REC
            },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let fmt_pct = |v: Option<u32>| -> String {
            if stale {
                "N/A".to_string()
            } else {
                v.map(|x| format!("{x}%")).unwrap_or_else(|| "N/A".into())
            }
        };
        let fmt_3d = |tot: Option<f64>, app: Option<f64>| -> String {
            if stale {
                return "N/A".to_string();
            }
            match (tot, app) {
                (Some(t), Some(a)) => format!("{t:.0}% ({a:.0}% FV)"),
                (Some(t), None) => format!("{t:.0}%"),
                _ => "N/A".to_string(),
            }
        };
        let fmt_vram = |used: Option<u64>, total: Option<u64>| -> String {
            if stale {
                return "N/A".to_string();
            }
            match (used, total) {
                (Some(u), Some(t)) => {
                    format!("{:.1}/{:.1} GB", u as f64 / 1024.0, t as f64 / 1024.0)
                }
                _ => "N/A".to_string(),
            }
        };

        let rows = [
            ("GPU Total", fmt_pct(gpu_tel.gpu_total_pct)),
            (
                "GPU 3D",
                fmt_3d(gpu_tel.gpu_3d_total_pct, gpu_tel.gpu_3d_app_pct),
            ),
            ("NVENC", fmt_pct(gpu_tel.encode_pct)),
            ("Decode", fmt_pct(gpu_tel.decode_pct)),
            (
                "VRAM",
                fmt_vram(gpu_tel.vram_used_mb, gpu_tel.vram_total_mb),
            ),
            (
                "CPU / RAM",
                format!(
                    "{:.1}% · {:.0} MB",
                    self.engine.metrics.cpu_percent, self.engine.metrics.working_set_mb
                ),
            ),
        ];
        let mut ry = fy + 26.0;
        for (lbl, val) in rows {
            draw_text(
                rt,
                &self.fmt_small,
                lbl,
                rect(12.0, ry, 92.0, ry + 19.0),
                TEXT_MUTED,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            draw_text(
                rt,
                &self.fmt_mono_sm,
                &val,
                rect(84.0, ry, RAIL_W - 12.0, ry + 19.0),
                TEXT_SECONDARY,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            );
            ry += 20.0;
        }
        draw_text(
            rt,
            &self.fmt_mono_sm,
            "FrameVault v1.0.0",
            rect(12.0, rail_h - 24.0, RAIL_W - 12.0, rail_h - 6.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
    }

    fn draw_header(
        &self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        subtitle: &str,
        show_logo: bool,
    ) {
        let tx = if show_logo {
            draw_logo(rt, x, y + 2.0, 34.0);
            x + 44.0
        } else {
            x
        };
        draw_text(
            rt,
            &self.fmt_title,
            title,
            rect(tx, y, x + w - 220.0, y + 22.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            subtitle,
            rect(tx, y + 21.0, x + w - 220.0, y + 38.0),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let is_rec = self.engine.is_recording();
        let badge_r = rect(x + w - 210.0, y + 6.0, x + w, y + 34.0);
        fill_round(rt, badge_r, 4.0, if is_rec { REC_SOFT } else { BG_PANEL });
        stroke_round(
            rt,
            badge_r,
            4.0,
            if is_rec { REC_BORDER } else { BORDER },
            1.0,
        );
        fill_circle(
            rt,
            badge_r.left + 13.0,
            (badge_r.top + badge_r.bottom) * 0.5,
            4.0,
            if is_rec { REC } else { ACCENT },
        );
        let badge_text = if is_rec {
            format!(
                "Recording · {}",
                format_duration_hms(self.engine.recording_elapsed_sec())
            )
        } else if self.engine.nvenc.is_err() {
            "NVENC Unavailable".to_string()
        } else {
            "Standby · Ready".to_string()
        };
        draw_text(
            rt,
            &self.fmt_body,
            &badge_text,
            rect(
                badge_r.left + 24.0,
                badge_r.top,
                badge_r.right - 8.0,
                badge_r.bottom,
            ),
            if is_rec { REC_TEXT } else { TEXT_SECONDARY },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        fill_rect(rt, rect(x, y + 48.0, x + w, y + 49.0), BORDER_SUBTLE);
    }

    fn draw_dashboard(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32, h: f32) {
        self.draw_header(
            rt,
            x,
            y,
            w,
            "FrameVault",
            "Capture Everything. Keep Every Moment.",
            true,
        );

        let mut cy = y + 62.0;

        // Error banner if any (e.g. NVENC unavailable or capture error)
        if let Some(err) = self.engine.last_error.clone() {
            let er = rect(x, cy, x + w, cy + 32.0);
            fill_round(rt, er, 5.0, REC_SOFT);
            stroke_round(rt, er, 5.0, REC_BORDER, 1.0);
            draw_text(
                rt,
                &self.fmt_small,
                &err,
                rect(er.left + 12.0, er.top, er.right - 12.0, er.bottom),
                REC_TEXT,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            cy += 42.0;
        }

        // Primary action bar (Start/Stop Recording, Save Replay, Screenshot)
        let gap = 10.0;
        let rec_w = (w - gap * 2.0) * 0.44;
        let side_w = (w - gap * 2.0 - rec_w) * 0.5;
        let btn_h = 66.0;

        // Start / Stop Recording
        let is_rec = self.engine.is_recording();
        let r_rec = rect(x, cy, x + rec_w, cy + btn_h);
        let rec_bg = if is_rec { REC } else { ACCENT };
        let rec_fg = if is_rec { WHITE } else { TEXT_DARK };
        fill_round(rt, r_rec, 6.0, rec_bg);
        let rec_title = if is_rec {
            "Stop Recording"
        } else {
            "Start Recording"
        };
        let rec_res_lbl = self.engine.settings.recording.resolution.display_label(
            self.engine.settings.recording.custom_width,
            self.engine.settings.recording.custom_height,
        );
        let rec_meta = format!(
            "{} · {} FPS · {}",
            rec_res_lbl,
            self.engine
                .settings
                .recording
                .fps
                .resolve(self.engine.settings.recording.custom_fps),
            self.engine.settings.recording.format.label()
        );
        draw_text(
            rt,
            &self.fmt_heading,
            rec_title,
            rect(
                r_rec.left + 16.0,
                r_rec.top + 10.0,
                r_rec.right - 76.0,
                r_rec.top + 34.0,
            ),
            rec_fg,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &rec_meta,
            rect(
                r_rec.left + 16.0,
                r_rec.top + 34.0,
                r_rec.right - 76.0,
                r_rec.bottom - 10.0,
            ),
            rec_fg,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_kbd(
            rt,
            r_rec.right - 74.0,
            r_rec.top + 22.0,
            62.0,
            &self.engine.settings.general.shortcuts.record.clone(),
            true,
        );
        self.hitboxes.push(HitBox {
            rect: r_rec,
            action: Action::ToggleRecording,
        });

        // Save Instant Replay
        let r_rep = rect(
            r_rec.right + gap,
            cy,
            r_rec.right + gap + side_w,
            cy + btn_h,
        );
        let rep_hov = hit(r_rep, self.hover_x, self.hover_y);
        fill_round(
            rt,
            r_rep,
            6.0,
            if rep_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            r_rep,
            6.0,
            if rep_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_body_bold,
            "Save Replay",
            rect(
                r_rep.left + 14.0,
                r_rep.top + 11.0,
                r_rep.right - 14.0,
                r_rep.top + 33.0,
            ),
            if self.engine.is_replay_running() {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &format!(
                "Last {} · {}",
                format_duration_short(self.engine.settings.replay.duration_sec),
                self.engine.settings.general.shortcuts.save_replay
            ),
            rect(
                r_rep.left + 14.0,
                r_rep.top + 34.0,
                r_rep.right - 14.0,
                r_rep.bottom - 10.0,
            ),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_rep,
            action: Action::SaveReplay,
        });

        // Screenshot
        let r_shot = rect(r_rep.right + gap, cy, x + w, cy + btn_h);
        let shot_hov = hit(r_shot, self.hover_x, self.hover_y);
        fill_round(
            rt,
            r_shot,
            6.0,
            if shot_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            r_shot,
            6.0,
            if shot_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_body_bold,
            "Screenshot",
            rect(
                r_shot.left + 14.0,
                r_shot.top + 11.0,
                r_shot.right - 14.0,
                r_shot.top + 33.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &format!(
                "PNG · {}",
                self.engine.settings.general.shortcuts.screenshot
            ),
            rect(
                r_shot.left + 14.0,
                r_shot.top + 34.0,
                r_shot.right - 14.0,
                r_shot.bottom - 10.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_shot,
            action: Action::TakeScreenshot,
        });

        cy += btn_h + 12.0;

        // 4 Overview Tiles
        let tile_w = (w - gap * 3.0) / 4.0;
        let tile_h = 84.0;

        // Tile 1: Instant Replay
        let t1 = rect(x, cy, x + tile_w, cy + tile_h);
        fill_round(rt, t1, 6.0, BG_PANEL);
        stroke_round(rt, t1, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            "INSTANT REPLAY",
            rect(t1.left + 12.0, t1.top + 8.0, t1.right - 50.0, t1.top + 26.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_toggle(
            rt,
            t1.right - 46.0,
            t1.top + 10.0,
            true,
            self.engine.settings.replay.enabled,
            Action::ToggleReplayEnabled,
        );
        draw_text(
            rt,
            &self.fmt_title,
            &format_duration_short(self.engine.settings.replay.duration_sec),
            rect(
                t1.left + 12.0,
                t1.top + 28.0,
                t1.right - 12.0,
                t1.top + 56.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let buf_note = if let Some(rep) = &self.engine.replay {
            format!(
                "{}s buffered ({} MB)",
                rep.buffered_seconds(),
                rep.buffer_disk_mb()
            )
        } else {
            "Paused".to_string()
        };
        draw_text(
            rt,
            &self.fmt_small,
            &buf_note,
            rect(
                t1.left + 12.0,
                t1.bottom - 24.0,
                t1.right - 12.0,
                t1.bottom - 6.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        // Tile 2: Display
        let t2 = rect(t1.right + gap, cy, t1.right + gap + tile_w, cy + tile_h);
        fill_round(rt, t2, 6.0, BG_PANEL);
        stroke_round(rt, t2, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            "SELECTED DISPLAY",
            rect(t2.left + 12.0, t2.top + 8.0, t2.right - 12.0, t2.top + 26.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let disp_str = self
            .engine
            .selected_display_info()
            .map(|d| d.short_label())
            .unwrap_or_else(|| "No display".into());
        draw_text(
            rt,
            &self.fmt_body_bold,
            &disp_str,
            rect(
                t2.left + 12.0,
                t2.top + 30.0,
                t2.right - 12.0,
                t2.top + 54.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            if self.engine.displays.len() > 1 {
                "Click to switch display"
            } else {
                "Entire screen capture"
            },
            rect(
                t2.left + 12.0,
                t2.bottom - 24.0,
                t2.right - 12.0,
                t2.bottom - 6.0,
            ),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: t2,
            action: Action::CycleDisplay,
        });

        // Tile 3: Resolution & FPS
        let t3 = rect(t2.right + gap, cy, t2.right + gap + tile_w, cy + tile_h);
        fill_round(rt, t3, 6.0, BG_PANEL);
        stroke_round(rt, t3, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            "RESOLUTION & FPS",
            rect(t3.left + 12.0, t3.top + 8.0, t3.right - 12.0, t3.top + 26.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_body_bold,
            &format!(
                "{} · {} FPS",
                self.engine.settings.recording.resolution.display_label(
                    self.engine.settings.recording.custom_width,
                    self.engine.settings.recording.custom_height
                ),
                self.engine
                    .settings
                    .recording
                    .fps
                    .resolve(self.engine.settings.recording.custom_fps)
            ),
            rect(
                t3.left + 12.0,
                t3.top + 30.0,
                t3.right - 12.0,
                t3.top + 54.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &format!(
                "{} · {} Mbps",
                self.engine.settings.recording.codec.label(),
                self.engine.settings.recording.bitrate_mbps
            ),
            rect(
                t3.left + 12.0,
                t3.bottom - 24.0,
                t3.right - 12.0,
                t3.bottom - 6.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: t3,
            action: Action::SwitchView(View::Recording),
        });

        // Tile 4: Audio status
        let t4 = rect(t3.right + gap, cy, x + w, cy + tile_h);
        fill_round(rt, t4, 6.0, BG_PANEL);
        stroke_round(rt, t4, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            "AUDIO STATUS",
            rect(t4.left + 12.0, t4.top + 8.0, t4.right - 12.0, t4.top + 26.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let sys_on = self.engine.settings.audio.system_enabled;
        let mic_on = self.engine.settings.audio.mic_enabled;
        let r_sys = rect(
            t4.left + 12.0,
            t4.top + 30.0,
            t4.right - 12.0,
            t4.top + 52.0,
        );
        fill_circle(
            rt,
            r_sys.left + 6.0,
            (r_sys.top + r_sys.bottom) * 0.5,
            3.5,
            if sys_on { ACCENT } else { TEXT_MUTED },
        );
        draw_text(
            rt,
            &self.fmt_small,
            &if sys_on {
                format!("System · {}%", self.engine.settings.audio.system_volume)
            } else {
                "System · Muted".to_string()
            },
            rect(r_sys.left + 16.0, r_sys.top, r_sys.right, r_sys.bottom),
            if sys_on { TEXT_PRIMARY } else { TEXT_MUTED },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_sys,
            action: Action::ToggleSysAudio,
        });

        let r_mic = rect(
            t4.left + 12.0,
            t4.top + 54.0,
            t4.right - 12.0,
            t4.top + 76.0,
        );
        fill_circle(
            rt,
            r_mic.left + 6.0,
            (r_mic.top + r_mic.bottom) * 0.5,
            3.5,
            if mic_on { ACCENT } else { TEXT_MUTED },
        );
        draw_text(
            rt,
            &self.fmt_small,
            &if mic_on {
                format!("Mic · {}%", self.engine.settings.audio.mic_volume)
            } else {
                "Mic · Muted".to_string()
            },
            rect(r_mic.left + 16.0, r_mic.top, r_mic.right, r_mic.bottom),
            if mic_on { TEXT_PRIMARY } else { TEXT_MUTED },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_mic,
            action: Action::ToggleMicAudio,
        });

        cy += tile_h + 14.0;

        // Recent Recordings Panel
        let list_bottom = (y + h).max(cy + 140.0);
        let panel_r = rect(x, cy, x + w, list_bottom);
        fill_round(rt, panel_r, 6.0, BG_PANEL);
        stroke_round(rt, panel_r, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_heading,
            "Recent Recordings",
            rect(x + 14.0, cy + 8.0, x + 220.0, cy + 34.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        // Filter pills
        let filters = [
            (RecentFilter::All, "All", 46.0),
            (RecentFilter::Recording, "Recordings", 82.0),
            (RecentFilter::Replay, "Replays", 64.0),
            (RecentFilter::Screenshot, "Screenshots", 84.0),
        ];
        let mut fx = x + w - 14.0 - filters.iter().map(|f| f.2 + 4.0).sum::<f32>();
        for (f, label, fw) in filters {
            let fr = rect(fx, cy + 10.0, fx + fw, cy + 32.0);
            let active = self.filter == f;
            fill_round(rt, fr, 3.0, if active { BG_ELEVATED } else { BG_APP });
            stroke_round(
                rt,
                fr,
                3.0,
                if active { BORDER_STRONG } else { BORDER },
                1.0,
            );
            draw_text(
                rt,
                &self.fmt_small,
                label,
                fr,
                if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            self.hitboxes.push(HitBox {
                rect: fr,
                action: Action::SetRecentFilter(f),
            });
            fx += fw + 4.0;
        }
        fill_rect(rt, rect(x, cy + 42.0, x + w, cy + 43.0), BORDER_SUBTLE);

        let items = self.filtered_recent();
        let row_h = 40.0;
        let max_rows = ((list_bottom - (cy + 46.0)) / row_h).floor().max(1.0) as usize;
        if items.is_empty() {
            draw_text(
                rt,
                &self.fmt_body,
                "No captures found yet. Start recording, save a replay, or take a screenshot.",
                rect(x + 16.0, cy + 52.0, x + w - 16.0, cy + 100.0),
                TEXT_MUTED,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
        } else {
            for (i, cap) in items.iter().take(max_rows).enumerate() {
                let ry = cy + 44.0 + i as f32 * row_h;
                let rr = rect(x + 1.0, ry, x + w - 1.0, ry + row_h);
                if hit(rr, self.hover_x, self.hover_y) {
                    fill_rect(rt, rr, BG_PANEL_HOVER);
                }
                let (pill_bg, pill_fg) = match cap.kind {
                    CaptureKind::Recording => (REC_SOFT, REC_TEXT),
                    CaptureKind::Replay => (ACCENT_SOFT, ACCENT),
                    CaptureKind::Screenshot => (AMBER_SOFT, AMBER),
                };
                let pr = rect(x + 14.0, ry + 11.0, x + 72.0, ry + 29.0);
                fill_round(rt, pr, 3.0, pill_bg);
                draw_text(
                    rt,
                    &self.fmt_mono_sm,
                    cap.kind.label(),
                    pr,
                    pill_fg,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
                draw_text(
                    rt,
                    &self.fmt_mono_sm,
                    &cap.name,
                    rect(x + 84.0, ry, x + w - 250.0, ry + row_h),
                    TEXT_PRIMARY,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                );
                draw_text(
                    rt,
                    &self.fmt_mono_sm,
                    &cap.size_display(),
                    rect(x + w - 244.0, ry, x + w - 170.0, ry + row_h),
                    TEXT_SECONDARY,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                );
                draw_text(
                    rt,
                    &self.fmt_small,
                    &cap.age_display(),
                    rect(x + w - 166.0, ry, x + w - 104.0, ry + row_h),
                    TEXT_MUTED,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                );

                let b_open = rect(x + w - 94.0, ry + 8.0, x + w - 52.0, ry + 32.0);
                self.draw_btn(rt, b_open, "Open", false, Action::OpenCapture(i));
                let b_del = rect(x + w - 48.0, ry + 8.0, x + w - 14.0, ry + 32.0);
                self.draw_btn(rt, b_del, "Del", false, Action::DeleteCapture(i));

                if i + 1 < items.len().min(max_rows) {
                    fill_rect(
                        rt,
                        rect(x + 12.0, ry + row_h - 1.0, x + w - 12.0, ry + row_h),
                        BORDER_SUBTLE,
                    );
                }
            }
        }
    }

    fn draw_replay_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) {
        self.draw_header(
            rt,
            x,
            y,
            w,
            "Instant Replay Settings",
            "Disk-backed segmented NVENC rolling buffer with bounded RAM.",
            false,
        );
        let mut cy = y + 62.0;

        // Enable row
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Enable Instant Replay",
            "Continuously buffer gameplay via NVENC",
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 52.0,
                    r.top + 16.0,
                    false,
                    ui.engine.settings.replay.enabled,
                    Action::ToggleReplayEnabled,
                );
            },
        );
        cy += 8.0;

        // Duration presets
        let dur = self.engine.settings.replay.duration_sec;
        let est_mb = self.engine.settings.estimated_replay_disk_mb();
        let dur_label = format!(
            "Replay Duration  —  {}  (~{} MB disk)",
            format_duration_short(dur),
            est_mb
        );
        let panel_r = rect(x, cy, x + w, cy + 78.0);
        fill_round(rt, panel_r, 6.0, BG_PANEL);
        stroke_round(rt, panel_r, 6.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_body_bold,
            &dur_label,
            rect(x + 14.0, cy + 8.0, x + w - 14.0, cy + 32.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let mut px = x + 14.0;
        for &sec in REPLAY_DURATION_PRESETS_SEC {
            let pr = rect(px, cy + 38.0, px + 52.0, cy + 64.0);
            let active = dur == sec;
            fill_round(rt, pr, 4.0, if active { ACCENT_SOFT } else { BG_INPUT });
            stroke_round(
                rt,
                pr,
                4.0,
                if active { ACCENT_BORDER } else { BORDER },
                1.0,
            );
            draw_text(
                rt,
                &self.fmt_mono_sm,
                &format_duration_short(sec),
                pr,
                if active { ACCENT } else { TEXT_SECONDARY },
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            self.hitboxes.push(HitBox {
                rect: pr,
                action: Action::SetReplayDuration(sec),
            });
            px += 58.0;
        }
        cy += 88.0;

        // Resolution
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Resolution",
            "Output video resolution for saved replays",
            |ui, rt, r| {
                let mut bx = r.right - 360.0;
                for &res in ResolutionPreset::all() {
                    let pr = rect(bx, r.top + 13.0, bx + 56.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        res.label(),
                        ui.engine.settings.replay.resolution == res,
                        Action::SetReplayResolution(res),
                    );
                    bx += 60.0;
                }
            },
        );
        if self.engine.settings.replay.resolution == ResolutionPreset::Custom {
            cy = self.draw_custom_res_row(rt, x, cy, w, true);
        }

        // FPS
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Frame Rate (FPS)",
            "Target frames per second for replay buffer",
            |ui, rt, r| {
                let mut bx = r.right - 220.0;
                for (fps, lbl) in [
                    (FpsPreset::F30, "30"),
                    (FpsPreset::F60, "60"),
                    (FpsPreset::F120, "120"),
                    (FpsPreset::Custom, "Custom"),
                ] {
                    let pr = rect(bx, r.top + 13.0, bx + 52.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        lbl,
                        ui.engine.settings.replay.fps == fps,
                        Action::SetReplayFps(fps),
                    );
                    bx += 55.0;
                }
            },
        );
        if self.engine.settings.replay.fps == FpsPreset::Custom {
            cy = self.draw_custom_fps_row(rt, x, cy, w, true);
        }

        // Bitrate (editable numeric input + -/+ buttons, 4–150 Mbps)
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Bitrate (Mbps)",
            "Editable NVENC CBR bitrate (4–150 Mbps)",
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 190.0,
                        r.top + 13.0,
                        r.right - 158.0,
                        r.bottom - 13.0,
                    ),
                    "-",
                    false,
                    Action::AdjustReplayBitrate(-1),
                );
                ui.draw_input_box(
                    rt,
                    rect(
                        r.right - 152.0,
                        r.top + 13.0,
                        r.right - 84.0,
                        r.bottom - 13.0,
                    ),
                    EditField::ReplayBitrate,
                );
                draw_text(
                    rt,
                    &ui.fmt_small,
                    "Mbps",
                    rect(r.right - 82.0, r.top, r.right - 46.0, r.bottom),
                    TEXT_MUTED,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 44.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "+",
                    false,
                    Action::AdjustReplayBitrate(1),
                );
            },
        );

        // Codec
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Video Codec",
            "Hardware encoder format (NVENC only)",
            |ui, rt, r| {
                let mut bx = r.right - 208.0;
                for &c in VideoCodec::all() {
                    let pr = rect(bx, r.top + 13.0, bx + 64.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        c.label(),
                        ui.engine.settings.replay.codec == c,
                        Action::SetReplayCodec(c),
                    );
                    bx += 68.0;
                }
            },
        );

        // Audio Track Mode & Toggles
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Audio Track Mode",
            "Mixed single track or separate System + Mic tracks",
            |ui, rt, r| {
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 216.0,
                        r.top + 13.0,
                        r.right - 114.0,
                        r.bottom - 13.0,
                    ),
                    "Single",
                    ui.engine.settings.replay.audio_track_mode == AudioTrackMode::SingleMixed,
                    Action::SetReplayAudioTrack(AudioTrackMode::SingleMixed),
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 108.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "Separate",
                    ui.engine.settings.replay.audio_track_mode == AudioTrackMode::SeparateTracks,
                    Action::SetReplayAudioTrack(AudioTrackMode::SeparateTracks),
                );
            },
        );

        let _ = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Audio Bitrate",
            "Click to cycle 96 / 128 / 160 / 192 kbps AAC-LC",
            |ui, rt, r| {
                let lbl = format!("{} kbps", ui.engine.settings.replay.audio_bitrate_kbps);
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 120.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    &lbl,
                    false,
                    Action::CycleReplayAudioBitrate,
                );
            },
        );
    }

    fn draw_recording_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) {
        self.draw_header(
            rt,
            x,
            y,
            w,
            "Recording Settings",
            "Configure manual full-display NVENC video capture and storage.",
            false,
        );
        let mut cy = y + 62.0;

        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Resolution",
            "Output video frame size",
            |ui, rt, r| {
                let mut bx = r.right - 360.0;
                for &res in ResolutionPreset::all() {
                    let pr = rect(bx, r.top + 13.0, bx + 56.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        res.label(),
                        ui.engine.settings.recording.resolution == res,
                        Action::SetRecResolution(res),
                    );
                    bx += 60.0;
                }
            },
        );
        if self.engine.settings.recording.resolution == ResolutionPreset::Custom {
            cy = self.draw_custom_res_row(rt, x, cy, w, false);
        }

        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Frame Rate (FPS)",
            "Target frames per second",
            |ui, rt, r| {
                let mut bx = r.right - 220.0;
                for (fps, lbl) in [
                    (FpsPreset::F30, "30"),
                    (FpsPreset::F60, "60"),
                    (FpsPreset::F120, "120"),
                    (FpsPreset::Custom, "Custom"),
                ] {
                    let pr = rect(bx, r.top + 13.0, bx + 52.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        lbl,
                        ui.engine.settings.recording.fps == fps,
                        Action::SetRecFps(fps),
                    );
                    bx += 55.0;
                }
            },
        );
        if self.engine.settings.recording.fps == FpsPreset::Custom {
            cy = self.draw_custom_fps_row(rt, x, cy, w, false);
        }

        let mb_min = self.engine.settings.estimated_recording_mb_per_min();
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Bitrate (Mbps)",
            &format!("Estimated ~{mb_min} MB / min (4–200 Mbps)"),
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 190.0,
                        r.top + 13.0,
                        r.right - 158.0,
                        r.bottom - 13.0,
                    ),
                    "-",
                    false,
                    Action::AdjustRecBitrate(-1),
                );
                ui.draw_input_box(
                    rt,
                    rect(
                        r.right - 152.0,
                        r.top + 13.0,
                        r.right - 84.0,
                        r.bottom - 13.0,
                    ),
                    EditField::RecBitrate,
                );
                draw_text(
                    rt,
                    &ui.fmt_small,
                    "Mbps",
                    rect(r.right - 82.0, r.top, r.right - 46.0, r.bottom),
                    TEXT_MUTED,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 44.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "+",
                    false,
                    Action::AdjustRecBitrate(1),
                );
            },
        );

        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Video Codec",
            "NVIDIA NVENC hardware encoder",
            |ui, rt, r| {
                let mut bx = r.right - 208.0;
                for &c in VideoCodec::all() {
                    let pr = rect(bx, r.top + 13.0, bx + 64.0, r.bottom - 13.0);
                    ui.draw_seg(
                        rt,
                        pr,
                        c.label(),
                        ui.engine.settings.recording.codec == c,
                        Action::SetRecCodec(c),
                    );
                    bx += 68.0;
                }
            },
        );

        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Recording Format",
            "MP4 for compatibility · MKV for crash-safe capture",
            |ui, rt, r| {
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 154.0,
                        r.top + 13.0,
                        r.right - 88.0,
                        r.bottom - 13.0,
                    ),
                    "MP4",
                    ui.engine.settings.recording.format == ContainerFormat::Mp4,
                    Action::SetRecFormat(ContainerFormat::Mp4),
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 82.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "MKV",
                    ui.engine.settings.recording.format == ContainerFormat::Mkv,
                    Action::SetRecFormat(ContainerFormat::Mkv),
                );
            },
        );

        let path_str = self.engine.settings.recording.save_path.clone();
        let _ = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Recording Save Location",
            &path_str,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 166.0,
                        r.top + 13.0,
                        r.right - 84.0,
                        r.bottom - 13.0,
                    ),
                    "Browse...",
                    false,
                    Action::BrowseRecPath,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 78.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "Open",
                    false,
                    Action::OpenRecPath,
                );
            },
        );
    }

    fn draw_audio_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) {
        self.draw_header(
            rt,
            x,
            y,
            w,
            "Audio Settings",
            "Event-driven WASAPI loopback and microphone capture.",
            false,
        );
        let mut cy = y + 62.0;
        let levels = self.engine.audio_levels();

        // System Audio
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "System Audio (Loopback)",
            &self.engine.settings.audio.system_device_name.clone(),
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 144.0,
                        r.top + 13.0,
                        r.right - 64.0,
                        r.bottom - 13.0,
                    ),
                    "Device",
                    false,
                    Action::CycleSysDevice,
                );
                ui.draw_toggle(
                    rt,
                    r.right - 52.0,
                    r.top + 16.0,
                    false,
                    ui.engine.settings.audio.system_enabled,
                    Action::ToggleSysAudio,
                );
            },
        );
        let sys_vol = self.engine.settings.audio.system_volume;
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "System Volume",
            "Master loopback gain",
            |ui, rt, r| {
                ui.draw_meter(
                    rt,
                    r.right - 340.0,
                    r.top + 24.0,
                    160.0,
                    if ui.engine.settings.audio.system_enabled {
                        levels.system_peak
                    } else {
                        0.0
                    },
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 160.0,
                        r.top + 13.0,
                        r.right - 128.0,
                        r.bottom - 13.0,
                    ),
                    "-",
                    false,
                    Action::AdjustSysVol(-5),
                );
                draw_text(
                    rt,
                    &ui.fmt_mono,
                    &format!("{sys_vol}%"),
                    rect(r.right - 124.0, r.top, r.right - 48.0, r.bottom),
                    TEXT_PRIMARY,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 44.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "+",
                    false,
                    Action::AdjustSysVol(5),
                );
            },
        );

        cy += 12.0;

        // Microphone
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Microphone",
            &self.engine.settings.audio.mic_device_name.clone(),
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 144.0,
                        r.top + 13.0,
                        r.right - 64.0,
                        r.bottom - 13.0,
                    ),
                    "Device",
                    false,
                    Action::CycleMicDevice,
                );
                ui.draw_toggle(
                    rt,
                    r.right - 52.0,
                    r.top + 16.0,
                    false,
                    ui.engine.settings.audio.mic_enabled,
                    Action::ToggleMicAudio,
                );
            },
        );
        let mic_vol = self.engine.settings.audio.mic_volume;
        let _ = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Microphone Volume",
            "Input microphone gain",
            |ui, rt, r| {
                ui.draw_meter(
                    rt,
                    r.right - 340.0,
                    r.top + 24.0,
                    160.0,
                    if ui.engine.settings.audio.mic_enabled {
                        levels.mic_peak
                    } else {
                        0.0
                    },
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 160.0,
                        r.top + 13.0,
                        r.right - 128.0,
                        r.bottom - 13.0,
                    ),
                    "-",
                    false,
                    Action::AdjustMicVol(-5),
                );
                draw_text(
                    rt,
                    &ui.fmt_mono,
                    &format!("{mic_vol}%"),
                    rect(r.right - 124.0, r.top, r.right - 48.0, r.bottom),
                    TEXT_PRIMARY,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 44.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "+",
                    false,
                    Action::AdjustMicVol(5),
                );
            },
        );
    }

    fn draw_general_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) {
        self.draw_header(
            rt,
            x,
            y,
            w,
            "General Settings",
            "Startup behavior, system tray, global shortcuts, and screenshots.",
            false,
        );
        let mut cy = y + 62.0;

        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Start with Windows",
            "Launch FrameVault minimized on sign-in",
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 52.0,
                    r.top + 16.0,
                    false,
                    ui.engine.settings.general.start_with_windows,
                    Action::ToggleStartWithWindows,
                );
            },
        );
        cy = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Minimize to system tray",
            "Keep capture running when window closes",
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 52.0,
                    r.top + 16.0,
                    false,
                    ui.engine.settings.general.minimize_to_tray,
                    Action::ToggleMinimizeToTray,
                );
            },
        );
        cy += 10.0;

        // Global Shortcuts
        let shortcuts = [
            (
                0,
                "Start / Stop Recording",
                self.engine.settings.general.shortcuts.record.clone(),
            ),
            (
                1,
                "Save Instant Replay",
                self.engine.settings.general.shortcuts.save_replay.clone(),
            ),
            (
                2,
                "Take Screenshot",
                self.engine.settings.general.shortcuts.screenshot.clone(),
            ),
            (
                3,
                "Toggle Microphone",
                self.engine.settings.general.shortcuts.toggle_mic.clone(),
            ),
            (
                4,
                "Toggle Instant Replay",
                self.engine.settings.general.shortcuts.toggle_replay.clone(),
            ),
        ];
        for (idx, lbl, key) in shortcuts {
            let listening = self.listening_shortcut == Some(idx);
            let disp = if listening { "Press keys..." } else { &key };
            cy = self.draw_setting_row(
                rt,
                x,
                cy,
                w,
                lbl,
                "Click button and press desired key combination",
                |ui, rt, r| {
                    ui.draw_btn(
                        rt,
                        rect(
                            r.right - 148.0,
                            r.top + 13.0,
                            r.right - 12.0,
                            r.bottom - 13.0,
                        ),
                        disp,
                        listening,
                        Action::ListenShortcut(idx),
                    );
                },
            );
        }
        let reset_r = rect(x + w - 132.0, cy + 4.0, x + w, cy + 30.0);
        self.draw_btn(rt, reset_r, "Reset Defaults", false, Action::ResetShortcuts);
        cy += 42.0;

        let shot_path = self.engine.settings.general.screenshot_path.clone();
        let _ = self.draw_setting_row(
            rt,
            x,
            cy,
            w,
            "Screenshot Save Location",
            &shot_path,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 166.0,
                        r.top + 13.0,
                        r.right - 84.0,
                        r.bottom - 13.0,
                    ),
                    "Browse...",
                    false,
                    Action::BrowseShotPath,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 78.0,
                        r.top + 13.0,
                        r.right - 12.0,
                        r.bottom - 13.0,
                    ),
                    "Open",
                    false,
                    Action::OpenShotPath,
                );
            },
        );
    }

    fn draw_status_bar(&self, rt: &ID2D1HwndRenderTarget, w: f32, h: f32) {
        let y = h - STATUS_H;
        fill_rect(rt, rect(0.0, y, w, h), BG_CHROME);
        fill_rect(rt, rect(0.0, y, w, y + 1.0), BORDER_SUBTLE);
        let is_rec = self.engine.is_recording();
        fill_circle(
            rt,
            14.0,
            y + STATUS_H * 0.5,
            3.5,
            if is_rec { REC } else { ACCENT },
        );
        let disp = self
            .engine
            .selected_display_info()
            .map(|d| d.short_label())
            .unwrap_or_else(|| "No display".into());
        let left_text = format!(
            "{}   |   {}   |   {} · {} FPS · {} · {} Mbps",
            self.engine.last_status,
            disp,
            self.engine.settings.recording.resolution.display_label(
                self.engine.settings.recording.custom_width,
                self.engine.settings.recording.custom_height
            ),
            self.engine
                .settings
                .recording
                .fps
                .resolve(self.engine.settings.recording.custom_fps),
            self.engine.settings.recording.codec.label(),
            self.engine.settings.recording.bitrate_mbps
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &left_text,
            rect(26.0, y, w - 180.0, h),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let right_text = format!(
            "SYS: {}  ·  MIC: {}",
            if self.engine.settings.audio.system_enabled {
                format!("{}%", self.engine.settings.audio.system_volume)
            } else {
                "OFF".into()
            },
            if self.engine.settings.audio.mic_enabled {
                format!("{}%", self.engine.settings.audio.mic_volume)
            } else {
                "OFF".into()
            }
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &right_text,
            rect(w - 178.0, y, w - 14.0, h),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        );
    }

    fn field_current_text(&self, field: EditField) -> String {
        match field {
            EditField::ReplayCustomW => self.engine.settings.replay.custom_width.to_string(),
            EditField::ReplayCustomH => self.engine.settings.replay.custom_height.to_string(),
            EditField::ReplayCustomFps => self.engine.settings.replay.custom_fps.to_string(),
            EditField::ReplayBitrate => self.engine.settings.replay.bitrate_mbps.to_string(),
            EditField::RecCustomW => self.engine.settings.recording.custom_width.to_string(),
            EditField::RecCustomH => self.engine.settings.recording.custom_height.to_string(),
            EditField::RecCustomFps => self.engine.settings.recording.custom_fps.to_string(),
            EditField::RecBitrate => self.engine.settings.recording.bitrate_mbps.to_string(),
        }
    }

    fn commit_active_edit(&mut self) {
        let Some(field) = self.active_edit else {
            return;
        };
        let parsed = self.edit_buf.trim().parse::<u32>();
        let Ok(val) = parsed else {
            self.edit_error = Some("Enter a valid number.".to_string());
            return;
        };
        match field {
            EditField::ReplayCustomW => {
                let h = self.engine.settings.replay.custom_height;
                match validate_custom_resolution(val, h, self.engine.settings.replay.codec) {
                    Ok((w, nh)) => {
                        self.engine.settings.replay.custom_width = w;
                        self.engine.settings.replay.custom_height = nh;
                        self.edit_error = None;
                        self.active_edit = None;
                        let _ = self.engine.save_settings();
                    }
                    Err(e) => self.edit_error = Some(e.to_string()),
                }
            }
            EditField::ReplayCustomH => {
                let w = self.engine.settings.replay.custom_width;
                match validate_custom_resolution(w, val, self.engine.settings.replay.codec) {
                    Ok((nw, h)) => {
                        self.engine.settings.replay.custom_width = nw;
                        self.engine.settings.replay.custom_height = h;
                        self.edit_error = None;
                        self.active_edit = None;
                        let _ = self.engine.save_settings();
                    }
                    Err(e) => self.edit_error = Some(e.to_string()),
                }
            }
            EditField::ReplayCustomFps => match validate_custom_fps(val) {
                Ok(fps) => {
                    self.engine.settings.replay.custom_fps = fps;
                    self.edit_error = None;
                    self.active_edit = None;
                    let _ = self.engine.save_settings();
                }
                Err(e) => self.edit_error = Some(e.to_string()),
            },
            EditField::RecCustomW => {
                let h = self.engine.settings.recording.custom_height;
                match validate_custom_resolution(val, h, self.engine.settings.recording.codec) {
                    Ok((w, nh)) => {
                        self.engine.settings.recording.custom_width = w;
                        self.engine.settings.recording.custom_height = nh;
                        self.edit_error = None;
                        self.active_edit = None;
                        let _ = self.engine.save_settings();
                    }
                    Err(e) => self.edit_error = Some(e.to_string()),
                }
            }
            EditField::RecCustomH => {
                let w = self.engine.settings.recording.custom_width;
                match validate_custom_resolution(w, val, self.engine.settings.recording.codec) {
                    Ok((nw, h)) => {
                        self.engine.settings.recording.custom_width = nw;
                        self.engine.settings.recording.custom_height = h;
                        self.edit_error = None;
                        self.active_edit = None;
                        let _ = self.engine.save_settings();
                    }
                    Err(e) => self.edit_error = Some(e.to_string()),
                }
            }
            EditField::ReplayBitrate => match validate_bitrate(val, true) {
                Ok(mbps) => {
                    self.engine.settings.replay.bitrate_mbps = mbps;
                    self.edit_error = None;
                    self.active_edit = None;
                    let _ = self.engine.save_settings();
                    self.engine.restart_replay_if_enabled();
                }
                Err(e) => self.edit_error = Some(e.to_string()),
            },
            EditField::RecBitrate => match validate_bitrate(val, false) {
                Ok(mbps) => {
                    self.engine.settings.recording.bitrate_mbps = mbps;
                    self.edit_error = None;
                    self.active_edit = None;
                    let _ = self.engine.save_settings();
                }
                Err(e) => self.edit_error = Some(e.to_string()),
            },
            EditField::RecCustomFps => match validate_custom_fps(val) {
                Ok(fps) => {
                    self.engine.settings.recording.custom_fps = fps;
                    self.edit_error = None;
                    self.active_edit = None;
                    let _ = self.engine.save_settings();
                }
                Err(e) => self.edit_error = Some(e.to_string()),
            },
        }
    }

    fn handle_edit_keydown(&mut self, vk: u32) -> bool {
        let Some(field) = self.active_edit else {
            return false;
        };
        match vk {
            0x0D => {
                // Enter
                let is_replay = matches!(
                    field,
                    EditField::ReplayCustomW
                        | EditField::ReplayCustomH
                        | EditField::ReplayCustomFps
                        | EditField::ReplayBitrate
                );
                self.commit_active_edit();
                if is_replay && self.edit_error.is_none() {
                    self.engine.restart_replay_if_enabled();
                }
                self.invalidate();
                true
            }
            0x1B => {
                // Escape
                self.active_edit = None;
                self.edit_error = None;
                self.invalidate();
                true
            }
            0x09 => {
                // Tab between width & height
                let next = match field {
                    EditField::ReplayCustomW => Some(EditField::ReplayCustomH),
                    EditField::ReplayCustomH => Some(EditField::ReplayCustomW),
                    EditField::RecCustomW => Some(EditField::RecCustomH),
                    EditField::RecCustomH => Some(EditField::RecCustomW),
                    _ => None,
                };
                self.commit_active_edit();
                if self.edit_error.is_none() {
                    if let Some(nf) = next {
                        self.active_edit = Some(nf);
                        self.edit_buf = self.field_current_text(nf);
                    }
                }
                self.invalidate();
                true
            }
            _ => false,
        }
    }

    fn handle_edit_char(&mut self, ch: char) -> bool {
        if self.active_edit.is_none() {
            return false;
        }
        if ch == '\x08' {
            self.edit_buf.pop();
            self.invalidate();
            return true;
        }
        if ch.is_ascii_digit() && self.edit_buf.len() < 4 {
            self.edit_buf.push(ch);
            self.invalidate();
            return true;
        }
        true
    }

    fn draw_input_box(&mut self, rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, field: EditField) {
        let focused = self.active_edit == Some(field);
        let text = if focused {
            format!("{}|", self.edit_buf)
        } else {
            self.field_current_text(field)
        };
        fill_round(rt, r, 4.0, BG_INPUT);
        stroke_round(
            rt,
            r,
            4.0,
            if focused { ACCENT } else { BORDER_STRONG },
            if focused { 1.4 } else { 1.0 },
        );
        draw_text(
            rt,
            &self.fmt_mono,
            &text,
            r,
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.hitboxes.push(HitBox {
            rect: r,
            action: Action::FocusEdit(field),
        });
    }

    fn draw_custom_res_row(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        is_replay: bool,
    ) -> f32 {
        let row_h = 44.0;
        let r = rect(x, y, x + w, y + row_h);
        fill_round(rt, r, 5.0, BG_CHROME);
        stroke_round(rt, r, 5.0, ACCENT_BORDER, 1.0);

        let desc = self
            .edit_error
            .clone()
            .unwrap_or_else(|| "Custom Width × Height (even values, 320–7680 × 320–4320)".into());
        let desc_color = if self.edit_error.is_some() {
            REC_TEXT
        } else {
            TEXT_SECONDARY
        };
        draw_text(
            rt,
            &self.fmt_small,
            &desc,
            rect(x + 14.0, y, x + w - 260.0, y + row_h),
            desc_color,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let (fw, fh) = if is_replay {
            (EditField::ReplayCustomW, EditField::ReplayCustomH)
        } else {
            (EditField::RecCustomW, EditField::RecCustomH)
        };
        self.draw_input_box(
            rt,
            rect(r.right - 246.0, y + 9.0, r.right - 176.0, y + 35.0),
            fw,
        );
        draw_text(
            rt,
            &self.fmt_small,
            "×",
            rect(r.right - 176.0, y, r.right - 156.0, y + row_h),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.draw_input_box(
            rt,
            rect(r.right - 156.0, y + 9.0, r.right - 86.0, y + 35.0),
            fh,
        );
        self.draw_btn(
            rt,
            rect(r.right - 76.0, y + 9.0, r.right - 12.0, y + 35.0),
            "Apply",
            true,
            Action::ApplyCustomInputs(is_replay),
        );
        y + row_h + 4.0
    }

    fn draw_custom_fps_row(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        is_replay: bool,
    ) -> f32 {
        let row_h = 44.0;
        let r = rect(x, y, x + w, y + row_h);
        fill_round(rt, r, 5.0, BG_CHROME);
        stroke_round(rt, r, 5.0, ACCENT_BORDER, 1.0);

        let desc = self
            .edit_error
            .clone()
            .unwrap_or_else(|| "Custom FPS (15–240, click box to type or use - / +)".into());
        let desc_color = if self.edit_error.is_some() {
            REC_TEXT
        } else {
            TEXT_SECONDARY
        };
        draw_text(
            rt,
            &self.fmt_small,
            &desc,
            rect(x + 14.0, y, x + w - 260.0, y + row_h),
            desc_color,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let (field, dec_act, inc_act) = if is_replay {
            (
                EditField::ReplayCustomFps,
                Action::AdjustReplayCustomFps(-5),
                Action::AdjustReplayCustomFps(5),
            )
        } else {
            (
                EditField::RecCustomFps,
                Action::AdjustRecCustomFps(-5),
                Action::AdjustRecCustomFps(5),
            )
        };
        self.draw_btn(
            rt,
            rect(r.right - 232.0, y + 9.0, r.right - 200.0, y + 35.0),
            "-",
            false,
            dec_act,
        );
        self.draw_input_box(
            rt,
            rect(r.right - 194.0, y + 9.0, r.right - 122.0, y + 35.0),
            field,
        );
        self.draw_btn(
            rt,
            rect(r.right - 116.0, y + 9.0, r.right - 84.0, y + 35.0),
            "+",
            false,
            inc_act,
        );
        self.draw_btn(
            rt,
            rect(r.right - 76.0, y + 9.0, r.right - 12.0, y + 35.0),
            "Apply",
            true,
            Action::ApplyCustomInputs(is_replay),
        );
        y + row_h + 4.0
    }

    fn draw_setting_row<F>(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        desc: &str,
        draw_control: F,
    ) -> f32
    where
        F: FnOnce(&mut Self, &ID2D1HwndRenderTarget, D2D_RECT_F),
    {
        let row_h = 54.0;
        let r = rect(x, y, x + w, y + row_h);
        fill_round(rt, r, 5.0, BG_PANEL);
        stroke_round(rt, r, 5.0, BORDER, 1.0);
        draw_text(
            rt,
            &self.fmt_body_bold,
            title,
            rect(x + 14.0, y + 8.0, x + w - 370.0, y + 28.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            desc,
            rect(x + 14.0, y + 28.0, x + w - 370.0, y + 46.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_control(self, rt, r);
        y + row_h + 4.0
    }

    /// Properly centered Windows 11 Fluent-style toggle switch matching the approved HTML design.
    fn draw_toggle(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        compact: bool,
        checked: bool,
        action: Action,
    ) {
        let (w, h, pad, d) = if compact {
            (34.0, 18.0, 2.0, 12.0)
        } else {
            (40.0, 22.0, 3.0, 14.0)
        };
        let r = rect(x, y, x + w, y + h);
        let hovered = hit(r, self.hover_x, self.hover_y);
        let track_col = if checked {
            if hovered {
                ACCENT_HOVER
            } else {
                ACCENT
            }
        } else {
            TOGGLE_OFF_TRACK
        };
        let border_col = if checked {
            track_col
        } else if hovered {
            BORDER_STRONG
        } else {
            TOGGLE_OFF_BORDER
        };
        fill_round(rt, r, h * 0.5, track_col);
        stroke_round(rt, r, h * 0.5, border_col, 1.0);

        let cy = (r.top + r.bottom) * 0.5;
        let cx = if checked {
            r.right - pad - d * 0.5
        } else {
            r.left + pad + d * 0.5
        };
        let thumb_col = if checked { WHITE } else { TOGGLE_OFF_THUMB };
        fill_circle(rt, cx, cy, d * 0.5, thumb_col);

        self.hitboxes.push(HitBox { rect: r, action });
    }

    fn draw_btn(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        label: &str,
        accent: bool,
        action: Action,
    ) {
        let hovered = hit(r, self.hover_x, self.hover_y);
        let bg = if accent {
            ACCENT_SOFT
        } else if hovered {
            BG_ELEVATED
        } else {
            BG_INPUT
        };
        let bd = if accent {
            ACCENT_BORDER
        } else if hovered {
            BORDER_STRONG
        } else {
            BORDER
        };
        fill_round(rt, r, 4.0, bg);
        stroke_round(rt, r, 4.0, bd, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            label,
            r,
            if accent { ACCENT } else { TEXT_PRIMARY },
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.hitboxes.push(HitBox { rect: r, action });
    }

    fn draw_seg(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        label: &str,
        active: bool,
        action: Action,
    ) {
        let hovered = hit(r, self.hover_x, self.hover_y);
        fill_round(
            rt,
            r,
            4.0,
            if active {
                ACCENT_SOFT
            } else if hovered {
                BG_ELEVATED
            } else {
                BG_APP
            },
        );
        stroke_round(rt, r, 4.0, if active { ACCENT_BORDER } else { BORDER }, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            label,
            r,
            if active { ACCENT } else { TEXT_SECONDARY },
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.hitboxes.push(HitBox { rect: r, action });
    }

    fn draw_kbd(
        &self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        text: &str,
        on_accent: bool,
    ) {
        let r = rect(x, y, x + w, y + 22.0);
        fill_round(
            rt,
            r,
            3.0,
            if on_accent {
                rgba(0, 0, 0, 0.16)
            } else {
                BG_INPUT
            },
        );
        stroke_round(
            rt,
            r,
            3.0,
            if on_accent {
                rgba(0, 0, 0, 0.25)
            } else {
                BORDER
            },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            text,
            r,
            if on_accent { TEXT_DARK } else { TEXT_SECONDARY },
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
    }

    fn draw_meter(&self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32, peak: f32) {
        let bg = rect(x, y, x + w, y + 6.0);
        fill_round(rt, bg, 3.0, BG_INPUT);
        let fill_w = (w * peak.clamp(0.0, 1.0)).max(0.0);
        if fill_w > 1.0 {
            fill_round(rt, rect(x, y, x + fill_w, y + 6.0), 3.0, ACCENT);
        }
    }
}

pub fn run_gui(start_minimized: bool) -> windows::core::Result<()> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class_name = w!("FrameVaultMainWindow");
        let icon = LoadIconW(hinst, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .ok();

        let wc = windows::Win32::UI::WindowsAndMessaging::WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hIcon: icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("FrameVault — Capture Everything. Keep Every Moment."),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            740,
            None,
            None,
            hinst,
            None,
        )?;

        enable_dark_titlebar(hwnd);

        let state = Box::new(AppUiState::new(hwnd, icon)?);
        let state_ptr = Box::into_raw(state);
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state_ptr as isize,
        );

        let _ = SetTimer(hwnd, TIMER_UI_REFRESH, 500, None);

        if start_minimized && (*state_ptr).engine.settings.general.minimize_to_tray {
            (*state_ptr).is_hidden = true;
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_UI_REFRESH);
        let mut owned = Box::from_raw(state_ptr);
        owned.engine.shutdown();
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    ) as *mut AppUiState;

    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;

    match msg {
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            state.resize(w, h);
            LRESULT(0)
        }
        WM_PAINT => {
            if !state.is_hidden {
                state.paint();
            }
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi_scale;
            state.hover_x = x;
            state.hover_y = y;
            state.invalidate();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi_scale;
            let clicked = state
                .hitboxes
                .iter()
                .rev()
                .find(|h| hit(h.rect, x, y))
                .map(|h| h.action.clone());
            if let Some(action) = clicked {
                state.execute(action);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            if state.handle_shortcut_keydown(vk) {
                return LRESULT(0);
            }
            if state.handle_edit_keydown(vk) {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if state.handle_edit_char(ch) {
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_HOTKEY => {
            if let Some(action) = HotkeyAction::from_id(wparam.0 as i32) {
                match action {
                    HotkeyAction::ToggleRecording => state.execute(Action::ToggleRecording),
                    HotkeyAction::SaveReplay => state.execute(Action::SaveReplay),
                    HotkeyAction::Screenshot => state.execute(Action::TakeScreenshot),
                    HotkeyAction::ToggleMic => {
                        state.engine.toggle_mic();
                        show_notification(
                            NotifyKind::Info,
                            if state.engine.settings.audio.mic_enabled {
                                "Microphone Enabled"
                            } else {
                                "Microphone Muted"
                            },
                            "",
                        );
                    }
                    HotkeyAction::ToggleReplay => state.execute(Action::ToggleReplayEnabled),
                }
                state.update_tray_tooltip();
                if !state.is_hidden {
                    state.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_REPLAY_SAVE_DONE => {
            while let Ok(res) = state.replay_done_rx.try_recv() {
                match &res {
                    Ok(info) => {
                        let name = info
                            .path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("replay");
                        show_notification(
                            NotifyKind::Success,
                            "Instant Replay Saved",
                            format!("{name} — New replay buffer started"),
                        );
                    }
                    Err(e) => {
                        show_notification(
                            NotifyKind::Error,
                            "Instant Replay Failed",
                            e.to_string(),
                        );
                    }
                }
                state.engine.on_replay_save_finished(res);
            }
            state.update_tray_tooltip();
            if !state.is_hidden {
                state.invalidate();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_UI_REFRESH {
                state.engine.refresh_metrics();
                state.update_tray_tooltip();
                if !state.is_hidden {
                    state.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = lparam.0 as u32;
            if ev == WM_LBUTTONDBLCLK {
                state.is_hidden = false;
                let _ = ShowWindow(hwnd, SW_RESTORE);
                state.invalidate();
            } else if ev == WM_RBUTTONUP {
                if let Some(tray) = &state.tray {
                    tray.show_context_menu(
                        state.engine.is_recording(),
                        state.engine.settings.replay.enabled,
                        &state.engine.last_status,
                    );
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                TRAY_MENU_OPEN => {
                    state.is_hidden = false;
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    state.invalidate();
                }
                TRAY_MENU_RECORD => state.execute(Action::ToggleRecording),
                TRAY_MENU_SAVE_REPLAY => state.execute(Action::SaveReplay),
                TRAY_MENU_SCREENSHOT => state.execute(Action::TakeScreenshot),
                TRAY_MENU_EXIT => {
                    state.force_exit = true;
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if state.engine.settings.general.minimize_to_tray && !state.force_exit {
                state.is_hidden = true;
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            } else {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn hit(r: D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn make_brush(rt: &ID2D1HwndRenderTarget, color: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
    let base: ID2D1RenderTarget = rt.cast().ok()?;
    unsafe { base.CreateSolidColorBrush(&color, None).ok() }
}

fn fill_rect(rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, color: D2D1_COLOR_F) {
    if let Some(b) = make_brush(rt, color) {
        unsafe { rt.FillRectangle(&r, &b) };
    }
}

fn fill_round(rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
    if let Some(b) = make_brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.FillRoundedRectangle(&rr, &b) };
    }
}

fn stroke_round(
    rt: &ID2D1HwndRenderTarget,
    r: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
    width: f32,
) {
    if let Some(b) = make_brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.DrawRoundedRectangle(&rr, &b, width, None) };
    }
}

fn fill_circle(rt: &ID2D1HwndRenderTarget, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
    if let Some(b) = make_brush(rt, color) {
        let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: r,
            radiusY: r,
        };
        unsafe { rt.FillEllipse(&e, &b) };
    }
}

fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    r: D2D_RECT_F,
    color: D2D1_COLOR_F,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) {
    if let Some(b) = make_brush(rt, color) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let _ = fmt.SetTextAlignment(align);
            rt.DrawText(
                &wide,
                fmt,
                &r,
                &b,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

fn draw_logo(rt: &ID2D1HwndRenderTarget, x: f32, y: f32, size: f32) {
    let s = size / 32.0;
    let outer = rect(x + 2.0 * s, y + 2.0 * s, x + 30.0 * s, y + 30.0 * s);
    fill_round(rt, outer, 6.0 * s, BG_PANEL);
    stroke_round(rt, outer, 6.0 * s, BORDER_STRONG, 1.4);
    let inner = rect(x + 12.5 * s, y + 12.5 * s, x + 19.5 * s, y + 19.5 * s);
    fill_round(rt, inner, 1.4 * s, ACCENT);
}

fn shell_open(target: &str) {
    let h_op = HSTRING::from("open");
    let h_target = HSTRING::from(target);
    unsafe {
        let _ = ShellExecuteW(
            None,
            &h_op,
            &h_target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

fn vk_to_name(vk: u32) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) || (0x30..=0x39).contains(&vk) {
        return Some((vk as u8 as char).to_string());
    }
    if (0x70..=0x7B).contains(&vk) {
        return Some(format!("F{}", vk - 0x6F));
    }
    match vk {
        0x20 => Some("Space".into()),
        0x2D => Some("Insert".into()),
        0x2E => Some("Delete".into()),
        0x24 => Some("Home".into()),
        0x23 => Some("End".into()),
        _ => None,
    }
}
