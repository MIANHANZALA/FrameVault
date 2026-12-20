use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

// Exact palette matching approved FrameVault-UI.html
pub const BG_APP: D2D1_COLOR_F = rgb(0x0D, 0x0F, 0x12);
pub const BG_CHROME: D2D1_COLOR_F = rgb(0x12, 0x15, 0x19);
pub const BG_PANEL: D2D1_COLOR_F = rgb(0x16, 0x1A, 0x20);
pub const BG_PANEL_HOVER: D2D1_COLOR_F = rgb(0x1B, 0x20, 0x27);
pub const BG_INPUT: D2D1_COLOR_F = rgb(0x1C, 0x21, 0x28);
pub const BG_ELEVATED: D2D1_COLOR_F = rgb(0x20, 0x26, 0x2F);
pub const BORDER: D2D1_COLOR_F = rgb(0x26, 0x2C, 0x36);
pub const BORDER_SUBTLE: D2D1_COLOR_F = rgb(0x1E, 0x24, 0x2D);
pub const BORDER_STRONG: D2D1_COLOR_F = rgb(0x3A, 0x43, 0x52);

pub const TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xE8, 0xEC, 0xEF);
pub const TEXT_SECONDARY: D2D1_COLOR_F = rgb(0x9A, 0xA5, 0xB1);
pub const TEXT_MUTED: D2D1_COLOR_F = rgb(0x6C, 0x77, 0x85);
pub const TEXT_DARK: D2D1_COLOR_F = rgb(0x0B, 0x12, 0x00);
pub const WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);

pub const ACCENT: D2D1_COLOR_F = rgb(0x76, 0xB9, 0x00);
pub const ACCENT_HOVER: D2D1_COLOR_F = rgb(0x84, 0xCC, 0x0A);
pub const ACCENT_SOFT: D2D1_COLOR_F = rgba(0x76, 0xB9, 0x00, 0.14);
pub const ACCENT_BORDER: D2D1_COLOR_F = rgba(0x76, 0xB9, 0x00, 0.40);

pub const REC: D2D1_COLOR_F = rgb(0xE5, 0x48, 0x4D);
pub const REC_SOFT: D2D1_COLOR_F = rgba(0xE5, 0x48, 0x4D, 0.14);
pub const REC_BORDER: D2D1_COLOR_F = rgba(0xE5, 0x48, 0x4D, 0.45);
pub const REC_TEXT: D2D1_COLOR_F = rgb(0xFF, 0xC4, 0xC6);

pub const AMBER: D2D1_COLOR_F = rgb(0xD9, 0x9B, 0x26);
pub const AMBER_SOFT: D2D1_COLOR_F = rgba(0xD9, 0x9B, 0x26, 0.14);

pub const TOGGLE_OFF_TRACK: D2D1_COLOR_F = rgb(0x20, 0x26, 0x2F);
pub const TOGGLE_OFF_BORDER: D2D1_COLOR_F = rgb(0x3A, 0x43, 0x52);
pub const TOGGLE_OFF_THUMB: D2D1_COLOR_F = rgb(0xA8, 0xB3, 0xC0);

pub const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn enable_dark_titlebar(hwnd: HWND) {
    let dark: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Opens a native Windows folder picker dialog (`IFileOpenDialog` with `FOS_PICKFOLDERS`).
pub fn pick_folder_dialog(owner: HWND, title: &str) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        let _ = dialog.SetOptions(opts);
        let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dialog.SetTitle(PCWSTR(wide_title.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path
    }
}
