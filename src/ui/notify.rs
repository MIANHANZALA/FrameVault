//! Compact, non-intrusive bottom-right dark notification popup.
//!
//! Uses a native Win32 `WS_POPUP` window with `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//! so it never interrupts gameplay, never steals keyboard focus, respects the Windows monitor work
//! area above the taskbar across DPI scaling and multi-monitor setups, sizes itself dynamically from
//! its wrapped text content, works when FrameVault is minimized or hidden in the system tray, and
//! auto-dismisses after ~3.5s.

use crate::ui::theme::{ACCENT, AMBER, BG_PANEL, BORDER_STRONG, REC, TEXT_PRIMARY, TEXT_SECONDARY};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, ValidateRect, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowRect, KillTimer,
    PostMessageW, RegisterClassW, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, HWND_TOPMOST, MSG, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TOAST_W_DIP: f32 = 340.0;
const TOAST_MIN_H_DIP: f32 = 64.0;
const TOAST_MAX_H_DIP: f32 = 156.0;
const TOAST_MARGIN_DIP: f32 = 16.0;
const TOAST_ACCENT_W_DIP: f32 = 4.0;
const TOAST_PAD_LEFT_DIP: f32 = 44.0; // accent bar + status icon badge + gap
const TOAST_PAD_RIGHT_DIP: f32 = 14.0;
const TOAST_PAD_V_DIP: f32 = 12.0;
const TOAST_GAP_DIP: f32 = 4.0;
const TOAST_MAX_TITLE_H_DIP: f32 = 38.0;
const TOAST_MAX_DETAIL_H_DIP: f32 = 68.0;
const TOAST_DURATION_MS: u32 = 3500;
const TIMER_DISMISS: usize = 77;
const WM_SHOW_TOAST: u32 = 0x8000 + 91;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Success,
    Recording,
    Error,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkRectPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for WorkRectPx {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastLayout {
    pub x_px: i32,
    pub y_px: i32,
    pub width_px: i32,
    pub height_px: i32,
    pub width_dip: f32,
    pub height_dip: f32,
    pub dpi: u32,
}

/// Computes the exact physical pixel rectangle for a notification popup positioned inside `work`,
/// strictly above the taskbar with DPI-scaled margins and clamped dimensions.
pub fn compute_toast_rect(
    work: WorkRectPx,
    content_w_dip: f32,
    content_h_dip: f32,
    dpi: u32,
) -> ToastLayout {
    let dpi = dpi.max(96);
    let scale = dpi as f32 / 96.0;
    let margin_px = (TOAST_MARGIN_DIP * scale).round() as i32;

    let work_w = (work.right - work.left).max(160);
    let work_h = (work.bottom - work.top).max(80);
    let max_w_px = (work_w - margin_px * 2).max(160);
    let max_h_px = (work_h - margin_px * 2).max(56);

    let width_px = (content_w_dip * scale).ceil().clamp(160.0, max_w_px as f32) as i32;
    let height_px = (content_h_dip * scale).ceil().clamp(56.0, max_h_px as f32) as i32;

    let x_px = (work.right - width_px - margin_px).max(work.left + margin_px);
    let y_px = (work.bottom - height_px - margin_px).max(work.top + margin_px);

    ToastLayout {
        x_px,
        y_px,
        width_px,
        height_px,
        width_dip: width_px as f32 / scale,
        height_dip: height_px as f32 / scale,
        dpi,
    }
}

#[derive(Debug, Clone)]
struct ToastPayload {
    kind: NotifyKind,
    title: String,
    detail: String,
}

struct ToastState {
    last_key: String,
    last_at: Instant,
    hwnd_raw: isize,
    payload: Option<ToastPayload>,
    last_layout: Option<ToastLayout>,
}

static STATE: OnceLock<Mutex<ToastState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<ToastState> {
    STATE.get_or_init(|| {
        Mutex::new(ToastState {
            last_key: String::new(),
            last_at: Instant::now() - Duration::from_secs(10),
            hwnd_raw: 0,
            payload: None,
            last_layout: None,
        })
    })
}

/// Shows a small bottom-right Windows notification without stealing focus.
/// Rapid duplicate notifications with the same title+detail within 1.5s are ignored.
pub fn show_notification(kind: NotifyKind, title: impl Into<String>, detail: impl Into<String>) {
    let title = title.into();
    let detail = detail.into();
    let key = format!("{title}|{detail}");

    let hwnd_to_post = {
        let Ok(mut st) = state_lock().lock() else {
            return;
        };
        if st.last_key == key && st.last_at.elapsed() < Duration::from_millis(1500) {
            return;
        }
        st.last_key = key;
        st.last_at = Instant::now();
        st.payload = Some(ToastPayload {
            kind,
            title,
            detail,
        });
        st.hwnd_raw
    };

    if hwnd_to_post == 0 {
        // Spawn a tiny dedicated UI thread for the notification popup so it works
        // independently of whether the main FrameVault window is open or hidden.
        let _ = std::thread::Builder::new()
            .name("fv-notify".into())
            .spawn(|| unsafe { run_toast_thread() });
    } else {
        unsafe {
            let hwnd = HWND(hwnd_to_post as *mut core::ffi::c_void);
            let _ = PostMessageW(hwnd, WM_SHOW_TOAST, WPARAM(0), LPARAM(0));
        }
    }
}

/// Returns `(window_rect, work_area_rect, dpi)` for the live notification popup if created.
/// Used by `--self-test` to verify the toast stays strictly inside the monitor work area.
pub fn verify_current_toast_geometry() -> Option<(RECT, RECT, u32)> {
    let (hwnd_raw, layout) = {
        let st = state_lock().lock().ok()?;
        (st.hwnd_raw, st.last_layout)
    };
    if hwnd_raw == 0 {
        return None;
    }
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return None;
        }
        let (work, dpi) = query_work_area_and_dpi(hwnd);
        let used_dpi = layout.map(|l| l.dpi).unwrap_or(dpi);
        Some((
            wr,
            RECT {
                left: work.left,
                top: work.top,
                right: work.right,
                bottom: work.bottom,
            },
            used_dpi,
        ))
    }
}

