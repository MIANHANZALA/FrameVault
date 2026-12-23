//! Standalone Windows installer/uninstaller for FrameVault (`FrameVault-Setup-1.0.1.exe`).
//! Supports:
//!   FrameVault-Setup-1.0.1.exe       — interactive install
//!   FrameVault-Setup-1.0.1.exe /S    — silent install
//!   FrameVault-Setup-1.0.1.exe /U    — uninstall (preserves user settings & recordings)
//!   FrameVault-Setup-1.0.1.exe /U /S — silent uninstall

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_SZ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsWindow, MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION,
    MB_OK, MB_YESNO, WM_APP,
};

const APP_NAME: &str = "FrameVault";
const APP_VERSION: &str = "1.0.1";
const INSTALLED_EXE_NAME: &str = "FrameVault.exe";
const UNINSTALL_EXE_NAME: &str = "FrameVault-Setup-1.0.1.exe";
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FrameVault";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const WM_FRAMEVAULT_EXIT: u32 = WM_APP + 102;

fn graceful_shutdown_running_app(max_wait_ms: u64) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("FrameVaultMainWindow"), None) {
            let _ = PostMessageW(hwnd, WM_FRAMEVAULT_EXIT, WPARAM(0), LPARAM(0));
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(max_wait_ms) && IsWindow(hwnd).as_bool() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn candidate_desktop_dirs_from(
    resolved: Option<PathBuf>,
    profile: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in resolved.into_iter().chain(
        profile
            .into_iter()
            .flat_map(|p| [p.join("Desktop"), p.join("OneDrive").join("Desktop")]),
    ) {
        if !path.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &path) {
            dirs.push(path);
        }
    }
    dirs
}

fn candidate_desktop_dirs() -> Vec<PathBuf> {
    let resolved = resolve_desktop_dir();
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    candidate_desktop_dirs_from(resolved, profile)
}

fn is_setup_binary_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("framevault-setup-") && lower.ends_with(".exe")
}

fn remove_file_or_schedule(path: &Path, current_exe: Option<&Path>) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let is_current = current_exe.is_some_and(|current| {
        path.canonicalize()
            .ok()
            .zip(current.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
            || path == current
    });
    if is_current {
        let path_w = HSTRING::from(path.as_os_str());
        unsafe { MoveFileExW(&path_w, None, MOVEFILE_DELAY_UNTIL_REBOOT) }
            .map_err(|e| format!("{} (could not schedule deletion: {e})", path.display()))
    } else {
        fs::remove_file(path).map_err(|e| format!("{} ({e})", path.display()))
    }
}

fn delete_run_value() -> Result<(), String> {
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status.is_err() {
        return Err(format!("Could not open Run registry key: {}", status.0));
    }
    let status = unsafe { RegDeleteValueW(key, &HSTRING::from(APP_NAME)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else if status.is_err() {
        Err(format!(
            "Could not remove Run\\FrameVault registry value: {}",
            status.0
        ))
    } else {
        Ok(())
    }
}

fn delete_uninstall_key() -> Result<(), String> {
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY)) };
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else if status.is_err() {
        Err(format!(
            "Could not remove uninstall registry key: {}",
            status.0
        ))
    } else {
        Ok(())
    }
}

