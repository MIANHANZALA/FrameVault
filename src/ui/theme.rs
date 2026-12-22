use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

// Layered deep charcoal/obsidian surface hierarchy
pub const BG_APP: D2D1_COLOR_F = rgb(0x0B, 0x0D, 0x10);
pub const BG_CHROME: D2D1_COLOR_F = rgb(0x0F, 0x12, 0x16);
pub const BG_PANEL: D2D1_COLOR_F = rgb(0x14, 0x18, 0x1E);
pub const BG_PANEL_HOVER: D2D1_COLOR_F = rgb(0x19, 0x1E, 0x26);
pub const BG_INPUT: D2D1_COLOR_F = rgb(0x10, 0x14, 0x1A);
pub const BG_ELEVATED: D2D1_COLOR_F = rgb(0x1E, 0x24, 0x2D);
pub const BG_ELEVATED_HOVER: D2D1_COLOR_F = rgb(0x25, 0x2C, 0x37);

// Refined translucent hairlines & borders
pub const BORDER_SUBTLE: D2D1_COLOR_F = rgba(255, 255, 255, 0.06);
pub const BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.10);
pub const BORDER_STRONG: D2D1_COLOR_F = rgba(255, 255, 255, 0.18);

// Typography hierarchy
pub const TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xEC, 0xF0, 0xF4);
pub const TEXT_SECONDARY: D2D1_COLOR_F = rgb(0x9A, 0xA6, 0xB5);
pub const TEXT_MUTED: D2D1_COLOR_F = rgb(0x66, 0x72, 0x82);
pub const TEXT_DARK: D2D1_COLOR_F = rgb(0x0A, 0x12, 0x00);
pub const WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);

// Selective NVIDIA green (#76B900) accents
pub const ACCENT: D2D1_COLOR_F = rgb(0x76, 0xB9, 0x00);
pub const ACCENT_HOVER: D2D1_COLOR_F = rgb(0x86, 0xCF, 0x08);
pub const ACCENT_PRESSED: D2D1_COLOR_F = rgb(0x64, 0x9E, 0x00);
pub const ACCENT_SOFT: D2D1_COLOR_F = rgba(0x76, 0xB9, 0x00, 0.12);
pub const ACCENT_BORDER: D2D1_COLOR_F = rgba(0x76, 0xB9, 0x00, 0.36);

// Semantic status colors
pub const REC: D2D1_COLOR_F = rgb(0xE5, 0x48, 0x4D);
pub const REC_HOVER: D2D1_COLOR_F = rgb(0xEE, 0x5A, 0x5E);
pub const REC_PRESSED: D2D1_COLOR_F = rgb(0xC9, 0x3A, 0x3E);
pub const REC_SOFT: D2D1_COLOR_F = rgba(0xE5, 0x48, 0x4D, 0.12);
pub const REC_BORDER: D2D1_COLOR_F = rgba(0xE5, 0x48, 0x4D, 0.40);
pub const REC_TEXT: D2D1_COLOR_F = rgb(0xFF, 0xC4, 0xC6);

pub const AMBER: D2D1_COLOR_F = rgb(0xE5, 0xA9, 0x3B);
pub const AMBER_SOFT: D2D1_COLOR_F = rgba(0xE5, 0xA9, 0x3B, 0.12);
pub const AMBER_BORDER: D2D1_COLOR_F = rgba(0xE5, 0xA9, 0x3B, 0.40);

pub const TOGGLE_OFF_TRACK: D2D1_COLOR_F = rgb(0x1E, 0x24, 0x2D);
pub const TOGGLE_OFF_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.16);
pub const TOGGLE_OFF_THUMB: D2D1_COLOR_F = rgb(0x9A, 0xA6, 0xB5);

// Spacing & Radii Design System Tokens (DIPs)
#[allow(dead_code)]
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

pub const RADIUS_SM: f32 = 5.0;
pub const RADIUS_MD: f32 = 8.0;
#[allow(dead_code)]
pub const RADIUS_LG: f32 = 10.0;

pub const CTRL_H: f32 = 30.0;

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

pub const fn with_alpha(c: D2D1_COLOR_F, alpha_mul: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a * alpha_mul,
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
