pub mod notify;
pub mod theme;
pub mod toast;

use crate::app::{EngineController, EngineRunState};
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
use std::path::Path;
use std::time::Instant;
use theme::*;
use toast::{ToastLevel, ToastManager};
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, ValidateRect, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW, SetCursor,
    SetTimer, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, HCURSOR, HICON,
    IDC_ARROW, IDC_HAND, IDI_APPLICATION, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, WM_APP, WM_CHAR,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE,
    WM_SYSKEYDOWN, WM_TIMER, WS_OVERLAPPEDWINDOW,
};

#[link(name = "user32")]
unsafe extern "system" {
    fn UpdateWindow(hwnd: HWND) -> windows::Win32::Foundation::BOOL;
}

pub const WM_FRAMEVAULT_RESTORE: u32 = WM_APP + 101;
pub const WM_FRAMEVAULT_EXIT: u32 = WM_APP + 102;

const TIMER_UI_REFRESH: usize = 1;
const TIMER_TOAST_ANIM: usize = 2;
const WM_REPLAY_SAVE_DONE: u32 = 0x8000 + 47;
const RAIL_W: f32 = 240.0;
const STATUS_H: f32 = 28.0;
const CONTENT_PAD_X: f32 = 28.0;
const CONTENT_PAD_Y: f32 = 22.0;
const CARD_ROW_H: f32 = 52.0;
const TOAST_W: f32 = 316.0;
const TOAST_GAP: f32 = 10.0;
const TOAST_MARGIN_RIGHT: f32 = 20.0;
const TOAST_MARGIN_TOP: f32 = 64.0;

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
    SetSysVol(u32),
    AdjustSysVol(i32),
    SetMicVol(u32),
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
    SetReplayAudioBitrate(u32),
    ToggleReplayIncludeSys,
    ToggleReplayIncludeMic,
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
    DismissToast(u64),
}