fn cleanup_install_dir(dest_dir: &Path, current_exe: Option<&Path>) -> Vec<String> {
    let mut errors = Vec::new();
    for name in ["FrameVault.exe", "framevault.exe"] {
        let path = dest_dir.join(name);
        if let Err(e) = remove_file_or_schedule(&path, current_exe) {
            errors.push(e);
        }
    }
    match fs::read_dir(dest_dir) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let path = entry.path();
                        if path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(is_setup_binary_name)
                        {
                            if let Err(e) = remove_file_or_schedule(&path, current_exe) {
                                errors.push(e);
                            }
                        }
                    }
                    Err(e) => {
                        errors.push(format!("Could not enumerate {} ({e})", dest_dir.display()))
                    }
                }
            }
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            errors.push(format!("Could not enumerate {} ({e})", dest_dir.display()))
        }
        Err(_) => {}
    }
    if dest_dir.exists() {
        if let Err(e) = fs::remove_dir(dest_dir) {
            let only_current_setup_remains = current_exe.is_some_and(|current| {
                let current = current
                    .canonicalize()
                    .unwrap_or_else(|_| current.to_path_buf());
                current.parent().is_some_and(|parent| parent == dest_dir)
                    && fs::read_dir(dest_dir).ok().is_some_and(|entries| {
                        let remaining: Vec<_> =
                            entries.flatten().map(|entry| entry.path()).collect();
                        remaining.len() == 1
                            && remaining[0]
                                .canonicalize()
                                .unwrap_or_else(|_| remaining[0].clone())
                                == current
                    })
            });
            if !only_current_setup_remains {
                errors.push(format!("{} ({e})", dest_dir.display()));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_candidates_include_resolved_and_profile_locations_once() {
        let profile = PathBuf::from(r"C:\Users\tester");
        let resolved = profile.join("Desktop");
        let dirs = candidate_desktop_dirs_from(Some(resolved.clone()), Some(profile.clone()));
        assert_eq!(
            dirs,
            vec![resolved, profile.join("OneDrive").join("Desktop")]
        );
    }

    #[test]
    fn setup_binary_name_matches_prefix_and_exe_case_insensitively() {
        assert!(is_setup_binary_name("FrameVault-Setup-1.0.1.exe"));
        assert!(is_setup_binary_name("framevault-setup-old.EXE"));
        assert!(!is_setup_binary_name("FrameVault.exe"));
        assert!(!is_setup_binary_name("FrameVault-Setup.exe"));
    }

    #[test]
    fn cleanup_removes_empty_dir_and_leaves_unrelated_files_in_nonempty_dir() {
        let root =
            std::env::temp_dir().join(format!("framevault-cleanup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(cleanup_install_dir(&empty, None).is_empty());
        assert!(!empty.exists());

        let nonempty = root.join("nonempty");
        fs::create_dir_all(&nonempty).unwrap();
        let unrelated = nonempty.join("notes.txt");
        fs::write(&unrelated, "keep").unwrap();
        let errors = cleanup_install_dir(&nonempty, None);
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
        assert!(nonempty.exists());
        assert!(!errors.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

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
    graceful_shutdown_running_app(5000);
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

fn do_uninstall(silent: bool) -> Result<(), String> {
    graceful_shutdown_running_app(5000);
    let dest_dir = install_dir();
    let mut errors = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let start_menu = PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs")
            .join(format!("{APP_NAME}.lnk"));
        if let Err(e) = fs::remove_file(&start_menu) {
            if start_menu.exists() {
                errors.push(format!("{} ({e})", start_menu.display()));
            }
        }
    } else {
        errors.push("APPDATA is not set; could not locate the Start Menu shortcut".into());
    }
    for desktop_dir in candidate_desktop_dirs() {
        let desktop = desktop_dir.join(format!("{APP_NAME}.lnk"));
        if let Err(e) = fs::remove_file(&desktop) {
            if desktop.exists() {
                errors.push(format!("{} ({e})", desktop.display()));
            }
        }
    }
    if let Err(e) = delete_run_value() {
        errors.push(e);
    }
    if let Err(e) = delete_uninstall_key() {
        errors.push(e);
    }
    let current_exe = std::env::current_exe().ok();
    errors.extend(cleanup_install_dir(&dest_dir, current_exe.as_deref()));
    // Intentionally preserves %APPDATA%\FrameVault\settings.json and user recordings/screenshots.
    if !errors.is_empty() {
        return Err(format!(
            "Uninstall could not remove:\n• {}",
            errors.join("\n• ")
        ));
    }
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
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("/U"));

    if uninstall {
        if let Err(err) = do_uninstall(silent) {
            if !silent {
                let msg = HSTRING::from(err);
                unsafe {
                    MessageBoxW(
                        None,
                        &msg,
                        w!("FrameVault Uninstall Error"),
                        MB_OK | MB_ICONERROR,
                    );
                }
            } else {
                eprintln!("{err}");
            }
            std::process::exit(1);
        }
        return;
    }

    if !silent {
        let confirm = unsafe {
            MessageBoxW(
                None,
                w!("Install FrameVault v1.0.1 for the current user?\n\nDestination: %LOCALAPPDATA%\\Programs\\FrameVault\nExisting user settings and recordings will be preserved."),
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