unsafe fn query_work_area_and_dpi(hwnd: HWND) -> (WorkRectPx, u32) {
    let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
        WorkRectPx::from(mi.rcWork)
    } else {
        let mut spi = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut spi as *mut RECT as *mut _),
            Default::default(),
        )
        .is_ok()
        {
            WorkRectPx::from(spi)
        } else {
            WorkRectPx {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            }
        }
    };

    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let dpi = if !hmon.is_invalid()
        && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
        && dpi_x >= 96
    {
        dpi_x
    } else {
        GetDpiForWindow(hwnd).max(96)
    };
    (work, dpi)
}

struct MeasuredText {
    title_layout: Option<IDWriteTextLayout>,
    title_h_dip: f32,
    detail_layout: Option<IDWriteTextLayout>,
    detail_h_dip: f32,
    content_h_dip: f32,
}

struct ToastRenderer {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    fmt_title: IDWriteTextFormat,
    fmt_detail: IDWriteTextFormat,
    fmt_icon: IDWriteTextFormat,
}

impl ToastRenderer {
    fn new() -> Option<Self> {
        unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mk_wrapped = |sz: f32, weight| -> Option<IDWriteTextFormat> {
                let f = dw
                    .CreateTextFormat(
                        w!("Segoe UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        sz,
                        w!("en-US"),
                    )
                    .ok()?;
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK);
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                Some(f)
            };
            let fmt_title = mk_wrapped(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let fmt_detail = mk_wrapped(11.5, DWRITE_FONT_WEIGHT_NORMAL)?;
            let fmt_icon = dw
                .CreateTextFormat(
                    w!("Segoe UI Symbol"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("en-US"),
                )
                .ok()?;
            let _ = fmt_icon.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt_icon.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            Some(Self {
                d2d,
                dw,
                rt: None,
                fmt_title,
                fmt_detail,
                fmt_icon,
            })
        }
    }

    fn measure(&self, payload: &ToastPayload, toast_w_dip: f32) -> MeasuredText {
        let max_text_w = (toast_w_dip - TOAST_PAD_LEFT_DIP - TOAST_PAD_RIGHT_DIP).max(100.0);
        unsafe {
            let make_layout = |text: &str,
                               fmt: &IDWriteTextFormat,
                               max_h: f32|
             -> (Option<IDWriteTextLayout>, f32) {
                if text.is_empty() {
                    return (None, 0.0);
                }
                let wide: Vec<u16> = text.encode_utf16().collect();
                match self.dw.CreateTextLayout(&wide, fmt, max_text_w, max_h) {
                    Ok(layout) => {
                        let mut metrics = DWRITE_TEXT_METRICS::default();
                        let h = if layout.GetMetrics(&mut metrics).is_ok() {
                            metrics.height.clamp(14.0, max_h)
                        } else {
                            18.0
                        };
                        (Some(layout), h)
                    }
                    Err(_) => (None, 18.0),
                }
            };

            let (title_layout, title_h_dip) =
                make_layout(&payload.title, &self.fmt_title, TOAST_MAX_TITLE_H_DIP);
            let (detail_layout, detail_h_dip) =
                make_layout(&payload.detail, &self.fmt_detail, TOAST_MAX_DETAIL_H_DIP);

            let content_h_dip = (TOAST_PAD_V_DIP
                + title_h_dip
                + if detail_h_dip > 0.0 {
                    TOAST_GAP_DIP + detail_h_dip
                } else {
                    0.0
                }
                + TOAST_PAD_V_DIP)
                .clamp(TOAST_MIN_H_DIP, TOAST_MAX_H_DIP);

            MeasuredText {
                title_layout,
                title_h_dip,
                detail_layout,
                detail_h_dip,
                content_h_dip,
            }
        }
    }

    fn paint(&mut self, hwnd: HWND, payload: &ToastPayload, layout: ToastLayout) {
        let measured = self.measure(payload, layout.width_dip);
        unsafe {
            let pixel_size = D2D_SIZE_U {
                width: layout.width_px.max(1) as u32,
                height: layout.height_px.max(1) as u32,
            };
            if self.rt.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES::default();
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: pixel_size,
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.rt = self.d2d.CreateHwndRenderTarget(&props, &hp).ok();
            } else if let Some(rt) = &self.rt {
                let _ = rt.Resize(&pixel_size);
            }
            let Some(rt) = &self.rt else {
                return;
            };
            let dpi_f = layout.dpi.max(96) as f32;
            rt.SetDpi(dpi_f, dpi_f);
            let Ok(base) = rt.cast::<ID2D1RenderTarget>() else {
                return;
            };

            let (accent, icon_glyph) = match payload.kind {
                NotifyKind::Success => (ACCENT, "\u{2713}"),
                NotifyKind::Recording => (REC, "\u{25CF}"),
                NotifyKind::Error => (REC, "!"),
                NotifyKind::Info => (AMBER, "i"),
            };

            let w = layout.width_dip;
            let h = layout.height_dip;

            rt.BeginDraw();
            rt.Clear(Some(&BG_PANEL));

            // Left accent bar
            if let Ok(acc_b) = base.CreateSolidColorBrush(&accent, None) {
                let bar = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: TOAST_ACCENT_W_DIP,
                    bottom: h,
                };
                rt.FillRectangle(&bar, &acc_b);

                // Status icon circle
                let icon_cx = 23.0;
                let icon_cy = h * 0.5;
                let circle_bg = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                    r: accent.r,
                    g: accent.g,
                    b: accent.b,
                    a: 0.16,
                };
                if let Ok(cb) = base.CreateSolidColorBrush(&circle_bg, None) {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: icon_cx,
                                y: icon_cy,
                            },
                            radiusX: 11.0,
                            radiusY: 11.0,
                        },
                        &cb,
                    );
                }
                let icon_wide: Vec<u16> = icon_glyph.encode_utf16().collect();
                rt.DrawText(
                    &icon_wide,
                    &self.fmt_icon,
                    &D2D_RECT_F {
                        left: icon_cx - 11.0,
                        top: icon_cy - 11.0,
                        right: icon_cx + 11.0,
                        bottom: icon_cy + 11.0,
                    },
                    &acc_b,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            // Outer border
            if let Ok(border_b) = base.CreateSolidColorBrush(&BORDER_STRONG, None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 0.5,
                        top: 0.5,
                        right: w - 0.5,
                        bottom: h - 0.5,
                    },
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                rt.DrawRoundedRectangle(&rr, &border_b, 1.0, None);
            }

            // Vertically center the measured title + detail block inside the card.
            let total_text_h = measured.title_h_dip
                + if measured.detail_h_dip > 0.0 {
                    TOAST_GAP_DIP + measured.detail_h_dip
                } else {
                    0.0
                };
            let title_y = ((h - total_text_h) * 0.5).max(TOAST_PAD_V_DIP * 0.75);

            if let (Some(tl), Ok(tb)) = (
                &measured.title_layout,
                base.CreateSolidColorBrush(&TEXT_PRIMARY, None),
            ) {
                rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: TOAST_PAD_LEFT_DIP,
                        y: title_y,
                    },
                    tl,
                    &tb,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }

            if let (Some(dl), Ok(db)) = (
                &measured.detail_layout,
                base.CreateSolidColorBrush(&TEXT_SECONDARY, None),
            ) {
                let detail_y = title_y + measured.title_h_dip + TOAST_GAP_DIP;
                rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: TOAST_PAD_LEFT_DIP,
                        y: detail_y,
                    },
                    dl,
                    &db,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }

            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }
}

