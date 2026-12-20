//! Standalone Windows installer/uninstaller for FrameVault (`FrameVault-Setup-1.0.0.exe`).
//! Supports:
//!   FrameVault-Setup-1.0.0.exe       — interactive install
//!   FrameVault-Setup-1.0.0.exe /S    — silent install
//!   FrameVault-Setup-1.0.0.exe /U    — uninstall (preserves user settings & recordings)
//!   FrameVault-Setup-1.0.0.exe /U /S — silent uninstall

use std::fs;
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_DWORD,
    REG_SZ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO,
};

const APP_NAME: &str = "FrameVault";
const APP_VERSION: &str = "1.0.0";
const INSTALLED_EXE_NAME: &str = "FrameVault.exe";
const UNINSTALL_EXE_NAME: &str = "FrameVault-Setup-1.0.0.exe";
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FrameVault";

#[cfg(feature = "embed-exe")]
const EMBEDDED_FRAMEVAULT_EXE: &[u8] = include_bytes!("../../target/release/framevault.exe");

fn install_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Program Files"));
    local.join("Programs").join(APP_NAME)
}

#[cfg(not(feature = "embed-exe"))]
fn find_source_exe() -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    let parent = cur.parent()?;
    for name in ["FrameVault.exe", "framevault.exe"] {
        let p = parent.join(name);
        if p.exists() {
            return Some(p);
        }
    }
    let rel = PathBuf::from("target/release/framevault.exe");
    if rel.exists() {
        return Some(rel);
    }
    None
}

fn write_reg_sz(hkey: HKEY, name: &str, value: &str) {
    let n = HSTRING::from(name);
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    unsafe {
        let _ = RegSetValueExW(hkey, &n, 0, REG_SZ, Some(bytes));
    }
}

fn write_reg_dword(hkey: HKEY, name: &str, value: u32) {
    let n = HSTRING::from(name);
    let bytes = value.to_le_bytes();
    unsafe {
        let _ = RegSetValueExW(hkey, &n, 0, REG_DWORD, Some(&bytes));
    }
}

fn resolve_desktop_dir() -> Option<PathBuf> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-Command",
            "[Environment]::GetFolderPath('Desktop')",
        ])
        .output()
        .ok()?;
    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return Some(PathBuf::from(s));
        }
    }
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop"))
}

fn create_shortcut(target: &Path, shortcut_path: &Path) {
    if let Some(parent) = shortcut_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let script = format!(
        "$s=(New-Object -COM WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.WorkingDirectory='{}';$s.Description='FrameVault — Capture Everything. Keep Every Moment.';$s.Save()",
        shortcut_path.display().to_string().replace('\'', "''"),
        target.display().to_string().replace('\'', "''"),
        target
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
            .replace('\'', "''"),
    );
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .status();
}

fn do_install(silent: bool) -> Result<PathBuf, String> {
    let dest_dir = install_dir();
    fs::create_dir_all(&dest_dir).map_err(|e| format!("Failed to create install folder: {e}"))?;

    let dest_exe = dest_dir.join(INSTALLED_EXE_NAME);

    #[cfg(feature = "embed-exe")]
    {
        fs::write(&dest_exe, EMBEDDED_FRAMEVAULT_EXE)
            .map_err(|e| format!("Failed to write {INSTALLED_EXE_NAME}: {e}"))?;
    }

    #[cfg(not(feature = "embed-exe"))]
    {
        let src = find_source_exe()
            .ok_or_else(|| "Could not find FrameVault.exe next to the installer.".to_string())?;
        fs::copy(&src, &dest_exe)
            .map_err(|e| format!("Failed to copy {INSTALLED_EXE_NAME}: {e}"))?;
    }

    let dest_setup = dest_dir.join(UNINSTALL_EXE_NAME);
    if let Ok(cur) = std::env::current_exe() {
        if cur != dest_setup {
            let _ = fs::copy(&cur, &dest_setup);
        }
    }

    // Start Menu shortcut
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let start_menu = PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs")
            .join(format!("{APP_NAME}.lnk"));
        create_shortcut(&dest_exe, &start_menu);
    }

    // Desktop shortcut (resolves redirected OneDrive Desktop automatically)
    if let Some(desktop_dir) = resolve_desktop_dir() {
        let desktop = desktop_dir.join(format!("{APP_NAME}.lnk"));
        create_shortcut(&dest_exe, &desktop);
    }

    // Register in Add/Remove Programs (user settings in %APPDATA%\FrameVault are preserved on uninstall)
    let mut hkey = HKEY::default();
    unsafe {
        if RegCreateKeyW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), &mut hkey).is_ok() {
            write_reg_sz(hkey, "DisplayName", APP_NAME);
            write_reg_sz(hkey, "DisplayVersion", APP_VERSION);
            write_reg_sz(hkey, "Publisher", "FrameVault Contributors");
            write_reg_sz(hkey, "InstallLocation", &dest_dir.to_string_lossy());
            write_reg_sz(hkey, "DisplayIcon", &dest_exe.to_string_lossy());
            write_reg_sz(
                hkey,
                "UninstallString",
                &format!("\"{}\" /U", dest_setup.display()),
            );
            write_reg_dword(hkey, "NoModify", 1);
            write_reg_dword(hkey, "NoRepair", 1);
            let _ = RegCloseKey(hkey);
        }
    }

    if !silent {
        let msg = HSTRING::from(format!(
            "FrameVault v{APP_VERSION} installed successfully!\n\nLocation: {}\nShortcuts added to Start Menu and Desktop.\nUser settings and recordings are stored separately and preserved on uninstall.",
            dest_dir.display()
        ));
        unsafe {
            MessageBoxW(
                None,
                &msg,
                w!("FrameVault Setup"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    Ok(dest_dir)
}

fn do_uninstall(silent: bool) {
    let dest_dir = install_dir();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let start_menu = PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs")
            .join(format!("{APP_NAME}.lnk"));
        let _ = fs::remove_file(start_menu);
    }
    if let Some(desktop_dir) = resolve_desktop_dir() {
        let desktop = desktop_dir.join(format!("{APP_NAME}.lnk"));
        let _ = fs::remove_file(desktop);
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
    let _ = fs::remove_file(dest_dir.join(INSTALLED_EXE_NAME));
    let _ = fs::remove_file(dest_dir.join("framevault.exe"));
    // Intentionally preserves %APPDATA%\FrameVault\settings.json and user recordings/screenshots.
    if !silent {
        unsafe {
            MessageBoxW(
                None,
                w!("FrameVault has been uninstalled.\n\nYour settings (%APPDATA%\\FrameVault) and saved recordings were preserved."),
                w!("FrameVault Uninstall"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("/U"));

    if uninstall {
        do_uninstall(silent);
        return;
    }

    if !silent {
        let confirm = unsafe {
            MessageBoxW(
                None,
                w!("Install FrameVault v1.0.0 for the current user?\n\nDestination: %LOCALAPPDATA%\\Programs\\FrameVault\nExisting user settings and recordings will be preserved."),
                w!("FrameVault Setup"),
                MB_YESNO | MB_ICONINFORMATION,
            )
        };
        if confirm != IDYES {
            return;
        }
    }

    if let Err(err) = do_install(silent) {
        if !silent {
            let msg = HSTRING::from(err);
            unsafe {
                MessageBoxW(
                    None,
                    &msg,
                    w!("FrameVault Setup Error"),
                    MB_OK | MB_ICONERROR,
                );
            }
        } else {
            eprintln!("{err}");
        }
        std::process::exit(1);
    }
}
