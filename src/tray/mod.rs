use crate::error::Result;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, SetForegroundWindow,
    TrackPopupMenu, HICON, IDI_APPLICATION, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, WM_APP,
};

pub const WM_TRAY_ICON: u32 = WM_APP + 42;
pub const TRAY_MENU_OPEN: usize = 2001;
pub const TRAY_MENU_RECORD: usize = 2002;
pub const TRAY_MENU_SAVE_REPLAY: usize = 2003;
pub const TRAY_MENU_SCREENSHOT: usize = 2004;
pub const TRAY_MENU_EXIT: usize = 2005;

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "FrameVault";

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, icon: Option<HICON>, tooltip: &str) -> Result<Self> {
        let icon = match icon {
            Some(i) => i,
            None => unsafe { LoadIconW(None, IDI_APPLICATION)? },
        };
        let mut tray = Self {
            hwnd,
            icon,
            added: false,
        };
        tray.add(tooltip);
        Ok(tray)
    }

    fn make_data(&self, tooltip: &str) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };
        let wide: Vec<u16> = tooltip.encode_utf16().take(data.szTip.len() - 1).collect();
        for (i, ch) in wide.iter().enumerate() {
            data.szTip[i] = *ch;
        }
        data
    }

    fn add(&mut self, tooltip: &str) {
        let data = self.make_data(tooltip);
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                self.added = true;
            }
        }
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.added {
            return;
        }
        let data = self.make_data(tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    pub fn show_context_menu(&self, is_recording: bool, replay_enabled: bool, status_label: &str) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let status_h = HSTRING::from(status_label);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &status_h);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let rec_text = if is_recording {
                HSTRING::from("Stop Recording")
            } else {
                HSTRING::from("Start Recording")
            };
            let _ = AppendMenuW(menu, MF_STRING, TRAY_MENU_RECORD, &rec_text);

            let replay_flags = if replay_enabled {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let _ = AppendMenuW(
                menu,
                replay_flags,
                TRAY_MENU_SAVE_REPLAY,
                &HSTRING::from("Save Instant Replay"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                TRAY_MENU_SCREENSHOT,
                &HSTRING::from("Take Screenshot"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                TRAY_MENU_OPEN,
                &HSTRING::from("Open FrameVault"),
            );
            let _ = AppendMenuW(menu, MF_STRING, TRAY_MENU_EXIT, &HSTRING::from("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            self.added = false;
        }
    }
}

/// Registers or unregisters FrameVault in HKCU\...\Run for startup on Windows sign-in.
pub fn set_start_with_windows(enabled: bool) -> Result<()> {
    let key_path = HSTRING::from(RUN_KEY_PATH);
    let val_name = HSTRING::from(RUN_VALUE_NAME);
    let mut hkey = HKEY::default();
    unsafe {
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, &key_path, 0, KEY_SET_VALUE, &mut hkey);
        if status.is_err() {
            return Ok(());
        }
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" --minimized", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                let _ = RegSetValueExW(hkey, &val_name, 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, &val_name);
        }
        let _ = RegCloseKey(hkey);
    }
    Ok(())
}