static RENDERER: OnceLock<Mutex<Option<ToastRenderer>>> = OnceLock::new();

unsafe fn run_toast_thread() {
    let Ok(hinst) = GetModuleHandleW(None) else {
        return;
    };
    let class_name = w!("FrameVaultToastPopup");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(toast_wndproc),
        hInstance: hinst.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);

    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_name,
        &HSTRING::from("FrameVault Notification"),
        WS_POPUP,
        0,
        0,
        TOAST_W_DIP as i32,
        TOAST_MIN_H_DIP as i32,
        None,
        None,
        hinst,
        None,
    ) else {
        return;
    };

    if let Ok(mut st) = state_lock().lock() {
        st.hwnd_raw = hwnd.0 as isize;
    }

    let _ = RENDERER.get_or_init(|| Mutex::new(ToastRenderer::new()));
    show_current(hwnd);

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

unsafe fn show_current(hwnd: HWND) {
    let payload = state_lock().lock().ok().and_then(|st| st.payload.clone());
    let (work, dpi) = query_work_area_and_dpi(hwnd);

    let content_h_dip = match (&payload, RENDERER.get()) {
        (Some(p), Some(r_lock)) => r_lock
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| r.measure(p, TOAST_W_DIP).content_h_dip))
            .unwrap_or(TOAST_MIN_H_DIP),
        _ => TOAST_MIN_H_DIP,
    };

    let layout = compute_toast_rect(work, TOAST_W_DIP, content_h_dip, dpi);
    if let Ok(mut st) = state_lock().lock() {
        st.last_layout = Some(layout);
    }

    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        layout.x_px,
        layout.y_px,
        layout.width_px,
        layout.height_px,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    let _ = KillTimer(hwnd, TIMER_DISMISS);
    let _ = SetTimer(hwnd, TIMER_DISMISS, TOAST_DURATION_MS, None);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
}