#[derive(Debug, Clone)]
struct HitBox {
    rect: D2D_RECT_F,
    action: Action,
    overlay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EffectiveReplayConfig {
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    codec: VideoCodec,
    preset: crate::settings::NvencPreset,
    format: ContainerFormat,
    duration_sec: u32,
    audio_track_mode: AudioTrackMode,
    include_system_audio: bool,
    include_microphone: bool,
    audio_bitrate_kbps: u32,
    system_device_id: String,
    microphone_device_id: String,
}

impl EffectiveReplayConfig {
    fn from_engine(engine: &EngineController) -> Self {
        let r = &engine.settings.replay;
        let (nw, nh) = engine
            .selected_display_info()
            .map(|d| (d.width, d.height))
            .unwrap_or((1920, 1080));
        let (width, height) = r
            .resolution
            .resolve(nw, nh, r.custom_width, r.custom_height);
        Self {
            width,
            height,
            fps: r.fps.resolve(r.custom_fps),
            bitrate_mbps: r.bitrate_mbps,
            codec: r.codec,
            preset: r.preset,
            format: engine.settings.recording.format,
            duration_sec: r.duration_sec,
            audio_track_mode: r.audio_track_mode,
            include_system_audio: r.include_system_audio,
            include_microphone: r.include_microphone,
            audio_bitrate_kbps: r.audio_bitrate_kbps,
            system_device_id: engine.settings.audio.system_device_id.clone(),
            microphone_device_id: engine.settings.audio.mic_device_id.clone(),
        }
    }
}

struct AppUiState {
    hwnd: HWND,
    engine: EngineController,
    last_applied_replay_config: EffectiveReplayConfig,
    hotkeys: HotkeyManager,
    tray: Option<TrayIcon>,
    d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    fmt_title: IDWriteTextFormat,
    fmt_heading: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_bold: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_small_wrap: IDWriteTextFormat,
    fmt_mono: IDWriteTextFormat,
    fmt_mono_sm: IDWriteTextFormat,
    cursor_arrow: Option<HCURSOR>,
    cursor_hand: Option<HCURSOR>,
    view: View,
    filter: RecentFilter,
    hitboxes: Vec<HitBox>,
    hover_x: f32,
    hover_y: f32,
    pressed_idx: Option<usize>,
    width_dip: f32,
    height_dip: f32,
    dpi_scale: f32,
    scroll_y: f32,
    content_total_h: f32,
    listening_shortcut: Option<usize>,
    active_edit: Option<EditField>,
    edit_buf: String,
    edit_error: Option<String>,
    is_hidden: bool,
    force_exit: bool,
    toasts: ToastManager,
    toast_timer_active: bool,
    replay_done_rx:
        crossbeam_channel::Receiver<crate::error::Result<crate::replay::SavedReplayInfo>>,
    replay_done_tx: crossbeam_channel::Sender<crate::error::Result<crate::replay::SavedReplayInfo>>,
}

impl AppUiState {
    fn restore_window(&mut self, hwnd: HWND) {
        self.is_hidden = false;
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1) as u32;
        let h = (rc.bottom - rc.top).max(1) as u32;
        if self.ensure_rt().is_some() {
            self.resize(w, h);
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, true);
            let _ = UpdateWindow(hwnd);
        }
    }

    fn new(hwnd: HWND, icon: Option<HICON>) -> windows::core::Result<Self> {
        let engine = EngineController::new();
        let mut hotkeys = HotkeyManager::new(hwnd);
        let initial_shortcuts = engine.settings.general.shortcuts.clone();
        let _ = hotkeys.apply_checked(
            &initial_shortcuts,
            &crate::settings::ShortcutSettings::default(),
        );
        let tray = TrayIcon::new(hwnd, icon, "FrameVault — Ready").ok();

        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let make_fmt = |family: &str,
                        size: f32,
                        weight,
                        wrap: bool|
         -> windows::core::Result<IDWriteTextFormat> {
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
                fmt.SetParagraphAlignment(if wrap {
                    DWRITE_PARAGRAPH_ALIGNMENT_NEAR
                } else {
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER
                })?;
                fmt.SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                })?;
                Ok(fmt)
            }
        };

        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
        let dpi_scale = dpi / 96.0;
        let replay_done = crossbeam_channel::unbounded();

        let fmt_title = make_fmt("Segoe UI", 20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let fmt_heading = make_fmt("Segoe UI", 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let fmt_section = make_fmt("Segoe UI", 10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let fmt_body = make_fmt("Segoe UI", 12.5, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        let fmt_body_bold = make_fmt("Segoe UI", 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let fmt_small = make_fmt("Segoe UI", 11.2, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        let fmt_small_wrap = make_fmt("Segoe UI", 11.2, DWRITE_FONT_WEIGHT_NORMAL, true)?;
        let fmt_mono = make_fmt("Cascadia Mono", 11.8, DWRITE_FONT_WEIGHT_BOLD, false)?;
        let fmt_mono_sm = make_fmt("Cascadia Mono", 10.5, DWRITE_FONT_WEIGHT_NORMAL, false)?;

        let cursor_arrow = unsafe { LoadCursorW(None, IDC_ARROW).ok() };
        let cursor_hand = unsafe { LoadCursorW(None, IDC_HAND).ok() };

        let last_applied_replay_config = EffectiveReplayConfig::from_engine(&engine);
        Ok(Self {
            hwnd,
            engine,
            last_applied_replay_config,
            hotkeys,
            tray,
            d2d_factory,
            dwrite,
            rt: None,
            fmt_title,
            fmt_heading,
            fmt_section,
            fmt_body,
            fmt_body_bold,
            fmt_small,
            fmt_small_wrap,
            fmt_mono,
            fmt_mono_sm,
            cursor_arrow,
            cursor_hand,
            view: View::Dashboard,
            filter: RecentFilter::All,
            hitboxes: Vec::with_capacity(96),
            hover_x: -1.0,
            hover_y: -1.0,
            pressed_idx: None,
            width_dip: 1180.0,
            height_dip: 760.0,
            dpi_scale,
            scroll_y: 0.0,
            content_total_h: 0.0,
            listening_shortcut: None,
            active_edit: None,
            edit_buf: String::new(),
            edit_error: None,
            is_hidden: false,
            force_exit: false,
            toasts: ToastManager::new(),
            toast_timer_active: false,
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
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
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
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let viewport_h = (self.height_dip - STATUS_H).max(120.0);
        let max_scroll = (self.content_total_h - viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
    }

    fn invalidate(&self) {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, None, false);
        }
    }

    fn push_toast(
        &mut self,
        level: ToastLevel,
        title: impl Into<String>,
        description: impl Into<String>,
    ) {
        self.toasts.push(level, title, description);
        if !self.toast_timer_active {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_TOAST_ANIM, 16, None);
            }
            self.toast_timer_active = true;
        }
        self.invalidate();
    }

    fn stop_toast_timer_if_idle(&mut self) {
        if self.toast_timer_active && !self.toasts.has_active() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_TOAST_ANIM);
            }
            self.toast_timer_active = false;
        }
    }

    fn apply_replay_settings_if_changed(
        &mut self,
        prev_settings: crate::settings::AppSettings,
        title: &str,
        description: String,
    ) {
        let config = EffectiveReplayConfig::from_engine(&self.engine);
        if config == self.last_applied_replay_config {
            return;
        }
        let was_running = self.engine.replay_state() == EngineRunState::Active;
        if was_running {
            self.engine.restart_replay_if_enabled();
            if self.engine.replay_state() != EngineRunState::Active {
                let err = match self.engine.replay_state() {
                    EngineRunState::Error(e) => e,
                    _ => "Replay did not become active.".into(),
                };
                self.engine.settings = prev_settings;
                self.engine.restart_replay_if_enabled();
                self.push_toast(ToastLevel::Error, "Replay settings failed", err.clone());
                show_notification(NotifyKind::Error, "Replay Settings Failed", err);
                return;
            }
        }
        if let Err(e) = self.engine.save_settings() {
            self.engine.settings = prev_settings;
            if was_running {
                self.engine.restart_replay_if_enabled();
            }
            self.push_toast(ToastLevel::Error, "Failed to save setting", e.to_string());
            return;
        }
        self.last_applied_replay_config = EffectiveReplayConfig::from_engine(&self.engine);
        self.push_toast(ToastLevel::Success, title, description);
    }

    /// Saves settings only when `changed` is true and shows a toast ONLY after `save_settings()`
    /// succeeds (or an error toast if saving fails). Never emits false success notifications.
    fn apply_and_notify(
        &mut self,
        changed: bool,
        title: &str,
        description: String,
        restart_replay: bool,
    ) {
        if !changed {
            return;
        }
        match self.engine.save_settings() {
            Ok(()) => {
                if restart_replay {
                    self.engine.restart_replay_if_enabled();
                }
                self.push_toast(ToastLevel::Success, title, description);
            }
            Err(e) => {
                self.push_toast(ToastLevel::Error, "Failed to save setting", e.to_string());
            }
        }
    }

    fn update_tray_tooltip(&self) {
        if let Some(tray) = &self.tray {
            let state_label = |state: EngineRunState, active: &str| match state {
                EngineRunState::Starting => "Starting".to_string(),
                EngineRunState::Active => active.to_string(),
                EngineRunState::Stopping => "Stopping".to_string(),
                EngineRunState::Error(err) => format!("Error: {err}"),
                EngineRunState::Idle => "Idle".to_string(),
            };
            let rec = state_label(
                self.engine.recording_state(),
                &format!(
                    "Recording {}",
                    format_duration_hms(self.engine.recording_elapsed_sec())
                ),
            );
            let replay = state_label(self.engine.replay_state(), "Active");
            let tip = format!("FrameVault — Recording: {rec} | Instant Replay: {replay}");
            tray.update_tooltip(&tip);
        }
    }

    fn codec_supported(&self, codec: VideoCodec) -> bool {
        match &self.engine.nvenc {
            Ok(caps) => match codec {
                VideoCodec::H264 => caps.supports_h264,
                VideoCodec::Hevc => caps.supports_hevc,
                VideoCodec::Av1 => caps.supports_av1,
            },
            Err(_) => false,
        }
    }

    fn execute(&mut self, action: Action) {
        match action {
            Action::SwitchView(v) => {
                if self.view != v {
                    self.view = v;
                    self.scroll_y = 0.0;
                    self.listening_shortcut = None;
                    self.active_edit = None;
                    self.edit_error = None;
                }
            }
            Action::DismissToast(id) => {
                self.toasts.dismiss(id);
                if !self.toast_timer_active && self.toasts.has_active() {
                    unsafe {
                        let _ = SetTimer(self.hwnd, TIMER_TOAST_ANIM, 16, None);
                    }
                    self.toast_timer_active = true;
                }
            }
            Action::ToggleRecording => {
                let was_rec = self.engine.is_recording();
                self.engine.toggle_recording();
                let recording_state = self.engine.recording_state();
                if recording_state == EngineRunState::Active && !was_rec {
                    self.push_toast(
                        ToastLevel::Success,
                        "Recording started",
                        "Capturing full display with NVENC.",
                    );
                    show_notification(
                        NotifyKind::Recording,
                        "Recording Started",
                        "Capturing full display with NVENC.",
                    );
                } else if was_rec && !self.engine.is_recording() {
                    if let Some(err) = self.engine.last_error.clone() {
                        self.push_toast(ToastLevel::Error, "Recording failed", err.clone());
                        show_notification(NotifyKind::Error, "Recording Failed", err);
                    } else {
                        let st = self.engine.last_status.clone();
                        self.push_toast(ToastLevel::Success, "Recording saved", st.clone());
                        show_notification(NotifyKind::Success, "Recording Saved", st);
                    }
                } else if let EngineRunState::Error(err) = recording_state {
                    self.push_toast(ToastLevel::Error, "Recording failed", err.clone());
                    show_notification(NotifyKind::Error, "Recording Failed", err);
                } else if let Some(err) = self.engine.last_error.clone() {
                    self.push_toast(ToastLevel::Error, "Recording failed", err.clone());
                    show_notification(NotifyKind::Error, "Recording Failed", err);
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
                        let _ = PostMessageW(hwnd, WM_REPLAY_SAVE_DONE, WPARAM(0), LPARAM(0));
                    }
                });
                if !was_replay_enabled {
                    self.push_toast(
                        ToastLevel::Warning,
                        "Instant Replay disabled",
                        "Enable Instant Replay before saving a clip.",
                    );
                    show_notification(
                        NotifyKind::Error,
                        "Instant Replay Disabled",
                        "Enable Instant Replay before saving a clip.",
                    );
                } else if let Some(err) = self.engine.last_error.clone() {
                    self.push_toast(ToastLevel::Error, "Instant Replay failed", err.clone());
                    show_notification(NotifyKind::Error, "Instant Replay Failed", err);
                }
            }
            Action::TakeScreenshot => {
                self.engine.take_screenshot();
                if let Some(err) = self.engine.last_error.clone() {
                    self.push_toast(ToastLevel::Error, "Screenshot failed", err.clone());
                    show_notification(NotifyKind::Error, "Screenshot Failed", err);
                } else {
                    let st = self.engine.last_status.clone();
                    self.push_toast(ToastLevel::Success, "Screenshot captured", st.clone());
                    show_notification(NotifyKind::Success, "Screenshot Captured", st);
                }
            }
            Action::ToggleReplayEnabled => {
                let next = !self.engine.settings.replay.enabled;
                self.engine.set_replay_enabled(next);
                let replay_state = self.engine.replay_state();
                if next && replay_state == EngineRunState::Active {
                    self.push_toast(
                        ToastLevel::Success,
                        "Instant Replay enabled",
                        "Rolling NVENC buffer is active.",
                    );
                } else if next {
                    self.engine.settings.replay.enabled = false;
                    let msg = match replay_state {
                        EngineRunState::Error(e) => e,
                        _ => "Replay did not become active.".into(),
                    };
                    self.push_toast(ToastLevel::Error, "Instant Replay unavailable", msg.clone());
                    show_notification(NotifyKind::Error, "Instant Replay Unavailable", msg);
                } else {
                    self.push_toast(
                        ToastLevel::Warning,
                        "Instant Replay disabled",
                        "Rolling replay buffer paused.",
                    );
                }
                if !next {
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
                    let label = self.engine.displays[next].short_label();
                    self.engine.settings.selected_display =
                        self.engine.displays[next].device_name.clone();
                    self.apply_and_notify(
                        true,
                        "Display updated",
                        format!("Selected {label}."),
                        true,
                    );
                }
            }
            Action::ToggleSysAudio => {
                let next = !self.engine.settings.audio.system_enabled;
                self.engine.settings.audio.system_enabled = next;
                self.apply_and_notify(
                    true,
                    "System audio updated",
                    if next {
                        "Desktop loopback capture enabled.".into()
                    } else {
                        "Desktop loopback capture muted.".into()
                    },
                    false,
                );
            }
            Action::ToggleMicAudio => {
                let next = !self.engine.settings.audio.mic_enabled;
                self.engine.settings.audio.mic_enabled = next;
                self.apply_and_notify(
                    true,
                    "Microphone updated",
                    if next {
                        "Microphone capture enabled.".into()
                    } else {
                        "Microphone capture muted.".into()
                    },
                    false,
                );
            }
            Action::CycleSysDevice => {
                if !self.engine.output_devices.is_empty() {
                    let mut devices = vec![crate::audio::AudioDeviceInfo {
                        id: String::new(),
                        name: "Default Output Device".into(),
                        is_default: true,
                    }];
                    devices.extend(self.engine.output_devices.iter().cloned());
                    let cur = self
                        .engine
                        .output_devices
                        .iter()
                        .position(|d| d.id == self.engine.settings.audio.system_device_id)
                        .unwrap_or(0);
                    let cur = if self.engine.settings.audio.system_device_id.is_empty() {
                        0
                    } else {
                        cur + 1
                    };
                    let next = (cur + 1) % devices.len();
                    let name = devices[next].name.clone();
                    self.engine.settings.audio.system_device_id = devices[next].id.clone();
                    self.engine.settings.audio.system_device_name = name.clone();
                    self.apply_and_notify(
                        true,
                        "System audio device updated",
                        format!("Using {name}."),
                        true,
                    );
                }
            }
            Action::CycleMicDevice => {
                if !self.engine.input_devices.is_empty() {
                    let mut devices = vec![crate::audio::AudioDeviceInfo {
                        id: String::new(),
                        name: "Default Input Device".into(),
                        is_default: true,
                    }];
                    devices.extend(self.engine.input_devices.iter().cloned());
                    let cur = self
                        .engine
                        .input_devices
                        .iter()
                        .position(|d| d.id == self.engine.settings.audio.mic_device_id)
                        .unwrap_or(0);
                    let cur = if self.engine.settings.audio.mic_device_id.is_empty() {
                        0
                    } else {
                        cur + 1
                    };
                    let next = (cur + 1) % devices.len();
                    let name = devices[next].name.clone();
                    self.engine.settings.audio.mic_device_id = devices[next].id.clone();
                    self.engine.settings.audio.mic_device_name = name.clone();
                    self.apply_and_notify(
                        true,
                        "Microphone device updated",
                        format!("Using {name}."),
                        true,
                    );
                }
            }
            Action::SetSysVol(val) => {
                let v = val.clamp(0, 100);
                let changed = self.engine.settings.audio.system_volume != v;
                self.engine.settings.audio.system_volume = v;
                self.apply_and_notify(
                    changed,
                    "System volume updated",
                    format!("Master loopback gain set to {v}%."),
                    false,
                );
            }
            Action::AdjustSysVol(delta) => {
                let old = self.engine.settings.audio.system_volume;
                let v = (old as i32 + delta).clamp(0, 100) as u32;
                let changed = old != v;
                self.engine.settings.audio.system_volume = v;
                self.apply_and_notify(
                    changed,
                    "System volume updated",
                    format!("Master loopback gain set to {v}%."),
                    false,
                );
            }
            Action::SetMicVol(val) => {
                let v = val.clamp(0, 100);
                let changed = self.engine.settings.audio.mic_volume != v;
                self.engine.settings.audio.mic_volume = v;
                self.apply_and_notify(
                    changed,
                    "Microphone volume updated",
                    format!("Input microphone gain set to {v}%."),
                    false,
                );
            }
            Action::AdjustMicVol(delta) => {
                let old = self.engine.settings.audio.mic_volume;
                let v = (old as i32 + delta).clamp(0, 100) as u32;
                let changed = old != v;
                self.engine.settings.audio.mic_volume = v;
                self.apply_and_notify(
                    changed,
                    "Microphone volume updated",
                    format!("Input microphone gain set to {v}%."),
                    false,
                );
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
                    let prompt = format!("Move '{}' to the Recycle Bin?", cap.name);
                    let prompt_w = HSTRING::from(prompt);
                    let title = HSTRING::from("Delete capture");
                    let answer = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                            self.hwnd,
                            &prompt_w,
                            &title,
                            windows::Win32::UI::WindowsAndMessaging::MB_YESNO
                                | windows::Win32::UI::WindowsAndMessaging::MB_ICONQUESTION,
                        )
                    };
                    if !delete_capture_confirmed(answer) {
                        return;
                    }
                    let videos_dir =
                        Path::new(&self.engine.settings.recording.save_path).to_path_buf();
                    let screenshots_dir =
                        Path::new(&self.engine.settings.general.screenshot_path).to_path_buf();
                    match crate::storage::recent::recycle_capture(
                        &cap.path,
                        &[videos_dir, screenshots_dir],
                    ) {
                        Ok(()) => {
                            self.engine.refresh_recent();
                            self.push_toast(
                                ToastLevel::Success,
                                "Capture recycled",
                                format!("Moved {} to the Recycle Bin.", cap.name),
                            );
                        }
                        Err(e) => {
                            self.push_toast(ToastLevel::Error, "Delete failed", e.to_string());
                        }
                    }
                }
            }
            Action::SetReplayDuration(sec) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.replay.duration_sec != sec;
                self.engine.settings.replay.duration_sec = sec;
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Replay duration updated",
                        format!("Rolling buffer set to {}.", format_duration_short(sec)),
                    );
                }
            }
            Action::SetReplayResolution(r) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.replay.resolution != r;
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
                if r == ResolutionPreset::Custom {
                    // Persist preset switch silently; notify only when user clicks Apply.
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Resolution updated",
                        "Custom replay resolution selected.".into(),
                    );
                } else {
                    if changed {
                        self.apply_replay_settings_if_changed(
                            prev,
                            "Resolution updated",
                            format!("Replay resolution set to {}.", r.label()),
                        );
                    }
                }
            }
            Action::SetReplayFps(f) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.replay.fps != f;
                self.engine.settings.replay.fps = f;
                if f != FpsPreset::Custom && self.active_edit == Some(EditField::ReplayCustomFps) {
                    self.active_edit = None;
                }
                self.edit_error = None;
                if f == FpsPreset::Custom {
                    // Reveal Custom FPS editor; notify only when user clicks Apply / Enter.
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Frame rate updated",
                        "Custom replay FPS selected.".into(),
                    );
                } else {
                    if changed {
                        self.apply_replay_settings_if_changed(
                            prev,
                            "Frame rate updated",
                            format!(
                                "Replay frame rate set to {} FPS.",
                                f.resolve(self.engine.settings.replay.custom_fps)
                            ),
                        );
                    }
                }
            }
            Action::AdjustReplayCustomFps(delta) => {
                let prev = self.engine.settings.clone();
                let v =
                    (self.engine.settings.replay.custom_fps as i32 + delta).clamp(15, 240) as u32;
                let changed = self.engine.settings.replay.custom_fps != v;
                self.engine.settings.replay.custom_fps = v;
                self.edit_error = None;
                if self.active_edit == Some(EditField::ReplayCustomFps) {
                    self.edit_buf = v.to_string();
                }
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Frame rate updated",
                        format!("Custom FPS set to {v}."),
                    );
                }
            }
            Action::AdjustReplayBitrate(delta) => {
                let prev = self.engine.settings.clone();
                let old = self.engine.settings.replay.bitrate_mbps;
                let v = (old as i32 + delta).clamp(
                    MIN_REPLAY_BITRATE_MBPS as i32,
                    MAX_REPLAY_BITRATE_MBPS as i32,
                ) as u32;
                let changed = old != v;
                self.engine.settings.replay.bitrate_mbps = v;
                if self.active_edit == Some(EditField::ReplayBitrate) {
                    self.edit_buf = v.to_string();
                }
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Bitrate updated",
                        format!("Replay bitrate set to {v} Mbps."),
                    );
                }
            }
            Action::SetReplayCodec(c) => {
                if !self.codec_supported(c) {
                    self.push_toast(
                        ToastLevel::Warning,
                        "Codec unavailable",
                        format!("{} is not supported by this GPU.", c.label()),
                    );
                } else {
                    let prev = self.engine.settings.clone();
                    let changed = self.engine.settings.replay.codec != c;
                    self.engine.settings.replay.codec = c;
                    if changed {
                        self.apply_replay_settings_if_changed(
                            prev,
                            "Video codec updated",
                            format!("{} is now selected.", c.label()),
                        );
                    }
                }
            }
            Action::SetReplayAudioTrack(m) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.replay.audio_track_mode != m;
                self.engine.settings.replay.audio_track_mode = m;
                let desc = match m {
                    AudioTrackMode::SingleMixed => "Single mixed audio track enabled.",
                    AudioTrackMode::SeparateTracks => "Separate audio tracks enabled.",
                };
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Audio track mode updated",
                        desc.into(),
                    );
                }
            }
            Action::SetReplayAudioBitrate(kbps) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.replay.audio_bitrate_kbps != kbps;
                self.engine.settings.replay.audio_bitrate_kbps = kbps;
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Audio bitrate updated",
                        format!("AAC-LC bitrate set to {kbps} kbps."),
                    );
                }
            }
            Action::ToggleReplayIncludeSys => {
                let prev = self.engine.settings.clone();
                let next = !self.engine.settings.replay.include_system_audio;
                self.engine.settings.replay.include_system_audio = next;
                self.apply_replay_settings_if_changed(
                    prev,
                    "Replay audio updated",
                    if next {
                        "System audio included in replays.".into()
                    } else {
                        "System audio excluded from replays.".into()
                    },
                );
            }
            Action::ToggleReplayIncludeMic => {
                let prev = self.engine.settings.clone();
                let next = !self.engine.settings.replay.include_microphone;
                self.engine.settings.replay.include_microphone = next;
                self.apply_replay_settings_if_changed(
                    prev,
                    "Replay audio updated",
                    if next {
                        "Microphone included in replays.".into()
                    } else {
                        "Microphone excluded from replays.".into()
                    },
                );
            }
            Action::SetRecResolution(r) => {
                let changed = self.engine.settings.recording.resolution != r;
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
                if r == ResolutionPreset::Custom {
                    let _ = self.engine.save_settings();
                } else {
                    self.apply_and_notify(
                        changed,
                        "Resolution updated",
                        format!("Recording resolution set to {}.", r.label()),
                        false,
                    );
                }
            }
            Action::SetRecFps(f) => {
                let changed = self.engine.settings.recording.fps != f;
                self.engine.settings.recording.fps = f;
                if f != FpsPreset::Custom && self.active_edit == Some(EditField::RecCustomFps) {
                    self.active_edit = None;
                }
                self.edit_error = None;
                if f == FpsPreset::Custom {
                    let _ = self.engine.save_settings();
                } else {
                    self.apply_and_notify(
                        changed,
                        "Frame rate updated",
                        format!(
                            "Recording frame rate set to {} FPS.",
                            f.resolve(self.engine.settings.recording.custom_fps)
                        ),
                        false,
                    );
                }
            }
            Action::AdjustRecCustomFps(delta) => {
                let v = (self.engine.settings.recording.custom_fps as i32 + delta).clamp(15, 240)
                    as u32;
                let changed = self.engine.settings.recording.custom_fps != v;
                self.engine.settings.recording.custom_fps = v;
                self.edit_error = None;
                if self.active_edit == Some(EditField::RecCustomFps) {
                    self.edit_buf = v.to_string();
                }
                self.apply_and_notify(
                    changed,
                    "Frame rate updated",
                    format!("Custom FPS set to {v}."),
                    false,
                );
            }
            Action::FocusEdit(field) => {
                if self.active_edit != Some(field) {
                    self.commit_active_edit();
                    self.active_edit = Some(field);
                    self.edit_buf = self.field_current_text(field);
                    self.edit_error = None;
                    self.listening_shortcut = None;
                }
            }
            Action::ApplyCustomInputs(is_replay) => {
                let had_edit = self.active_edit.is_some();
                if had_edit {
                    self.commit_active_edit();
                } else if is_replay {
                    let prev = self.engine.settings.clone();
                    let (w, h) = (
                        self.engine.settings.replay.custom_width,
                        self.engine.settings.replay.custom_height,
                    );
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Settings applied",
                        format!("Replay profile updated ({w} × {h})."),
                    );
                }
            }
            Action::AdjustRecBitrate(delta) => {
                let old = self.engine.settings.recording.bitrate_mbps;
                let v = (old as i32 + delta).clamp(
                    MIN_RECORD_BITRATE_MBPS as i32,
                    MAX_RECORD_BITRATE_MBPS as i32,
                ) as u32;
                let changed = old != v;
                self.engine.settings.recording.bitrate_mbps = v;
                if self.active_edit == Some(EditField::RecBitrate) {
                    self.edit_buf = v.to_string();
                }
                self.apply_and_notify(
                    changed,
                    "Bitrate updated",
                    format!("Recording bitrate set to {v} Mbps."),
                    false,
                );
            }
            Action::SetRecCodec(c) => {
                if !self.codec_supported(c) {
                    self.push_toast(
                        ToastLevel::Warning,
                        "Codec unavailable",
                        format!("{} is not supported by this GPU.", c.label()),
                    );
                } else {
                    let changed = self.engine.settings.recording.codec != c;
                    self.engine.settings.recording.codec = c;
                    self.apply_and_notify(
                        changed,
                        "Video codec updated",
                        format!("{} is now selected.", c.label()),
                        false,
                    );
                }
            }
            Action::SetRecFormat(f) => {
                let prev = self.engine.settings.clone();
                let changed = self.engine.settings.recording.format != f;
                self.engine.settings.recording.format = f;
                if changed {
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Recording format updated",
                        format!("{} container selected.", f.label()),
                    );
                }
            }
            Action::BrowseRecPath => {
                if let Some(path) = pick_folder_dialog(self.hwnd, "Select Recording Save Location")
                {
                    let changed = self.engine.settings.recording.save_path != path;
                    self.engine.settings.recording.save_path = path.clone();
                    self.apply_and_notify(
                        changed,
                        "Save location updated",
                        format!("Recordings saved to {path}."),
                        false,
                    );
                    self.engine.refresh_recent();
                }
            }
            Action::OpenRecPath => {
                let _ = std::fs::create_dir_all(&self.engine.settings.recording.save_path);
                shell_open(&self.engine.settings.recording.save_path);
            }
            Action::ToggleStartWithWindows => {
                let next = !self.engine.settings.general.start_with_windows;
                self.engine.settings.general.start_with_windows = next;
                self.apply_and_notify(
                    true,
                    "Startup setting updated",
                    if next {
                        "FrameVault will launch with Windows.".into()
                    } else {
                        "Automatic Windows startup disabled.".into()
                    },
                    false,
                );
            }
            Action::ToggleMinimizeToTray => {
                let next = !self.engine.settings.general.minimize_to_tray;
                self.engine.settings.general.minimize_to_tray = next;
                self.apply_and_notify(
                    true,
                    "Tray behavior updated",
                    if next {
                        "Closing window minimizes to system tray.".into()
                    } else {
                        "Closing window exits FrameVault.".into()
                    },
                    false,
                );
            }
            Action::BrowseShotPath => {
                if let Some(path) = pick_folder_dialog(self.hwnd, "Select Screenshot Save Location")
                {
                    let changed = self.engine.settings.general.screenshot_path != path;
                    self.engine.settings.general.screenshot_path = path.clone();
                    self.apply_and_notify(
                        changed,
                        "Screenshot folder updated",
                        format!("Screenshots saved to {path}."),
                        false,
                    );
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
                let previous = self.engine.settings.general.shortcuts.clone();
                let next = crate::settings::ShortcutSettings::default();
                self.listening_shortcut = None;
                match self.hotkeys.apply_checked(&next, &previous) {
                    Ok(()) => {
                        self.engine.settings.general.shortcuts = next;
                        self.apply_and_notify(
                            true,
                            "Shortcuts reset",
                            "Global keyboard shortcuts restored to defaults.".into(),
                            false,
                        );
                    }
                    Err(e) => {
                        self.push_toast(ToastLevel::Error, "Shortcut update failed", e.to_string())
                    }
                }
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
            self.listening_shortcut = None;
            self.invalidate();
            return true;
        }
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
            let mut next = self.engine.settings.general.shortcuts.clone();
            let label = match idx {
                0 => {
                    next.record = spec.clone();
                    "Start / Stop Recording"
                }
                1 => {
                    next.save_replay = spec.clone();
                    "Save Instant Replay"
                }
                2 => {
                    next.screenshot = spec.clone();
                    "Take Screenshot"
                }
                3 => {
                    next.toggle_mic = spec.clone();
                    "Toggle Microphone"
                }
                _ => {
                    next.toggle_replay = spec.clone();
                    "Toggle Instant Replay"
                }
            };
            let previous = self.engine.settings.general.shortcuts.clone();
            match self.hotkeys.apply_checked(&next, &previous) {
                Ok(()) => {
                    self.engine.settings.general.shortcuts = next;
                    self.apply_and_notify(
                        true,
                        "Shortcut updated",
                        format!("{label} bound to {spec}."),
                        false,
                    );
                }
                Err(e) => {
                    self.engine.settings.general.shortcuts = previous;
                    self.push_toast(
                        ToastLevel::Error,
                        "Shortcut update failed",
                        format!("Could not bind {label}: {e}"),
                    );
                }
            }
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
        let content_w = (w - RAIL_W).max(360.0);
        let content_h = (h - STATUS_H).max(200.0);

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&BG_APP));

            // Left navigation rail (fixed)
            fill_rect(&rt, rect(0.0, 0.0, RAIL_W, content_h), BG_CHROME);
            fill_rect(
                &rt,
                rect(RAIL_W - 1.0, 0.0, RAIL_W, content_h),
                BORDER_SUBTLE,
            );
            self.draw_nav_rail(&rt, content_h);

            // Clipped scrollable content region
            let clip = rect(content_x, 0.0, w, content_h);
            rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let pad_x = CONTENT_PAD_X.min((content_w * 0.05).max(16.0));
            let vx = content_x + pad_x;
            let vw = (content_w - pad_x * 2.0).max(320.0);
            let start_y = CONTENT_PAD_Y - self.scroll_y;

            let end_y = match self.view {
                View::Dashboard => {
                    self.draw_dashboard(&rt, vx, start_y, vw, content_h - CONTENT_PAD_Y * 2.0)
                }
                View::Replay => self.draw_replay_settings(&rt, vx, start_y, vw),
                View::Recording => self.draw_recording_settings(&rt, vx, start_y, vw),
                View::Audio => self.draw_audio_settings(&rt, vx, start_y, vw),
                View::General => self.draw_general_settings(&rt, vx, start_y, vw),
            };
            self.content_total_h = (end_y + self.scroll_y + CONTENT_PAD_Y).max(content_h);
            self.clamp_scroll();

            // Subtle scroll indicator when scrollable
            if self.content_total_h > content_h + 2.0 {
                let track_h = content_h - 16.0;
                let thumb_h = (track_h * (content_h / self.content_total_h)).clamp(28.0, track_h);
                let max_scroll = (self.content_total_h - content_h).max(1.0);
                let thumb_y = 8.0 + (track_h - thumb_h) * (self.scroll_y / max_scroll);
                fill_round(
                    &rt,
                    rect(w - 6.0, thumb_y, w - 2.0, thumb_y + thumb_h),
                    2.0,
                    rgba(255, 255, 255, 0.14),
                );
            }

            rt.PopAxisAlignedClip();

            // Bottom status bar (fixed)
            self.draw_status_bar(&rt, w, h);

            // Global top-right toast notifications (rendered above everything)
            self.draw_toasts(&rt, w);

            let res = rt.EndDraw(None, None);
            if res.is_err() {
                self.rt = None;
            }
        }
    }

    fn draw_nav_rail(&mut self, rt: &ID2D1HwndRenderTarget, rail_h: f32) {
        // Brand header
        draw_logo(rt, 18.0, 18.0, 30.0);
        draw_text(
            rt,
            &self.fmt_heading,
            "FrameVault",
            rect(56.0, 16.0, RAIL_W - 14.0, 36.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            "NVIDIA NVENC",
            rect(56.0, 34.0, RAIL_W - 14.0, 48.0),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        // Nav sections
        draw_text(
            rt,
            &self.fmt_section,
            "CAPTURE",
            rect(18.0, 68.0, RAIL_W - 18.0, 84.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_nav_item(rt, View::Dashboard, "Dashboard", 88.0);

        draw_text(
            rt,
            &self.fmt_section,
            "SETTINGS",
            rect(18.0, 138.0, RAIL_W - 18.0, 154.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_nav_item(rt, View::Replay, "Instant Replay", 158.0);
        self.draw_nav_item(rt, View::Recording, "Recording", 196.0);
        self.draw_nav_item(rt, View::Audio, "Audio", 234.0);
        self.draw_nav_item(rt, View::General, "General", 272.0);

        // Compact NVIDIA GPU & System Telemetry Card pinned to bottom
        let card_h = 168.0;
        let show_ver = rail_h >= 540.0;
        let bottom_pad = if show_ver { 28.0 } else { 10.0 };
        let fy = (rail_h - card_h - bottom_pad).max(310.0);
        let card_r = rect(12.0, fy, RAIL_W - 12.0, (fy + card_h).min(rail_h - 6.0));
        fill_round(rt, card_r, RADIUS_MD, BG_PANEL);
        stroke_round(rt, card_r, RADIUS_MD, BORDER, 1.0);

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

        fill_circle(
            rt,
            card_r.left + 14.0,
            card_r.top + 18.0,
            3.5,
            if self.engine.nvenc.is_ok() {
                ACCENT
            } else {
                REC
            },
        );
        draw_text(
            rt,
            &self.fmt_small,
            &gpu_label,
            rect(
                card_r.left + 23.0,
                card_r.top + 8.0,
                card_r.right - 10.0,
                card_r.top + 28.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        fill_rect(
            rt,
            rect(
                card_r.left + 10.0,
                card_r.top + 32.0,
                card_r.right - 10.0,
                card_r.top + 33.0,
            ),
            BORDER_SUBTLE,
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

        let mut ry = card_r.top + 38.0;
        for (lbl, val) in rows {
            if ry + 16.0 > card_r.bottom - 14.0 {
                break;
            }
            draw_text(
                rt,
                &self.fmt_small,
                lbl,
                rect(card_r.left + 12.0, ry, card_r.left + 84.0, ry + 18.0),
                TEXT_MUTED,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            draw_text(
                rt,
                &self.fmt_mono_sm,
                &val,
                rect(card_r.left + 74.0, ry, card_r.right - 12.0, ry + 18.0),
                TEXT_SECONDARY,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            );
            ry += 19.0;
        }

        // Subtle VRAM bar at bottom of telemetry card
        if let (Some(u), Some(t)) = (gpu_tel.vram_used_mb, gpu_tel.vram_total_mb) {
            if t > 0 && !stale {
                let frac = (u as f32 / t as f32).clamp(0.0, 1.0);
                let bx = card_r.left + 12.0;
                let bw = card_r.right - card_r.left - 24.0;
                let by = card_r.bottom - 10.0;
                fill_round(rt, rect(bx, by, bx + bw, by + 3.0), 1.5, BG_INPUT);
                fill_round(rt, rect(bx, by, bx + bw * frac, by + 3.0), 1.5, ACCENT);
            }
        }

        if show_ver {
            draw_text(
                rt,
                &self.fmt_mono_sm,
                "v1.0.1 · Local Only",
                rect(16.0, rail_h - 22.0, RAIL_W - 16.0, rail_h - 4.0),
                TEXT_MUTED,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
        }
    }

    fn draw_nav_item(&mut self, rt: &ID2D1HwndRenderTarget, v: View, label: &str, y: f32) {
        let r = rect(10.0, y, RAIL_W - 10.0, y + 34.0);
        let active = self.view == v;
        let hovered = hit(r, self.hover_x, self.hover_y);

        if active {
            fill_round(rt, r, RADIUS_SM, ACCENT_SOFT);
            stroke_round(rt, r, RADIUS_SM, ACCENT_BORDER, 1.0);
            fill_round(rt, rect(10.0, y + 8.0, 13.0, y + 26.0), 1.5, ACCENT);
        } else if hovered {
            fill_round(rt, r, RADIUS_SM, rgba(255, 255, 255, 0.04));
        }

        let icon_color = if active {
            ACCENT
        } else if hovered {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        draw_nav_icon(rt, v, 24.0, y + 17.0, icon_color);

        draw_text(
            rt,
            if active {
                &self.fmt_body_bold
            } else {
                &self.fmt_body
            },
            label,
            rect(42.0, y, RAIL_W - 50.0, y + 34.0),
            if active {
                TEXT_PRIMARY
            } else if hovered {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        if v == View::Replay {
            let on = self.engine.is_replay_running();
            let badge_r = rect(RAIL_W - 48.0, y + 9.0, RAIL_W - 18.0, y + 25.0);
            fill_round(rt, badge_r, 3.0, if on { ACCENT_SOFT } else { BG_INPUT });
            stroke_round(
                rt,
                badge_r,
                3.0,
                if on { ACCENT_BORDER } else { BORDER_SUBTLE },
                1.0,
            );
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
            overlay: false,
        });
    }

    fn draw_header(
        &self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        subtitle: &str,
    ) -> f32 {
        draw_text(
            rt,
            &self.fmt_title,
            title,
            rect(x, y, x + w - 210.0, y + 26.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            subtitle,
            rect(x, y + 26.0, x + w - 210.0, y + 44.0),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let is_rec = self.engine.is_recording();
        let badge_r = rect(x + w - 196.0, y + 8.0, x + w, y + 36.0);
        fill_round(
            rt,
            badge_r,
            RADIUS_SM,
            if is_rec { REC_SOFT } else { BG_PANEL },
        );
        stroke_round(
            rt,
            badge_r,
            RADIUS_SM,
            if is_rec { REC_BORDER } else { BORDER },
            1.0,
        );
        fill_circle(
            rt,
            badge_r.left + 14.0,
            (badge_r.top + badge_r.bottom) * 0.5,
            3.5,
            if is_rec {
                REC
            } else if self.engine.nvenc.is_ok() {
                ACCENT
            } else {
                REC
            },
        );
        let badge_text = if is_rec {
            format!(
                "REC · {}",
                format_duration_hms(self.engine.recording_elapsed_sec())
            )
        } else if self.engine.nvenc.is_err() {
            "NVENC Unavailable".to_string()
        } else {
            "Standby · Ready".to_string()
        };
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &badge_text,
            rect(
                badge_r.left + 25.0,
                badge_r.top,
                badge_r.right - 10.0,
                badge_r.bottom,
            ),
            if is_rec { REC_TEXT } else { TEXT_SECONDARY },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        fill_rect(rt, rect(x, y + 54.0, x + w, y + 55.0), BORDER_SUBTLE);
        y + 72.0
    }

    fn draw_card_header(
        &self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        right_label: Option<&str>,
    ) -> f32 {
        draw_text(
            rt,
            &self.fmt_section,
            title,
            rect(x, y, x + w - 160.0, y + 18.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        if let Some(rl) = right_label {
            draw_text(
                rt,
                &self.fmt_mono_sm,
                rl,
                rect(x + w - 200.0, y, x + w, y + 18.0),
                TEXT_SECONDARY,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            );
        }
        y + 24.0
    }

    fn draw_card_shell(&self, rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F) {
        fill_round(rt, r, RADIUS_MD, BG_PANEL);
        stroke_round(rt, r, RADIUS_MD, BORDER, 1.0);
    }

    fn draw_dashboard(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        avail_h: f32,
    ) -> f32 {
        let mut cy = self.draw_header(
            rt,
            x,
            y,
            w,
            "Dashboard",
            "Capture Everything. Keep Every Moment.",
        );

        if let Some(err) = self.engine.last_error.clone() {
            let er = rect(x, cy, x + w, cy + 36.0);
            fill_round(rt, er, RADIUS_SM, REC_SOFT);
            stroke_round(rt, er, RADIUS_SM, REC_BORDER, 1.0);
            draw_text(
                rt,
                &self.fmt_small,
                &err,
                rect(er.left + 14.0, er.top, er.right - 14.0, er.bottom),
                REC_TEXT,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            cy += 48.0;
        }

        // Primary Hero Action Bar
        let gap = SPACE_MD;
        let rec_w = (w - gap * 2.0) * 0.44;
        let side_w = (w - gap * 2.0 - rec_w) * 0.5;
        let btn_h = 72.0;

        // Start / Stop Recording (primary selective green / red CTA)
        let is_rec = self.engine.is_recording();
        let r_rec = rect(x, cy, x + rec_w, cy + btn_h);
        let rec_hov = hit(r_rec, self.hover_x, self.hover_y);
        let rec_bg = if is_rec {
            if rec_hov {
                REC_HOVER
            } else {
                REC
            }
        } else if rec_hov {
            ACCENT_HOVER
        } else {
            ACCENT
        };
        let rec_fg = if is_rec { WHITE } else { TEXT_DARK };
        fill_round(rt, r_rec, RADIUS_MD, rec_bg);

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
        fill_circle(rt, r_rec.left + 22.0, r_rec.top + 26.0, 5.5, rec_fg);
        draw_text(
            rt,
            &self.fmt_heading,
            if is_rec {
                "Stop Recording"
            } else {
                "Start Recording"
            },
            rect(
                r_rec.left + 36.0,
                r_rec.top + 14.0,
                r_rec.right - 84.0,
                r_rec.top + 38.0,
            ),
            rec_fg,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &rec_meta,
            rect(
                r_rec.left + 36.0,
                r_rec.top + 38.0,
                r_rec.right - 84.0,
                r_rec.bottom - 12.0,
            ),
            with_alpha(rec_fg, 0.85),
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_kbd(
            rt,
            r_rec.right - 78.0,
            r_rec.top + 25.0,
            64.0,
            &self.engine.settings.general.shortcuts.record.clone(),
            true,
        );
        self.hitboxes.push(HitBox {
            rect: r_rec,
            action: Action::ToggleRecording,
            overlay: false,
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
            RADIUS_MD,
            if rep_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            r_rep,
            RADIUS_MD,
            if rep_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_body_bold,
            "Save Replay",
            rect(
                r_rep.left + 16.0,
                r_rep.top + 16.0,
                r_rep.right - 16.0,
                r_rep.top + 38.0,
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
                r_rep.left + 16.0,
                r_rep.top + 38.0,
                r_rep.right - 16.0,
                r_rep.bottom - 14.0,
            ),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_rep,
            action: Action::SaveReplay,
            overlay: false,
        });

        // Screenshot
        let r_shot = rect(r_rep.right + gap, cy, x + w, cy + btn_h);
        let shot_hov = hit(r_shot, self.hover_x, self.hover_y);
        fill_round(
            rt,
            r_shot,
            RADIUS_MD,
            if shot_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            r_shot,
            RADIUS_MD,
            if shot_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_body_bold,
            "Screenshot",
            rect(
                r_shot.left + 16.0,
                r_shot.top + 16.0,
                r_shot.right - 16.0,
                r_shot.top + 38.0,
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
                r_shot.left + 16.0,
                r_shot.top + 38.0,
                r_shot.right - 16.0,
                r_shot.bottom - 14.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_shot,
            action: Action::TakeScreenshot,
            overlay: false,
        });

        cy += btn_h + SPACE_LG;

        // 4 Overview Cards
        let tile_w = (w - gap * 3.0) / 4.0;
        let tile_h = 92.0;

        // Card 1: Instant Replay
        let t1 = rect(x, cy, x + tile_w, cy + tile_h);
        self.draw_card_shell(rt, t1);
        draw_text(
            rt,
            &self.fmt_section,
            "INSTANT REPLAY",
            rect(
                t1.left + 14.0,
                t1.top + 10.0,
                t1.right - 52.0,
                t1.top + 28.0,
            ),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.draw_toggle(
            rt,
            t1.right - 48.0,
            t1.top + 11.0,
            true,
            self.engine.settings.replay.enabled,
            Action::ToggleReplayEnabled,
        );
        draw_text(
            rt,
            &self.fmt_title,
            &format_duration_short(self.engine.settings.replay.duration_sec),
            rect(
                t1.left + 14.0,
                t1.top + 32.0,
                t1.right - 14.0,
                t1.top + 60.0,
            ),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let buf_note = if let Some(rep) = &self.engine.replay {
            format!(
                "{}s buffered · {} MB",
                rep.buffered_seconds(),
                rep.buffer_disk_mb()
            )
        } else {
            "Buffer paused".to_string()
        };
        draw_text(
            rt,
            &self.fmt_small,
            &buf_note,
            rect(
                t1.left + 14.0,
                t1.bottom - 26.0,
                t1.right - 14.0,
                t1.bottom - 8.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        // Card 2: Display
        let t2 = rect(t1.right + gap, cy, t1.right + gap + tile_w, cy + tile_h);
        let t2_hov = hit(t2, self.hover_x, self.hover_y);
        fill_round(
            rt,
            t2,
            RADIUS_MD,
            if t2_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            t2,
            RADIUS_MD,
            if t2_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_section,
            "DISPLAY",
            rect(
                t2.left + 14.0,
                t2.top + 10.0,
                t2.right - 14.0,
                t2.top + 28.0,
            ),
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
                t2.left + 14.0,
                t2.top + 34.0,
                t2.right - 14.0,
                t2.top + 58.0,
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
                "Full display capture"
            },
            rect(
                t2.left + 14.0,
                t2.bottom - 26.0,
                t2.right - 14.0,
                t2.bottom - 8.0,
            ),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: t2,
            action: Action::CycleDisplay,
            overlay: false,
        });

        // Card 3: Capture Profile
        let t3 = rect(t2.right + gap, cy, t2.right + gap + tile_w, cy + tile_h);
        let t3_hov = hit(t3, self.hover_x, self.hover_y);
        fill_round(
            rt,
            t3,
            RADIUS_MD,
            if t3_hov { BG_PANEL_HOVER } else { BG_PANEL },
        );
        stroke_round(
            rt,
            t3,
            RADIUS_MD,
            if t3_hov { BORDER_STRONG } else { BORDER },
            1.0,
        );
        draw_text(
            rt,
            &self.fmt_section,
            "CAPTURE PROFILE",
            rect(
                t3.left + 14.0,
                t3.top + 10.0,
                t3.right - 14.0,
                t3.top + 28.0,
            ),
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
                t3.left + 14.0,
                t3.top + 34.0,
                t3.right - 14.0,
                t3.top + 58.0,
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
                t3.left + 14.0,
                t3.bottom - 26.0,
                t3.right - 14.0,
                t3.bottom - 8.0,
            ),
            TEXT_SECONDARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: t3,
            action: Action::SwitchView(View::Recording),
            overlay: false,
        });

        // Card 4: Audio Mix
        let t4 = rect(t3.right + gap, cy, x + w, cy + tile_h);
        self.draw_card_shell(rt, t4);
        draw_text(
            rt,
            &self.fmt_section,
            "AUDIO MIX",
            rect(
                t4.left + 14.0,
                t4.top + 10.0,
                t4.right - 14.0,
                t4.top + 28.0,
            ),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        let sys_on = self.engine.settings.audio.system_enabled;
        let mic_on = self.engine.settings.audio.mic_enabled;
        let r_sys = rect(
            t4.left + 14.0,
            t4.top + 34.0,
            t4.right - 14.0,
            t4.top + 56.0,
        );
        fill_circle(
            rt,
            r_sys.left + 5.0,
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
            rect(r_sys.left + 15.0, r_sys.top, r_sys.right, r_sys.bottom),
            if sys_on { TEXT_PRIMARY } else { TEXT_MUTED },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_sys,
            action: Action::ToggleSysAudio,
            overlay: false,
        });

        let r_mic = rect(
            t4.left + 14.0,
            t4.top + 58.0,
            t4.right - 14.0,
            t4.top + 80.0,
        );
        fill_circle(
            rt,
            r_mic.left + 5.0,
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
            rect(r_mic.left + 15.0, r_mic.top, r_mic.right, r_mic.bottom),
            if mic_on { TEXT_PRIMARY } else { TEXT_MUTED },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        self.hitboxes.push(HitBox {
            rect: r_mic,
            action: Action::ToggleMicAudio,
            overlay: false,
        });

        cy += tile_h + SPACE_LG;

        // Recent Captures Card
        let list_bottom = (y + avail_h).max(cy + 180.0);
        let panel_r = rect(x, cy, x + w, list_bottom);
        self.draw_card_shell(rt, panel_r);
        draw_text(
            rt,
            &self.fmt_heading,
            "Recent Captures",
            rect(x + 16.0, cy + 12.0, x + 220.0, cy + 36.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let filters = [
            (RecentFilter::All, "All", 46.0),
            (RecentFilter::Recording, "Recordings", 82.0),
            (RecentFilter::Replay, "Replays", 64.0),
            (RecentFilter::Screenshot, "Screenshots", 86.0),
        ];
        let seg_total: f32 = filters.iter().map(|f| f.2).sum::<f32>() + 12.0;
        let seg_x = x + w - 16.0 - seg_total;
        fill_round(
            rt,
            rect(seg_x - 3.0, cy + 10.0, x + w - 13.0, cy + 38.0),
            RADIUS_SM,
            BG_INPUT,
        );
        let mut fx = seg_x;
        for (f, label, fw) in filters {
            let fr = rect(fx, cy + 13.0, fx + fw, cy + 35.0);
            let active = self.filter == f;
            self.draw_seg(rt, fr, label, active, true, Action::SetRecentFilter(f));
            fx += fw + 4.0;
        }
        fill_rect(rt, rect(x, cy + 48.0, x + w, cy + 49.0), BORDER_SUBTLE);

        let items = self.filtered_recent();
        let row_h = 42.0;
        let max_rows = ((list_bottom - (cy + 52.0)) / row_h).floor().max(1.0) as usize;
        if items.is_empty() {
            draw_text(
                rt,
                &self.fmt_body,
                "No captures yet. Start recording, save a replay, or take a screenshot.",
                rect(x + 16.0, cy + 60.0, x + w - 16.0, cy + 120.0),
                TEXT_MUTED,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
        } else {
            for (i, cap) in items.iter().take(max_rows).enumerate() {
                let ry = cy + 50.0 + i as f32 * row_h;
                let rr = rect(x + 1.0, ry, x + w - 1.0, ry + row_h);
                if hit(rr, self.hover_x, self.hover_y) {
                    fill_rect(rt, rr, BG_PANEL_HOVER);
                }
                let (pill_bg, pill_fg) = match cap.kind {
                    CaptureKind::Recording => (REC_SOFT, REC_TEXT),
                    CaptureKind::Replay => (ACCENT_SOFT, ACCENT),
                    CaptureKind::Screenshot => (AMBER_SOFT, AMBER),
                };
                let pr = rect(x + 16.0, ry + 11.0, x + 78.0, ry + 31.0);
                fill_round(rt, pr, 4.0, pill_bg);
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
                    rect(x + 90.0, ry, x + w - 310.0, ry + row_h),
                    TEXT_PRIMARY,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                );
                draw_text(
                    rt,
                    &self.fmt_mono_sm,
                    &cap.size_display(),
                    rect(x + w - 304.0, ry, x + w - 226.0, ry + row_h),
                    TEXT_SECONDARY,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                );
                draw_text(
                    rt,
                    &self.fmt_small,
                    &cap.age_display(),
                    rect(x + w - 222.0, ry, x + w - 156.0, ry + row_h),
                    TEXT_MUTED,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                );

                self.draw_btn(
                    rt,
                    rect(x + w - 148.0, ry + 7.0, x + w - 102.0, ry + 35.0),
                    "Open",
                    false,
                    Action::OpenCapture(i),
                );
                self.draw_btn(
                    rt,
                    rect(x + w - 98.0, ry + 7.0, x + w - 52.0, ry + 35.0),
                    "Folder",
                    false,
                    Action::OpenCaptureFolder(i),
                );
                self.draw_btn(
                    rt,
                    rect(x + w - 48.0, ry + 7.0, x + w - 14.0, ry + 35.0),
                    "Del",
                    false,
                    Action::DeleteCapture(i),
                );

                if i + 1 < items.len().min(max_rows) {
                    fill_rect(
                        rt,
                        rect(x + 16.0, ry + row_h - 1.0, x + w - 16.0, ry + row_h),
                        BORDER_SUBTLE,
                    );
                }
            }
        }
        list_bottom
    }

    fn draw_replay_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = self.draw_header(
            rt,
            x,
            y,
            w,
            "Instant Replay",
            "Disk-backed segmented NVENC rolling buffer with hard save boundaries.",
        );

        // Card 1: Buffer Control
        let dur = self.engine.settings.replay.duration_sec;
        let est_mb = self.engine.settings.estimated_replay_disk_mb();
        let est_str = format!("~{est_mb} MB disk");
        cy = self.draw_card_header(rt, x, cy, w, "BUFFER CONTROL", Some(&est_str));
        let c1_h = CARD_ROW_H + 68.0;
        let c1 = rect(x, cy, x + w, cy + c1_h);
        self.draw_card_shell(rt, c1);

        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Enable Instant Replay",
            "Continuously buffer gameplay via NVENC hardware encoding",
            true,
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 56.0,
                    r.top + 15.0,
                    false,
                    ui.engine.settings.replay.enabled,
                    Action::ToggleReplayEnabled,
                );
            },
        );
        let ry = cy + CARD_ROW_H;
        draw_text(
            rt,
            &self.fmt_body_bold,
            "Replay Duration",
            rect(x + 16.0, ry + 8.0, x + 220.0, ry + 28.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_mono_sm,
            &format!("{} rolling window", format_duration_short(dur)),
            rect(x + w - 200.0, ry + 8.0, x + w - 16.0, ry + 28.0),
            ACCENT,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        );
        let seg_count = REPLAY_DURATION_PRESETS_SEC.len() as f32;
        let seg_w = ((w - 32.0) - (seg_count - 1.0) * 4.0) / seg_count;
        fill_round(
            rt,
            rect(x + 13.0, ry + 32.0, x + w - 13.0, ry + 62.0),
            RADIUS_SM,
            BG_INPUT,
        );
        let mut px = x + 16.0;
        for &sec in REPLAY_DURATION_PRESETS_SEC {
            let pr = rect(px, ry + 35.0, px + seg_w, ry + 59.0);
            self.draw_seg(
                rt,
                pr,
                &format_duration_short(sec),
                dur == sec,
                true,
                Action::SetReplayDuration(sec),
            );
            px += seg_w + 4.0;
        }
        cy += c1_h + SPACE_LG;

        // Card 2: Video Quality
        cy = self.draw_card_header(rt, x, cy, w, "VIDEO QUALITY", Some("NVENC Hardware"));
        let has_custom_res = self.engine.settings.replay.resolution == ResolutionPreset::Custom;
        let has_custom_fps = self.engine.settings.replay.fps == FpsPreset::Custom;
        let c2_h = CARD_ROW_H * 4.0
            + if has_custom_res { 46.0 } else { 0.0 }
            + if has_custom_fps { 46.0 } else { 0.0 };
        let c2 = rect(x, cy, x + w, cy + c2_h);
        self.draw_card_shell(rt, c2);

        let mut row_y = cy;
        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Resolution",
            "Output video resolution for saved replays",
            true,
            |ui, rt, r| {
                ui.draw_resolution_bar(rt, r, ui.engine.settings.replay.resolution, true);
            },
        );
        row_y += CARD_ROW_H;
        if has_custom_res {
            row_y = self.draw_inline_custom_res_row(rt, x, row_y, w, true);
        }

        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Frame Rate (FPS)",
            "Target frames per second for replay buffer",
            true,
            |ui, rt, r| {
                ui.draw_fps_bar(rt, r, ui.engine.settings.replay.fps, true);
            },
        );
        row_y += CARD_ROW_H;
        if has_custom_fps {
            row_y = self.draw_inline_custom_fps_row(rt, x, row_y, w, true);
        }

        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Bitrate",
            "Editable NVENC CBR bitrate (4–150 Mbps)",
            true,
            |ui, rt, r| {
                ui.draw_bitrate_ctrl(
                    rt,
                    r,
                    EditField::ReplayBitrate,
                    Action::AdjustReplayBitrate(-1),
                    Action::AdjustReplayBitrate(1),
                );
            },
        );
        row_y += CARD_ROW_H;

        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Video Codec",
            "Hardware encoder format (NVENC only)",
            false,
            |ui, rt, r| {
                ui.draw_codec_bar(rt, r, ui.engine.settings.replay.codec, true);
            },
        );
        cy += c2_h + SPACE_LG;

        // Card 3: Audio
        cy = self.draw_card_header(rt, x, cy, w, "AUDIO", None);
        let c3_h = CARD_ROW_H * 2.0;
        let c3 = rect(x, cy, x + w, cy + c3_h);
        self.draw_card_shell(rt, c3);

        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Audio Track Mode",
            "Single mixed track or separate System + Mic tracks",
            true,
            |ui, rt, r| {
                let tw = 216.0;
                fill_round(
                    rt,
                    rect(
                        r.right - tw - 16.0,
                        r.top + 10.0,
                        r.right - 13.0,
                        r.bottom - 10.0,
                    ),
                    RADIUS_SM,
                    BG_INPUT,
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - tw - 13.0,
                        r.top + 13.0,
                        r.right - 121.0,
                        r.bottom - 13.0,
                    ),
                    "Single",
                    ui.engine.settings.replay.audio_track_mode == AudioTrackMode::SingleMixed,
                    true,
                    Action::SetReplayAudioTrack(AudioTrackMode::SingleMixed),
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 117.0,
                        r.top + 13.0,
                        r.right - 16.0,
                        r.bottom - 13.0,
                    ),
                    "Separate",
                    ui.engine.settings.replay.audio_track_mode == AudioTrackMode::SeparateTracks,
                    true,
                    Action::SetReplayAudioTrack(AudioTrackMode::SeparateTracks),
                );
            },
        );

        self.draw_card_row(
            rt,
            x,
            cy + CARD_ROW_H,
            w,
            "Audio Bitrate",
            "AAC-LC encoder bitrate for replay audio",
            false,
            |ui, rt, r| {
                let opts = [96u32, 128, 160, 192];
                let sw = 62.0;
                let total = opts.len() as f32 * sw + 18.0;
                let sx = r.right - 16.0 - total;
                fill_round(
                    rt,
                    rect(sx - 3.0, r.top + 10.0, r.right - 13.0, r.bottom - 10.0),
                    RADIUS_SM,
                    BG_INPUT,
                );
                let mut bx = sx;
                for kbps in opts {
                    ui.draw_seg(
                        rt,
                        rect(bx, r.top + 13.0, bx + sw, r.bottom - 13.0),
                        &format!("{kbps}k"),
                        ui.engine.settings.replay.audio_bitrate_kbps == kbps,
                        true,
                        Action::SetReplayAudioBitrate(kbps),
                    );
                    bx += sw + 4.0;
                }
            },
        );
        cy + c3_h
    }

    fn draw_recording_settings(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let mut cy = self.draw_header(
            rt,
            x,
            y,
            w,
            "Recording",
            "Configure manual full-display NVENC capture and output storage.",
        );

        // Card 1: Video Capture
        cy = self.draw_card_header(rt, x, cy, w, "VIDEO CAPTURE", Some("NVENC Hardware"));
        let has_custom_res = self.engine.settings.recording.resolution == ResolutionPreset::Custom;
        let has_custom_fps = self.engine.settings.recording.fps == FpsPreset::Custom;
        let c1_h = CARD_ROW_H * 4.0
            + if has_custom_res { 46.0 } else { 0.0 }
            + if has_custom_fps { 46.0 } else { 0.0 };
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c1_h));

        let mut row_y = cy;
        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Resolution",
            "Output video frame size",
            true,
            |ui, rt, r| {
                ui.draw_resolution_bar(rt, r, ui.engine.settings.recording.resolution, false);
            },
        );
        row_y += CARD_ROW_H;
        if has_custom_res {
            row_y = self.draw_inline_custom_res_row(rt, x, row_y, w, false);
        }

        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Frame Rate (FPS)",
            "Target frames per second",
            true,
            |ui, rt, r| {
                ui.draw_fps_bar(rt, r, ui.engine.settings.recording.fps, false);
            },
        );
        row_y += CARD_ROW_H;
        if has_custom_fps {
            row_y = self.draw_inline_custom_fps_row(rt, x, row_y, w, false);
        }

        let mb_min = self.engine.settings.estimated_recording_mb_per_min();
        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Bitrate",
            &format!("Estimated ~{mb_min} MB / min (4–200 Mbps)"),
            true,
            |ui, rt, r| {
                ui.draw_bitrate_ctrl(
                    rt,
                    r,
                    EditField::RecBitrate,
                    Action::AdjustRecBitrate(-1),
                    Action::AdjustRecBitrate(1),
                );
            },
        );
        row_y += CARD_ROW_H;

        self.draw_card_row(
            rt,
            x,
            row_y,
            w,
            "Video Codec",
            "NVIDIA NVENC hardware encoder",
            false,
            |ui, rt, r| {
                ui.draw_codec_bar(rt, r, ui.engine.settings.recording.codec, false);
            },
        );
        cy += c1_h + SPACE_LG;

        // Card 2: Output & Storage
        cy = self.draw_card_header(rt, x, cy, w, "OUTPUT & STORAGE", None);
        let c2_h = CARD_ROW_H * 2.0;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c2_h));

        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Recording Format",
            "MP4 for compatibility · MKV for crash-safe capture",
            true,
            |ui, rt, r| {
                fill_round(
                    rt,
                    rect(
                        r.right - 166.0,
                        r.top + 10.0,
                        r.right - 13.0,
                        r.bottom - 10.0,
                    ),
                    RADIUS_SM,
                    BG_INPUT,
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 163.0,
                        r.top + 13.0,
                        r.right - 91.0,
                        r.bottom - 13.0,
                    ),
                    "MP4",
                    ui.engine.settings.recording.format == ContainerFormat::Mp4,
                    true,
                    Action::SetRecFormat(ContainerFormat::Mp4),
                );
                ui.draw_seg(
                    rt,
                    rect(
                        r.right - 87.0,
                        r.top + 13.0,
                        r.right - 16.0,
                        r.bottom - 13.0,
                    ),
                    "MKV",
                    ui.engine.settings.recording.format == ContainerFormat::Mkv,
                    true,
                    Action::SetRecFormat(ContainerFormat::Mkv),
                );
            },
        );

        let path_str = self.engine.settings.recording.save_path.clone();
        self.draw_card_row(
            rt,
            x,
            cy + CARD_ROW_H,
            w,
            "Save Location",
            &path_str,
            false,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 168.0,
                        r.top + 11.0,
                        r.right - 86.0,
                        r.bottom - 11.0,
                    ),
                    "Browse...",
                    false,
                    Action::BrowseRecPath,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 80.0,
                        r.top + 11.0,
                        r.right - 16.0,
                        r.bottom - 11.0,
                    ),
                    "Open",
                    false,
                    Action::OpenRecPath,
                );
            },
        );
        cy + c2_h
    }

    fn draw_audio_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = self.draw_header(
            rt,
            x,
            y,
            w,
            "Audio",
            "Event-driven WASAPI loopback and microphone capture.",
        );
        let levels = self.engine.audio_levels();

        // Card 1: System Audio
        cy = self.draw_card_header(rt, x, cy, w, "SYSTEM AUDIO (WASAPI LOOPBACK)", None);
        let c1_h = CARD_ROW_H * 2.0 + 18.0;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c1_h));

        let sys_on = self.engine.settings.audio.system_enabled;
        let sys_vol = self.engine.settings.audio.system_volume;
        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Desktop / Game Audio",
            &self.engine.settings.audio.system_device_name.clone(),
            true,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 148.0,
                        r.top + 11.0,
                        r.right - 68.0,
                        r.bottom - 11.0,
                    ),
                    "Switch",
                    false,
                    Action::CycleSysDevice,
                );
                ui.draw_toggle(
                    rt,
                    r.right - 56.0,
                    r.top + 15.0,
                    false,
                    sys_on,
                    Action::ToggleSysAudio,
                );
            },
        );
        self.draw_card_row(
            rt,
            x,
            cy + CARD_ROW_H,
            w,
            "Output Gain",
            "Master loopback volume",
            false,
            |ui, rt, r| {
                ui.draw_volume_ctrl(
                    rt,
                    r,
                    sys_vol,
                    Action::AdjustSysVol(-5),
                    Action::AdjustSysVol(5),
                    true,
                );
            },
        );
        self.draw_meter(
            rt,
            x + 16.0,
            cy + CARD_ROW_H * 2.0 + 2.0,
            w - 32.0,
            if sys_on { levels.system_peak } else { 0.0 },
        );
        cy += c1_h + SPACE_LG;

        // Card 2: Microphone
        cy = self.draw_card_header(rt, x, cy, w, "MICROPHONE INPUT", None);
        let c2_h = CARD_ROW_H * 2.0 + 18.0;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c2_h));

        let mic_on = self.engine.settings.audio.mic_enabled;
        let mic_vol = self.engine.settings.audio.mic_volume;
        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Microphone",
            &self.engine.settings.audio.mic_device_name.clone(),
            true,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 148.0,
                        r.top + 11.0,
                        r.right - 68.0,
                        r.bottom - 11.0,
                    ),
                    "Switch",
                    false,
                    Action::CycleMicDevice,
                );
                ui.draw_toggle(
                    rt,
                    r.right - 56.0,
                    r.top + 15.0,
                    false,
                    mic_on,
                    Action::ToggleMicAudio,
                );
            },
        );
        self.draw_card_row(
            rt,
            x,
            cy + CARD_ROW_H,
            w,
            "Input Gain",
            "Microphone capture volume",
            false,
            |ui, rt, r| {
                ui.draw_volume_ctrl(
                    rt,
                    r,
                    mic_vol,
                    Action::AdjustMicVol(-5),
                    Action::AdjustMicVol(5),
                    false,
                );
            },
        );
        self.draw_meter(
            rt,
            x + 16.0,
            cy + CARD_ROW_H * 2.0 + 2.0,
            w - 32.0,
            if mic_on { levels.mic_peak } else { 0.0 },
        );
        cy + c2_h
    }

    fn draw_general_settings(&mut self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) -> f32 {
        let mut cy = self.draw_header(
            rt,
            x,
            y,
            w,
            "General",
            "Startup behavior, system tray, global shortcuts, and screenshots.",
        );

        // Card 1: Application
        cy = self.draw_card_header(rt, x, cy, w, "APPLICATION", None);
        let c1_h = CARD_ROW_H * 2.0;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c1_h));

        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Start with Windows",
            "Launch FrameVault minimized on sign-in",
            true,
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 56.0,
                    r.top + 15.0,
                    false,
                    ui.engine.settings.general.start_with_windows,
                    Action::ToggleStartWithWindows,
                );
            },
        );
        self.draw_card_row(
            rt,
            x,
            cy + CARD_ROW_H,
            w,
            "Minimize to system tray",
            "Keep capture running when the window closes",
            false,
            |ui, rt, r| {
                ui.draw_toggle(
                    rt,
                    r.right - 56.0,
                    r.top + 15.0,
                    false,
                    ui.engine.settings.general.minimize_to_tray,
                    Action::ToggleMinimizeToTray,
                );
            },
        );
        cy += c1_h + SPACE_LG;

        // Card 2: Global Keyboard Shortcuts
        let hdr_y = cy;
        cy = self.draw_card_header(rt, x, cy, w, "GLOBAL KEYBOARD SHORTCUTS", None);
        self.draw_btn(
            rt,
            rect(x + w - 118.0, hdr_y - 6.0, x + w, hdr_y + 20.0),
            "Reset Defaults",
            false,
            Action::ResetShortcuts,
        );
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
        let c2_h = CARD_ROW_H * shortcuts.len() as f32;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c2_h));

        for (i, (idx, lbl, key)) in shortcuts.iter().enumerate() {
            let listening = self.listening_shortcut == Some(*idx);
            let disp = if listening {
                "Press keys..."
            } else {
                key.as_str()
            };
            self.draw_card_row(
                rt,
                x,
                cy + i as f32 * CARD_ROW_H,
                w,
                lbl,
                "Click to bind a new key combination",
                i + 1 < shortcuts.len(),
                |ui, rt, r| {
                    ui.draw_btn(
                        rt,
                        rect(
                            r.right - 156.0,
                            r.top + 11.0,
                            r.right - 16.0,
                            r.bottom - 11.0,
                        ),
                        disp,
                        listening,
                        Action::ListenShortcut(*idx),
                    );
                },
            );
        }
        cy += c2_h + SPACE_LG;

        // Card 3: Screenshots
        cy = self.draw_card_header(rt, x, cy, w, "SCREENSHOTS", None);
        let c3_h = CARD_ROW_H;
        self.draw_card_shell(rt, rect(x, cy, x + w, cy + c3_h));
        let shot_path = self.engine.settings.general.screenshot_path.clone();
        self.draw_card_row(
            rt,
            x,
            cy,
            w,
            "Screenshot Save Location",
            &shot_path,
            false,
            |ui, rt, r| {
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 168.0,
                        r.top + 11.0,
                        r.right - 86.0,
                        r.bottom - 11.0,
                    ),
                    "Browse...",
                    false,
                    Action::BrowseShotPath,
                );
                ui.draw_btn(
                    rt,
                    rect(
                        r.right - 80.0,
                        r.top + 11.0,
                        r.right - 16.0,
                        r.bottom - 11.0,
                    ),
                    "Open",
                    false,
                    Action::OpenShotPath,
                );
            },
        );
        cy + c3_h
    }

    fn draw_resolution_bar(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        current: ResolutionPreset,
        is_replay: bool,
    ) {
        let presets = ResolutionPreset::all();
        let sw = 58.0;
        let gap = 4.0;
        let total = presets.len() as f32 * sw + (presets.len() - 1) as f32 * gap;
        let sx = r.right - 16.0 - total;
        fill_round(
            rt,
            rect(sx - 3.0, r.top + 10.0, r.right - 13.0, r.bottom - 10.0),
            RADIUS_SM,
            BG_INPUT,
        );
        let mut bx = sx;
        for &res in presets {
            let act = if is_replay {
                Action::SetReplayResolution(res)
            } else {
                Action::SetRecResolution(res)
            };
            self.draw_seg(
                rt,
                rect(bx, r.top + 13.0, bx + sw, r.bottom - 13.0),
                res.label(),
                current == res,
                true,
                act,
            );
            bx += sw + gap;
        }
    }

    fn draw_fps_bar(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        current: FpsPreset,
        is_replay: bool,
    ) {
        let items = [
            (FpsPreset::F30, "30"),
            (FpsPreset::F60, "60"),
            (FpsPreset::F120, "120"),
            (FpsPreset::Custom, "Custom"),
        ];
        let sw = 56.0;
        let gap = 4.0;
        let total = items.len() as f32 * sw + (items.len() - 1) as f32 * gap;
        let sx = r.right - 16.0 - total;
        fill_round(
            rt,
            rect(sx - 3.0, r.top + 10.0, r.right - 13.0, r.bottom - 10.0),
            RADIUS_SM,
            BG_INPUT,
        );
        let mut bx = sx;
        for (fps, lbl) in items {
            let act = if is_replay {
                Action::SetReplayFps(fps)
            } else {
                Action::SetRecFps(fps)
            };
            self.draw_seg(
                rt,
                rect(bx, r.top + 13.0, bx + sw, r.bottom - 13.0),
                lbl,
                current == fps,
                true,
                act,
            );
            bx += sw + gap;
        }
    }

    fn draw_bitrate_ctrl(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        field: EditField,
        dec_act: Action,
        inc_act: Action,
    ) {
        self.draw_btn(
            rt,
            rect(
                r.right - 196.0,
                r.top + 11.0,
                r.right - 164.0,
                r.bottom - 11.0,
            ),
            "−",
            false,
            dec_act,
        );
        self.draw_input_box(
            rt,
            rect(
                r.right - 158.0,
                r.top + 11.0,
                r.right - 90.0,
                r.bottom - 11.0,
            ),
            field,
        );
        draw_text(
            rt,
            &self.fmt_small,
            "Mbps",
            rect(r.right - 88.0, r.top, r.right - 52.0, r.bottom),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.draw_btn(
            rt,
            rect(
                r.right - 48.0,
                r.top + 11.0,
                r.right - 16.0,
                r.bottom - 11.0,
            ),
            "+",
            false,
            inc_act,
        );
    }

    fn draw_codec_bar(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        current: VideoCodec,
        is_replay: bool,
    ) {
        let codecs = VideoCodec::all();
        let sw = 68.0;
        let gap = 4.0;
        let total = codecs.len() as f32 * sw + (codecs.len() - 1) as f32 * gap;
        let sx = r.right - 16.0 - total;
        fill_round(
            rt,
            rect(sx - 3.0, r.top + 10.0, r.right - 13.0, r.bottom - 10.0),
            RADIUS_SM,
            BG_INPUT,
        );
        let mut bx = sx;
        for &c in codecs {
            let enabled = self.codec_supported(c);
            let act = if is_replay {
                Action::SetReplayCodec(c)
            } else {
                Action::SetRecCodec(c)
            };
            self.draw_seg(
                rt,
                rect(bx, r.top + 13.0, bx + sw, r.bottom - 13.0),
                c.label(),
                current == c,
                enabled,
                act,
            );
            bx += sw + gap;
        }
    }

    fn draw_volume_ctrl(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        vol: u32,
        dec_act: Action,
        inc_act: Action,
        is_sys: bool,
    ) {
        // Clickable stepped volume track (0..100%)
        let tx = r.right - 332.0;
        let tw = 152.0;
        let ty = (r.top + r.bottom) * 0.5 - 3.0;
        fill_round(rt, rect(tx, ty, tx + tw, ty + 6.0), 3.0, BG_INPUT);
        let fill_w = tw * (vol.clamp(0, 100) as f32 / 100.0);
        if fill_w > 1.0 {
            fill_round(rt, rect(tx, ty, tx + fill_w, ty + 6.0), 3.0, ACCENT);
        }
        fill_circle(rt, tx + fill_w, ty + 3.0, 6.0, WHITE);
        // Quantize click regions into 10 steps for smooth zero-allocation click control
        let step_w = tw / 10.0;
        for s in 0..10u32 {
            let sr = rect(
                tx + s as f32 * step_w,
                ty - 10.0,
                tx + (s + 1) as f32 * step_w,
                ty + 16.0,
            );
            let target_vol = (s + 1) * 10;
            self.hitboxes.push(HitBox {
                rect: sr,
                action: if is_sys {
                    Action::SetSysVol(target_vol)
                } else {
                    Action::SetMicVol(target_vol)
                },
                overlay: false,
            });
        }

        self.draw_btn(
            rt,
            rect(
                r.right - 166.0,
                r.top + 11.0,
                r.right - 134.0,
                r.bottom - 11.0,
            ),
            "−",
            false,
            dec_act,
        );
        draw_text(
            rt,
            &self.fmt_mono,
            &format!("{vol}%"),
            rect(r.right - 130.0, r.top, r.right - 52.0, r.bottom),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.draw_btn(
            rt,
            rect(
                r.right - 48.0,
                r.top + 11.0,
                r.right - 16.0,
                r.bottom - 11.0,
            ),
            "+",
            false,
            inc_act,
        );
    }

    fn draw_inline_custom_res_row(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        is_replay: bool,
    ) -> f32 {
        let row_h = 46.0;
        fill_rect(rt, rect(x + 1.0, y, x + w - 1.0, y + row_h), BG_CHROME);
        fill_rect(
            rt,
            rect(x + 16.0, y + row_h - 1.0, x + w - 16.0, y + row_h),
            BORDER_SUBTLE,
        );

        let desc = self
            .edit_error
            .clone()
            .unwrap_or_else(|| "Custom Width × Height (even values, 320–7680 × 320–4320)".into());
        draw_text(
            rt,
            &self.fmt_small,
            &desc,
            rect(x + 28.0, y, x + w - 268.0, y + row_h),
            if self.edit_error.is_some() {
                REC_TEXT
            } else {
                TEXT_SECONDARY
            },
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );

        let (fw, fh) = if is_replay {
            (EditField::ReplayCustomW, EditField::ReplayCustomH)
        } else {
            (EditField::RecCustomW, EditField::RecCustomH)
        };
        self.draw_input_box(
            rt,
            rect(x + w - 252.0, y + 8.0, x + w - 182.0, y + 38.0),
            fw,
        );
        draw_text(
            rt,
            &self.fmt_small,
            "×",
            rect(x + w - 182.0, y, x + w - 162.0, y + row_h),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.draw_input_box(rt, rect(x + w - 162.0, y + 8.0, x + w - 92.0, y + 38.0), fh);
        self.draw_btn(
            rt,
            rect(x + w - 82.0, y + 8.0, x + w - 16.0, y + 38.0),
            "Apply",
            true,
            Action::ApplyCustomInputs(is_replay),
        );
        y + row_h
    }

    fn draw_inline_custom_fps_row(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        is_replay: bool,
    ) -> f32 {
        let row_h = 46.0;
        fill_rect(rt, rect(x + 1.0, y, x + w - 1.0, y + row_h), BG_CHROME);
        fill_rect(
            rt,
            rect(x + 16.0, y + row_h - 1.0, x + w - 16.0, y + row_h),
            BORDER_SUBTLE,
        );

        let desc = self
            .edit_error
            .clone()
            .unwrap_or_else(|| "Custom FPS (15–240, type value or use − / + then Apply)".into());
        draw_text(
            rt,
            &self.fmt_small,
            &desc,
            rect(x + 28.0, y, x + w - 252.0, y + row_h),
            if self.edit_error.is_some() {
                REC_TEXT
            } else {
                TEXT_SECONDARY
            },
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
            rect(x + w - 238.0, y + 8.0, x + w - 206.0, y + 38.0),
            "−",
            false,
            dec_act,
        );
        self.draw_input_box(
            rt,
            rect(x + w - 200.0, y + 8.0, x + w - 128.0, y + 38.0),
            field,
        );
        self.draw_btn(
            rt,
            rect(x + w - 122.0, y + 8.0, x + w - 90.0, y + 38.0),
            "+",
            false,
            inc_act,
        );
        self.draw_btn(
            rt,
            rect(x + w - 82.0, y + 8.0, x + w - 16.0, y + 38.0),
            "Apply",
            true,
            Action::ApplyCustomInputs(is_replay),
        );
        y + row_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_card_row<F>(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        title: &str,
        desc: &str,
        divider: bool,
        draw_control: F,
    ) where
        F: FnOnce(&mut Self, &ID2D1HwndRenderTarget, D2D_RECT_F),
    {
        let r = rect(x, y, x + w, y + CARD_ROW_H);
        draw_text(
            rt,
            &self.fmt_body_bold,
            title,
            rect(x + 16.0, y + 9.0, x + (w * 0.56).min(w - 170.0), y + 29.0),
            TEXT_PRIMARY,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_text(
            rt,
            &self.fmt_small,
            desc,
            rect(x + 16.0, y + 28.0, x + (w * 0.56).min(w - 170.0), y + 45.0),
            TEXT_MUTED,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        );
        draw_control(self, rt, r);
        if divider {
            fill_rect(
                rt,
                rect(x + 16.0, y + CARD_ROW_H - 1.0, x + w - 16.0, y + CARD_ROW_H),
                BORDER_SUBTLE,
            );
        }
    }

    fn draw_toasts(&mut self, rt: &ID2D1HwndRenderTarget, view_w: f32) {
        let items = self.toasts.visible_items(Instant::now());
        if items.is_empty() {
            return;
        }
        let mut ty = TOAST_MARGIN_TOP;
        for item in items {
            let th = 62.0;
            let tx = view_w - TOAST_MARGIN_RIGHT - TOAST_W + item.slide_x;
            let r = rect(tx, ty, tx + TOAST_W, ty + th);

            let (accent, icon_glyph) = match item.level {
                ToastLevel::Success => (ACCENT, "\u{2713}"),
                ToastLevel::Warning => (AMBER, "!"),
                ToastLevel::Error => (REC, "\u{00D7}"),
            };

            let bg = with_alpha(BG_ELEVATED, 0.99 * item.alpha);
            let bd = with_alpha(
                match item.level {
                    ToastLevel::Success => ACCENT_BORDER,
                    ToastLevel::Warning => AMBER_BORDER,
                    ToastLevel::Error => REC_BORDER,
                },
                item.alpha,
            );

            // Subtle drop shadow
            fill_round(
                rt,
                rect(r.left, r.top + 3.0, r.right, r.bottom + 3.0),
                RADIUS_MD,
                rgba(0, 0, 0, 0.32 * item.alpha),
            );
            fill_round(rt, r, RADIUS_MD, bg);
            stroke_round(rt, r, RADIUS_MD, bd, 1.0);
            // Left semantic accent strip
            fill_round(
                rt,
                rect(r.left, r.top + 8.0, r.left + 3.0, r.bottom - 8.0),
                1.5,
                with_alpha(accent, item.alpha),
            );
            // Circular status badge
            fill_circle(
                rt,
                r.left + 26.0,
                r.top + th * 0.5,
                11.0,
                with_alpha(accent, 0.16 * item.alpha),
            );
            draw_text(
                rt,
                &self.fmt_small,
                icon_glyph,
                rect(
                    r.left + 15.0,
                    r.top + th * 0.5 - 11.0,
                    r.left + 37.0,
                    r.top + th * 0.5 + 11.0,
                ),
                with_alpha(accent, item.alpha),
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            // Title & description
            draw_text(
                rt,
                &self.fmt_body_bold,
                &item.title,
                rect(r.left + 44.0, r.top + 10.0, r.right - 34.0, r.top + 29.0),
                with_alpha(TEXT_PRIMARY, item.alpha),
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            draw_text(
                rt,
                &self.fmt_small_wrap,
                &item.description,
                rect(r.left + 44.0, r.top + 30.0, r.right - 34.0, r.bottom - 8.0),
                with_alpha(TEXT_SECONDARY, item.alpha),
                DWRITE_TEXT_ALIGNMENT_LEADING,
            );
            // Manual dismiss button
            let close_r = rect(r.right - 30.0, r.top + 10.0, r.right - 8.0, r.top + 32.0);
            let close_hov = hit(close_r, self.hover_x, self.hover_y);
            if close_hov {
                fill_round(rt, close_r, 4.0, rgba(255, 255, 255, 0.08 * item.alpha));
            }
            draw_text(
                rt,
                &self.fmt_small,
                "\u{00D7}",
                close_r,
                with_alpha(
                    if close_hov { TEXT_PRIMARY } else { TEXT_MUTED },
                    item.alpha,
                ),
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            self.hitboxes.push(HitBox {
                rect: close_r,
                action: Action::DismissToast(item.id),
                overlay: true,
            });

            ty += th + TOAST_GAP;
        }
    }

    fn draw_status_bar(&self, rt: &ID2D1HwndRenderTarget, w: f32, h: f32) {
        let y = h - STATUS_H;
        fill_rect(rt, rect(0.0, y, w, h), BG_CHROME);
        fill_rect(rt, rect(0.0, y, w, y + 1.0), BORDER_SUBTLE);
        let rec_state = self.engine.recording_state();
        let replay_state = self.engine.replay_state();
        let rec_label = match &rec_state {
            EngineRunState::Starting => "Starting".into(),
            EngineRunState::Active => "Recording".into(),
            EngineRunState::Stopping => "Stopping".into(),
            EngineRunState::Error(e) => format!("Error: {e}"),
            EngineRunState::Idle => "Idle".into(),
        };
        let replay_label = match &replay_state {
            EngineRunState::Starting => "Starting".into(),
            EngineRunState::Active => "Active".into(),
            EngineRunState::Stopping => "Stopping".into(),
            EngineRunState::Error(e) => format!("Error: {e}"),
            EngineRunState::Idle => "Idle".into(),
        };
        let is_rec = rec_state == EngineRunState::Active;
        fill_circle(
            rt,
            15.0,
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
            "{}   ·   {}   ·   {} · {} FPS · {} · {} Mbps",
            format!("Recording: {rec_label} · Replay: {replay_label}"),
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
            rect(27.0, y, w - 190.0, h),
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
            rect(w - 188.0, y, w - 16.0, h),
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
            self.push_toast(
                ToastLevel::Error,
                "Invalid value",
                "Please enter a valid numeric value.",
            );
            return;
        };
        match field {
            EditField::ReplayCustomW => {
                let h = self.engine.settings.replay.custom_height;
                match validate_custom_resolution(val, h, self.engine.settings.replay.codec) {
                    Ok((w, nh)) => {
                        let prev = self.engine.settings.clone();
                        self.engine.settings.replay.custom_width = w;
                        self.engine.settings.replay.custom_height = nh;
                        self.edit_error = None;
                        self.active_edit = None;
                        self.apply_replay_settings_if_changed(
                            prev,
                            "Resolution updated",
                            format!("Custom resolution set to {w} × {nh}."),
                        );
                    }
                    Err(e) => {
                        self.edit_error = Some(e.to_string());
                        self.push_toast(ToastLevel::Error, "Invalid resolution", e.to_string());
                    }
                }
            }
            EditField::ReplayCustomH => {
                let w = self.engine.settings.replay.custom_width;
                match validate_custom_resolution(w, val, self.engine.settings.replay.codec) {
                    Ok((nw, h)) => {
                        let prev = self.engine.settings.clone();
                        self.engine.settings.replay.custom_width = nw;
                        self.engine.settings.replay.custom_height = h;
                        self.edit_error = None;
                        self.active_edit = None;
                        self.apply_replay_settings_if_changed(
                            prev,
                            "Resolution updated",
                            format!("Custom resolution set to {nw} × {h}."),
                        );
                    }
                    Err(e) => {
                        self.edit_error = Some(e.to_string());
                        self.push_toast(ToastLevel::Error, "Invalid resolution", e.to_string());
                    }
                }
            }
            EditField::ReplayCustomFps => match validate_custom_fps(val) {
                Ok(fps) => {
                    let prev = self.engine.settings.clone();
                    self.engine.settings.replay.custom_fps = fps;
                    self.edit_error = None;
                    self.active_edit = None;
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Frame rate updated",
                        format!("Custom FPS set to {fps}."),
                    );
                }
                Err(e) => {
                    self.edit_error = Some(e.to_string());
                    self.push_toast(ToastLevel::Error, "Invalid frame rate", e.to_string());
                }
            },
            EditField::RecCustomW => {
                let h = self.engine.settings.recording.custom_height;
                match validate_custom_resolution(val, h, self.engine.settings.recording.codec) {
                    Ok((w, nh)) => {
                        let changed = self.engine.settings.recording.custom_width != w
                            || self.engine.settings.recording.custom_height != nh;
                        self.engine.settings.recording.custom_width = w;
                        self.engine.settings.recording.custom_height = nh;
                        self.edit_error = None;
                        self.active_edit = None;
                        self.apply_and_notify(
                            changed,
                            "Resolution updated",
                            format!("Custom resolution set to {w} × {nh}."),
                            false,
                        );
                    }
                    Err(e) => {
                        self.edit_error = Some(e.to_string());
                        self.push_toast(ToastLevel::Error, "Invalid resolution", e.to_string());
                    }
                }
            }
            EditField::RecCustomH => {
                let w = self.engine.settings.recording.custom_width;
                match validate_custom_resolution(w, val, self.engine.settings.recording.codec) {
                    Ok((nw, h)) => {
                        let changed = self.engine.settings.recording.custom_width != nw
                            || self.engine.settings.recording.custom_height != h;
                        self.engine.settings.recording.custom_width = nw;
                        self.engine.settings.recording.custom_height = h;
                        self.edit_error = None;
                        self.active_edit = None;
                        self.apply_and_notify(
                            changed,
                            "Resolution updated",
                            format!("Custom resolution set to {nw} × {h}."),
                            false,
                        );
                    }
                    Err(e) => {
                        self.edit_error = Some(e.to_string());
                        self.push_toast(ToastLevel::Error, "Invalid resolution", e.to_string());
                    }
                }
            }
            EditField::ReplayBitrate => match validate_bitrate(val, true) {
                Ok(mbps) => {
                    let prev = self.engine.settings.clone();
                    self.engine.settings.replay.bitrate_mbps = mbps;
                    self.edit_error = None;
                    self.active_edit = None;
                    self.apply_replay_settings_if_changed(
                        prev,
                        "Bitrate updated",
                        format!("Replay bitrate set to {mbps} Mbps."),
                    );
                }
                Err(e) => {
                    self.edit_error = Some(e.to_string());
                    self.push_toast(ToastLevel::Error, "Invalid bitrate", e.to_string());
                }
            },
            EditField::RecBitrate => match validate_bitrate(val, false) {
                Ok(mbps) => {
                    let changed = self.engine.settings.recording.bitrate_mbps != mbps;
                    self.engine.settings.recording.bitrate_mbps = mbps;
                    self.edit_error = None;
                    self.active_edit = None;
                    self.apply_and_notify(
                        changed,
                        "Bitrate updated",
                        format!("Recording bitrate set to {mbps} Mbps."),
                        false,
                    );
                }
                Err(e) => {
                    self.edit_error = Some(e.to_string());
                    self.push_toast(ToastLevel::Error, "Invalid bitrate", e.to_string());
                }
            },
            EditField::RecCustomFps => match validate_custom_fps(val) {
                Ok(fps) => {
                    let changed = self.engine.settings.recording.custom_fps != fps;
                    self.engine.settings.recording.custom_fps = fps;
                    self.edit_error = None;
                    self.active_edit = None;
                    self.apply_and_notify(
                        changed,
                        "Frame rate updated",
                        format!("Custom FPS set to {fps}."),
                        false,
                    );
                }
                Err(e) => {
                    self.edit_error = Some(e.to_string());
                    self.push_toast(ToastLevel::Error, "Invalid frame rate", e.to_string());
                }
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
                let _ = field;
                self.commit_active_edit();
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
        let hovered = hit(r, self.hover_x, self.hover_y);
        let text = if focused {
            format!("{}|", self.edit_buf)
        } else {
            self.field_current_text(field)
        };
        fill_round(rt, r, RADIUS_SM, BG_INPUT);
        stroke_round(
            rt,
            r,
            RADIUS_SM,
            if focused {
                ACCENT
            } else if hovered {
                BORDER_STRONG
            } else {
                BORDER
            },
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
            overlay: false,
        });
    }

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
            (34.0, 18.0, 2.5, 12.0)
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
        } else if hovered {
            BG_ELEVATED_HOVER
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
        fill_circle(
            rt,
            cx,
            cy,
            d * 0.5,
            if checked { WHITE } else { TOGGLE_OFF_THUMB },
        );

        self.hitboxes.push(HitBox {
            rect: r,
            action,
            overlay: false,
        });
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
        let idx = self.hitboxes.len();
        let pressed = self.pressed_idx == Some(idx);
        let bg = if accent {
            if pressed {
                ACCENT_PRESSED
            } else if hovered {
                ACCENT_HOVER
            } else {
                ACCENT
            }
        } else if pressed {
            BG_INPUT
        } else if hovered {
            BG_ELEVATED_HOVER
        } else {
            BG_ELEVATED
        };
        let bd = if accent {
            bg
        } else if hovered {
            BORDER_STRONG
        } else {
            BORDER
        };
        fill_round(rt, r, RADIUS_SM, bg);
        stroke_round(rt, r, RADIUS_SM, bd, 1.0);
        draw_text(
            rt,
            &self.fmt_small,
            label,
            r,
            if accent {
                TEXT_DARK
            } else if hovered {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.hitboxes.push(HitBox {
            rect: r,
            action,
            overlay: false,
        });
    }

    fn draw_seg(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        r: D2D_RECT_F,
        label: &str,
        active: bool,
        enabled: bool,
        action: Action,
    ) {
        let hovered = enabled && hit(r, self.hover_x, self.hover_y);
        if active {
            fill_round(rt, r, 4.0, ACCENT_SOFT);
            stroke_round(rt, r, 4.0, ACCENT_BORDER, 1.0);
        } else if hovered {
            fill_round(rt, r, 4.0, BG_ELEVATED);
        }
        draw_text(
            rt,
            &self.fmt_small,
            label,
            r,
            if !enabled {
                with_alpha(TEXT_MUTED, 0.5)
            } else if active {
                ACCENT
            } else if hovered {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
            DWRITE_TEXT_ALIGNMENT_CENTER,
        );
        self.hitboxes.push(HitBox {
            rect: r,
            action,
            overlay: false,
        });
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
            4.0,
            if on_accent {
                rgba(0, 0, 0, 0.16)
            } else {
                BG_INPUT
            },
        );
        stroke_round(
            rt,
            r,
            4.0,
            if on_accent {
                rgba(0, 0, 0, 0.24)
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
        fill_round(rt, rect(x, y, x + w, y + 4.0), 2.0, BG_INPUT);
        let fill_w = (w * peak.clamp(0.0, 1.0)).max(0.0);
        if fill_w > 1.0 {
            fill_round(rt, rect(x, y, x + fill_w, y + 4.0), 2.0, ACCENT);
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

        let mut sys_dpi = 96u32;
        if let Ok(dc) = std::panic::catch_unwind(|| windows::Win32::UI::HiDpi::GetDpiForSystem()) {
            sys_dpi = dc.max(96);
        }
        let scale = sys_dpi as f32 / 96.0;
        let win_w = (1180.0 * scale).round() as i32;
        let win_h = (780.0 * scale).round() as i32;

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("FrameVault — Capture Everything. Keep Every Moment."),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            win_w,
            win_h,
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
        let _ = KillTimer(hwnd, TIMER_TOAST_ANIM);
        let mut owned = Box::from_raw(state_ptr);
        owned.engine.shutdown();
        Ok(())
    }
}

/// Captures PNG screenshots of all 5 redesigned screens (including an active top-right
/// settings toast notification on Instant Replay) for visual QA.
pub fn capture_ui_screenshots(out_dir: &Path) -> windows::core::Result<()> {
    let _ = std::fs::create_dir_all(out_dir);
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class_name = w!("FrameVaultUiCapture");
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

        let sys_dpi = windows::Win32::UI::HiDpi::GetDpiForSystem().max(96);
        let scale = sys_dpi as f32 / 96.0;
        let win_w = (1180.0 * scale).round() as i32;
        let win_h = (780.0 * scale).round() as i32;

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("FrameVault"),
            WS_OVERLAPPEDWINDOW,
            40,
            40,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        )?;
        enable_dark_titlebar(hwnd);

        let mut state = Box::new(AppUiState::new(hwnd, icon)?);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // Allow background NVML/PDH GPU telemetry thread to collect an initial sample.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        state.engine.refresh_metrics();

        let views = [
            (View::Dashboard, "dashboard.png"),
            (View::Replay, "replay.png"),
            (View::Recording, "recording.png"),
            (View::Audio, "audio.png"),
            (View::General, "general.png"),
        ];

        for (view, file) in views {
            state.view = view;
            state.scroll_y = 0.0;
            state.toasts = ToastManager::new();
            if view == View::Replay {
                state.toasts.push_settled(
                    ToastLevel::Success,
                    "Video codec updated",
                    "HEVC is now selected.",
                );
                state.toasts.push_settled(
                    ToastLevel::Success,
                    "Frame rate updated",
                    "Custom FPS set to 240.",
                );
            }
            state.paint();
            std::thread::sleep(std::time::Duration::from_millis(80));
            let _ = save_hwnd_png(hwnd, &out_dir.join(file));
        }

        state.engine.shutdown();
        let _ = DestroyWindow(hwnd);
        Ok(())
    }
}

unsafe fn save_hwnd_png(hwnd: HWND, path: &Path) -> std::io::Result<()> {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    let hdc_win = GetDC(hwnd);
    let hdc_mem = CreateCompatibleDC(hdc_win);
    let hbmp = CreateCompatibleBitmap(hdc_win, w, h);
    let old = SelectObject(hdc_mem, hbmp);

    // BitBlt from the freshly painted visible client DC (Direct2D HwndRenderTarget)
    let _ = windows::Win32::Graphics::Gdi::BitBlt(
        hdc_mem,
        0,
        0,
        w,
        h,
        hdc_win,
        0,
        0,
        windows::Win32::Graphics::Gdi::SRCCOPY,
    );

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let _ = GetDIBits(
        hdc_mem,
        hbmp,
        0,
        h as u32,
        Some(bgra.as_mut_ptr() as *mut _),
        &mut bmi,
        DIB_RGB_COLORS,
    );

    SelectObject(hdc_mem, old);
    let _ = DeleteObject(hbmp);
    let _ = DeleteDC(hdc_mem);
    let _ = ReleaseDC(hwnd, hdc_win);

    // Convert BGRA -> RGBA
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }

    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(&bgra)
        .map_err(std::io::Error::other)?;
    Ok(())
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
        WM_SETCURSOR => {
            let over_btn = state
                .hitboxes
                .iter()
                .any(|h| hit(h.rect, state.hover_x, state.hover_y));
            if over_btn {
                if let Some(c) = state.cursor_hand {
                    let _ = SetCursor(c);
                    return LRESULT(1);
                }
            } else if let Some(c) = state.cursor_arrow {
                let _ = SetCursor(c);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi_scale;
            state.hover_x = x;
            state.hover_y = y;
            state.invalidate();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            if state.hover_x >= RAIL_W {
                state.scroll_y -= (delta / 120.0) * 44.0;
                state.clamp_scroll();
                state.invalidate();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi_scale;
            // Prioritize overlay hitboxes (toasts) over underlying controls
            let found = state
                .hitboxes
                .iter()
                .enumerate()
                .rev()
                .find(|(_, h)| h.overlay && hit(h.rect, x, y))
                .or_else(|| {
                    state
                        .hitboxes
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, h)| !h.overlay && hit(h.rect, x, y))
                })
                .map(|(i, h)| (i, h.action.clone()));
            if let Some((idx, action)) = found {
                state.pressed_idx = Some(idx);
                state.execute(action);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.pressed_idx.take().is_some() {
                state.invalidate();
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
                        state.execute(Action::ToggleMicAudio);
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
                        let msg = format!("{name} — New replay buffer started");
                        state.push_toast(ToastLevel::Success, "Instant Replay saved", msg.clone());
                        show_notification(NotifyKind::Success, "Instant Replay Saved", msg);
                    }
                    Err(e) => {
                        state.push_toast(ToastLevel::Error, "Instant Replay failed", e.to_string());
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
        WM_FRAMEVAULT_RESTORE => {
            state.restore_window(hwnd);
            LRESULT(0)
        }
        WM_FRAMEVAULT_EXIT => {
            state.force_exit = true;
            state.engine.shutdown();
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_UI_REFRESH {
                state.engine.refresh_metrics();
                state.update_tray_tooltip();
                if !state.is_hidden {
                    state.invalidate();
                }
            } else if wparam.0 == TIMER_TOAST_ANIM {
                let active = state.toasts.tick(Instant::now());
                if !active {
                    state.stop_toast_timer_if_idle();
                }
                if !state.is_hidden {
                    state.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = lparam.0 as u32;
            if ev == WM_LBUTTONDBLCLK || ev == WM_LBUTTONUP {
                state.restore_window(hwnd);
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
                    state.restore_window(hwnd);
                }
                TRAY_MENU_RECORD => state.execute(Action::ToggleRecording),
                TRAY_MENU_SAVE_REPLAY => state.execute(Action::SaveReplay),
                TRAY_MENU_SCREENSHOT => state.execute(Action::TakeScreenshot),
                TRAY_MENU_EXIT => {
                    let _ = PostMessageW(hwnd, WM_FRAMEVAULT_EXIT, WPARAM(0), LPARAM(0));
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
        let e = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: r,
            radiusY: r,
        };
        unsafe { rt.FillEllipse(&e, &b) };
    }
}

fn stroke_circle(
    rt: &ID2D1HwndRenderTarget,
    cx: f32,
    cy: f32,
    r: f32,
    color: D2D1_COLOR_F,
    width: f32,
) {
    if let Some(b) = make_brush(rt, color) {
        let e = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: r,
            radiusY: r,
        };
        unsafe { rt.DrawEllipse(&e, &b, width, None) };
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

fn draw_nav_icon(rt: &ID2D1HwndRenderTarget, view: View, cx: f32, cy: f32, color: D2D1_COLOR_F) {
    match view {
        View::Dashboard => {
            fill_round(rt, rect(cx - 6.0, cy - 6.0, cx - 1.0, cy - 1.0), 1.0, color);
            fill_round(rt, rect(cx + 1.0, cy - 6.0, cx + 6.0, cy - 1.0), 1.0, color);
            fill_round(rt, rect(cx - 6.0, cy + 1.0, cx - 1.0, cy + 6.0), 1.0, color);
            fill_round(rt, rect(cx + 1.0, cy + 1.0, cx + 6.0, cy + 6.0), 1.0, color);
        }
        View::Replay => {
            stroke_circle(rt, cx, cy, 5.5, color, 1.4);
            fill_circle(rt, cx + 3.8, cy - 3.8, 1.8, color);
        }
        View::Recording => {
            stroke_circle(rt, cx, cy, 5.5, color, 1.4);
            fill_circle(rt, cx, cy, 2.4, color);
        }
        View::Audio => {
            fill_round(rt, rect(cx - 5.5, cy - 2.0, cx - 2.5, cy + 2.0), 1.0, color);
            fill_round(rt, rect(cx - 1.0, cy - 4.0, cx + 1.0, cy + 4.0), 1.0, color);
            fill_round(rt, rect(cx + 2.5, cy - 5.5, cx + 4.5, cy + 5.5), 1.0, color);
        }
        View::General => {
            fill_round(rt, rect(cx - 6.0, cy - 4.5, cx + 6.0, cy - 2.9), 0.8, color);
            fill_round(rt, rect(cx - 6.0, cy - 0.8, cx + 6.0, cy + 0.8), 0.8, color);
            fill_round(rt, rect(cx - 6.0, cy + 2.9, cx + 6.0, cy + 4.5), 0.8, color);
            fill_circle(rt, cx - 2.0, cy - 3.7, 2.0, color);
            fill_circle(rt, cx + 2.5, cy, 2.0, color);
            fill_circle(rt, cx - 1.0, cy + 3.7, 2.0, color);
        }
    }
}

fn draw_logo(rt: &ID2D1HwndRenderTarget, x: f32, y: f32, size: f32) {
    let s = size / 32.0;
    let outer = rect(x + 2.0 * s, y + 2.0 * s, x + 30.0 * s, y + 30.0 * s);
    fill_round(rt, outer, 7.0 * s, BG_PANEL);
    stroke_round(rt, outer, 7.0 * s, ACCENT_BORDER, 1.3);
    let inner = rect(x + 12.0 * s, y + 12.0 * s, x + 20.0 * s, y + 20.0 * s);
    fill_round(rt, inner, 1.8 * s, ACCENT);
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

fn delete_capture_confirmed(
    answer: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT,
) -> bool {
    answer == windows::Win32::UI::WindowsAndMessaging::IDYES
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{IDNO, IDYES};

    #[test]
    fn delete_capture_decision_only_accepts_idyes() {
        assert!(delete_capture_confirmed(IDYES));
        assert!(!delete_capture_confirmed(IDNO));
        assert!(!delete_capture_confirmed(
            windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT(0)
        ));
    }

    #[test]
    fn replay_custom_input_validators_reject_invalid_values_without_mutating_settings() {
        let settings = crate::settings::AppSettings::default();
        let original = (
            settings.replay.custom_width,
            settings.replay.custom_height,
            settings.replay.custom_fps,
            settings.replay.bitrate_mbps,
        );
        assert!(validate_custom_resolution(
            0,
            settings.replay.custom_height,
            settings.replay.codec
        )
        .is_err());
        assert!(validate_custom_fps(0).is_err());
        assert!(validate_custom_fps(241).is_err());
        assert!(validate_bitrate(3, true).is_err());
        assert!("abc".trim().parse::<u32>().is_err());
        assert_eq!(
            original,
            (
                settings.replay.custom_width,
                settings.replay.custom_height,
                settings.replay.custom_fps,
                settings.replay.bitrate_mbps
            )
        );
    }

    #[test]
    fn replay_config_equality_tracks_effective_values_only() {
        let settings = crate::settings::AppSettings::default();
        let _ = settings;
        // A preset switch that resolves to the same effective dimensions/FPS does not
        // require a replay restart; custom values remain stored independently.
        let config = |width, height, fps| EffectiveReplayConfig {
            width,
            height,
            fps,
            bitrate_mbps: 20,
            codec: VideoCodec::H264,
            preset: crate::settings::NvencPreset::P4,
            format: ContainerFormat::Mp4,
            duration_sec: 300,
            audio_track_mode: AudioTrackMode::SingleMixed,
            include_system_audio: true,
            include_microphone: false,
            audio_bitrate_kbps: 128,
            system_device_id: String::new(),
            microphone_device_id: String::new(),
        };
        assert_eq!(config(1920, 1080, 60), config(1920, 1080, 60));
        assert_ne!(config(1920, 1080, 60), config(1280, 720, 60));
    }
}
