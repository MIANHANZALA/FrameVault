//! Compact, non-intrusive bottom-right dark notification popup.
//!
//! Uses a native Win32 `WS_POPUP` window with `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//! so it never interrupts gameplay, never steals keyboard focus, respects the Windows work area,
//! works when FrameVault is minimized or hidden in the system tray, and auto-dismisses after ~3s.

use crate::ui::theme::{ACCENT, AMBER, BG_PANEL, BORDER_STRONG, REC, TEXT_PRIMARY, TEXT_SECONDARY};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, RegisterClassW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, HWND_TOPMOST, MSG,
    SPI_GETWORKAREA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WM_DESTROY, WM_PAINT, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TOAST_W: i32 = 316;
const TOAST_H: i32 = 64;
const TOAST_MARGIN: i32 = 16;
const TOAST_DURATION_MS: u32 = 3000;
const TIMER_DISMISS: usize = 77;
const WM_SHOW_TOAST: u32 = 0x8000 + 91;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Success,
    Recording,
    Error,
    Info,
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
}

static STATE: OnceLock<Mutex<ToastState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<ToastState> {
    STATE.get_or_init(|| {
        Mutex::new(ToastState {
            last_key: String::new(),
            last_at: Instant::now() - Duration::from_secs(10),
            hwnd_raw: 0,
            payload: None,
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
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                WM_SHOW_TOAST,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

struct ToastRenderer {
    _d2d: ID2D1Factory,
    _dw: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    fmt_title: IDWriteTextFormat,
    fmt_detail: IDWriteTextFormat,
}

impl ToastRenderer {
    fn new() -> Option<Self> {
        unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mk = |sz: f32, weight| -> Option<IDWriteTextFormat> {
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
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                Some(f)
            };
            let fmt_title = mk(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let fmt_detail = mk(11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            Some(Self {
                _d2d: d2d,
                _dw: dw,
                rt: None,
                fmt_title,
                fmt_detail,
            })
        }
    }

    fn paint(&mut self, hwnd: HWND, payload: &ToastPayload) {
        unsafe {
            if self.rt.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES::default();
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                        width: TOAST_W as u32,
                        height: TOAST_H as u32,
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.rt = self._d2d.CreateHwndRenderTarget(&props, &hp).ok();
            }
            let Some(rt) = &self.rt else {
                return;
            };
            let Ok(base) = rt.cast::<ID2D1RenderTarget>() else {
                return;
            };

            let accent = match payload.kind {
                NotifyKind::Success => ACCENT,
                NotifyKind::Recording => REC,
                NotifyKind::Error => REC,
                NotifyKind::Info => AMBER,
            };

            rt.BeginDraw();
            rt.Clear(Some(&BG_PANEL));

            if let Ok(border_b) = base.CreateSolidColorBrush(&BORDER_STRONG, None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 0.5,
                        top: 0.5,
                        right: TOAST_W as f32 - 0.5,
                        bottom: TOAST_H as f32 - 0.5,
                    },
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                rt.DrawRoundedRectangle(&rr, &border_b, 1.0, None);
            }

            if let Ok(acc_b) = base.CreateSolidColorBrush(&accent, None) {
                let bar = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: 4.0,
                    bottom: TOAST_H as f32,
                };
                rt.FillRectangle(&bar, &acc_b);
            }

            if let Ok(tb) = base.CreateSolidColorBrush(&TEXT_PRIMARY, None) {
                let wide: Vec<u16> = payload.title.encode_utf16().collect();
                rt.DrawText(
                    &wide,
                    &self.fmt_title,
                    &D2D_RECT_F {
                        left: 16.0,
                        top: 10.0,
                        right: TOAST_W as f32 - 12.0,
                        bottom: 32.0,
                    },
                    &tb,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            if let Ok(db) = base.CreateSolidColorBrush(&TEXT_SECONDARY, None) {
                let wide: Vec<u16> = payload.detail.encode_utf16().collect();
                rt.DrawText(
                    &wide,
                    &self.fmt_detail,
                    &D2D_RECT_F {
                        left: 16.0,
                        top: 32.0,
                        right: TOAST_W as f32 - 12.0,
                        bottom: 54.0,
                    },
                    &db,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }
}

static RENDERER: OnceLock<Mutex<Option<ToastRenderer>>> = OnceLock::new();

unsafe fn position_bottom_right(hwnd: HWND) {
    let mut work = RECT::default();
    let ok = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut work as *mut RECT as *mut _),
        Default::default(),
    )
    .is_ok();
    let (x, y) = if ok {
        (
            work.right - TOAST_W - TOAST_MARGIN,
            work.bottom - TOAST_H - TOAST_MARGIN,
        )
    } else {
        (100, 100)
    };
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, TOAST_W, TOAST_H, SWP_NOACTIVATE);
}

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
        TOAST_W,
        TOAST_H,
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
    position_bottom_right(hwnd);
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
            let payload = state_lock().lock().ok().and_then(|st| st.payload.clone());
            if let (Some(p), Some(r_lock)) = (payload, RENDERER.get()) {
                if let Ok(mut r_opt) = r_lock.lock() {
                    if let Some(r) = r_opt.as_mut() {
                        r.paint(hwnd, &p);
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