unsafe extern "system" fn toast_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SHOW_TOAST => {
            show_current(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DISMISS {
                let _ = KillTimer(hwnd, TIMER_DISMISS);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let (payload, layout) = state_lock()
                .lock()
                .ok()
                .map(|st| (st.payload.clone(), st.last_layout))
                .unwrap_or((None, None));
            if let (Some(p), Some(r_lock)) = (payload, RENDERER.get()) {
                let layout = layout.unwrap_or_else(|| {
                    let (work, dpi) = query_work_area_and_dpi(hwnd);
                    compute_toast_rect(work, TOAST_W_DIP, TOAST_MIN_H_DIP, dpi)
                });
                if let Ok(mut r_opt) = r_lock.lock() {
                    if let Some(r) = r_opt.as_mut() {
                        r.paint(hwnd, &p, layout);
                    }
                }
            }
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut st) = state_lock().lock() {
                st.hwnd_raw = 0;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_inside_work(layout: ToastLayout, work: WorkRectPx) {
        assert!(
            layout.x_px >= work.left,
            "left {} < work.left {}",
            layout.x_px,
            work.left
        );
        assert!(
            layout.y_px >= work.top,
            "top {} < work.top {}",
            layout.y_px,
            work.top
        );
        assert!(
            layout.x_px + layout.width_px <= work.right,
            "right {} > work.right {}",
            layout.x_px + layout.width_px,
            work.right
        );
        assert!(
            layout.y_px + layout.height_px <= work.bottom,
            "bottom {} > work.bottom {}",
            layout.y_px + layout.height_px,
            work.bottom
        );
    }

    #[test]
    fn toast_fits_above_taskbar_across_resolutions_and_dpis() {
        let cases = [
            // (work_area, dpi, content_h_dip)
            (
                WorkRectPx {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1032,
                },
                96,
                64.0,
            ),
            (
                WorkRectPx {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1020,
                },
                120,
                84.0,
            ),
            (
                WorkRectPx {
                    left: 0,
                    top: 0,
                    right: 2560,
                    bottom: 1528,
                },
                144,
                96.0,
            ),
            (
                WorkRectPx {
                    left: 0,
                    top: 0,
                    right: 3840,
                    bottom: 2064,
                },
                192,
                120.0,
            ),
        ];

        for (work, dpi, h_dip) in cases {
            let layout = compute_toast_rect(work, TOAST_W_DIP, h_dip, dpi);
            assert_inside_work(layout, work);
            let scale = dpi as f32 / 96.0;
            let margin_px = (TOAST_MARGIN_DIP * scale).round() as i32;
            assert_eq!(layout.y_px + layout.height_px + margin_px, work.bottom);
            assert_eq!(layout.x_px + layout.width_px + margin_px, work.right);
        }
    }

    #[test]
    fn toast_respects_negative_multimonitor_and_top_left_taskbar() {
        // Secondary monitor to the left with top taskbar
        let left_mon = WorkRectPx {
            left: -1920,
            top: 48,
            right: 0,
            bottom: 1080,
        };
        let l1 = compute_toast_rect(left_mon, TOAST_W_DIP, 80.0, 96);
        assert_inside_work(l1, left_mon);

        // Left-side taskbar
        let left_tb = WorkRectPx {
            left: 80,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let l2 = compute_toast_rect(left_tb, TOAST_W_DIP, 90.0, 144);
        assert_inside_work(l2, left_tb);
    }

    #[test]
    fn toast_clamps_gracefully_in_small_work_area() {
        let tiny = WorkRectPx {
            left: 0,
            top: 0,
            right: 300,
            bottom: 140,
        };
        let layout = compute_toast_rect(tiny, TOAST_W_DIP, 156.0, 144);
        assert_inside_work(layout, tiny);
    }
}
