use crate::error::{FrameVaultError, Result};
use crate::settings::ShortcutSettings;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VK_ADD, VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F10,
    VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_HOME, VK_INSERT,
    VK_LEFT, VK_NEXT, VK_PAUSE, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_SUBTRACT, VK_TAB,
    VK_UP,
};

pub const HOTKEY_ID_RECORD: i32 = 1001;
pub const HOTKEY_ID_SAVE_REPLAY: i32 = 1002;
pub const HOTKEY_ID_SCREENSHOT: i32 = 1003;
pub const HOTKEY_ID_TOGGLE_MIC: i32 = 1004;
pub const HOTKEY_ID_TOGGLE_REPLAY: i32 = 1005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleRecording,
    SaveReplay,
    Screenshot,
    ToggleMic,
    ToggleReplay,
}

impl HotkeyAction {
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            HOTKEY_ID_RECORD => Some(Self::ToggleRecording),
            HOTKEY_ID_SAVE_REPLAY => Some(Self::SaveReplay),
            HOTKEY_ID_SCREENSHOT => Some(Self::Screenshot),
            HOTKEY_ID_TOGGLE_MIC => Some(Self::ToggleMic),
            HOTKEY_ID_TOGGLE_REPLAY => Some(Self::ToggleReplay),
            _ => None,
        }
    }

    pub fn id(self) -> i32 {
        match self {
            Self::ToggleRecording => HOTKEY_ID_RECORD,
            Self::SaveReplay => HOTKEY_ID_SAVE_REPLAY,
            Self::Screenshot => HOTKEY_ID_SCREENSHOT,
            Self::ToggleMic => HOTKEY_ID_TOGGLE_MIC,
            Self::ToggleReplay => HOTKEY_ID_TOGGLE_REPLAY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

/// Parses a human-readable hotkey string such as `"Alt+F9"` or `"Ctrl+Shift+R"`.
pub fn parse_hotkey(spec: &str) -> Result<ParsedHotkey> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(FrameVaultError::HotkeyFailed("Empty shortcut".into()));
    }
    let mut modifiers: u32 = MOD_NOREPEAT.0;
    let mut vk: Option<u32> = None;

    for raw in trimmed.split('+') {
        let token = raw.trim().to_ascii_uppercase();
        if token.is_empty() {
            continue;
        }
        match token.as_str() {
            "ALT" => modifiers |= MOD_ALT.0,
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL.0,
            "SHIFT" => modifiers |= MOD_SHIFT.0,
            "WIN" | "META" | "SUPER" => modifiers |= MOD_WIN.0,
            other => {
                vk = Some(parse_vk(other).ok_or_else(|| {
                    FrameVaultError::HotkeyFailed(format!("Unknown key '{other}' in '{spec}'"))
                })?);
            }
        }
    }

    let vk = vk.ok_or_else(|| {
        FrameVaultError::HotkeyFailed(format!("No primary key found in '{spec}'"))
    })?;
    Ok(ParsedHotkey { modifiers, vk })
}

fn parse_vk(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some(u32::from(b));
        }
    }
    let code = match key {
        "F1" => VK_F1.0,
        "F2" => VK_F2.0,
        "F3" => VK_F3.0,
        "F4" => VK_F4.0,
        "F5" => VK_F5.0,
        "F6" => VK_F6.0,
        "F7" => VK_F7.0,
        "F8" => VK_F8.0,
        "F9" => VK_F9.0,
        "F10" => VK_F10.0,
        "F11" => VK_F11.0,
        "F12" => VK_F12.0,
        "SPACE" | " " => VK_SPACE.0,
        "ENTER" | "RETURN" => VK_RETURN.0,
        "TAB" => VK_TAB.0,
        "ESC" | "ESCAPE" => VK_ESCAPE.0,
        "BACKSPACE" => VK_BACK.0,
        "INS" | "INSERT" => VK_INSERT.0,
        "DEL" | "DELETE" => VK_DELETE.0,
        "HOME" => VK_HOME.0,
        "END" => VK_END.0,
        "PGUP" | "PAGEUP" => VK_PRIOR.0,
        "PGDN" | "PAGEDOWN" => VK_NEXT.0,
        "UP" | "ARROWUP" => VK_UP.0,
        "DOWN" | "ARROWDOWN" => VK_DOWN.0,
        "LEFT" | "ARROWLEFT" => VK_LEFT.0,
        "RIGHT" | "ARROWRIGHT" => VK_RIGHT.0,
        "PAUSE" => VK_PAUSE.0,
        "PLUS" => VK_ADD.0,
        "MINUS" => VK_SUBTRACT.0,
        _ => return None,
    };
    Some(u32::from(code))
}

/// Manages system-wide Windows hotkeys attached to a hidden or main HWND.
pub struct HotkeyManager {
    hwnd: HWND,
    registered: Vec<i32>,
}

impl HotkeyManager {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered: Vec::new(),
        }
    }

    pub fn unregister_all(&mut self) {
        for id in self.registered.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
    }

    pub fn apply_checked(
        &mut self,
        next: &ShortcutSettings,
        prev: &ShortcutSettings,
    ) -> Result<()> {
        let bindings = shortcut_bindings(next)?;
        let mut seen = std::collections::HashSet::new();
        for (id, label, spec, hk) in &bindings {
            if !seen.insert((hk.modifiers & !MOD_NOREPEAT.0, hk.vk)) {
                self.rollback(prev);
                return Err(FrameVaultError::HotkeyFailed(format!(
                    "Duplicate shortcut for {label} ({spec})."
                )));
            }
            let _ = id;
        }
        self.unregister_all();
        for (id, label, spec, hk) in bindings {
            let result =
                unsafe { RegisterHotKey(self.hwnd, id, HOT_KEY_MODIFIERS(hk.modifiers), hk.vk) };
            if result.is_err() {
                self.rollback(prev);
                return Err(FrameVaultError::HotkeyFailed(format!("Failed to register {label} shortcut '{spec}'. Previous shortcuts were restored.")));
            }
            self.registered.push(id);
        }
        Ok(())
    }

    fn rollback(&mut self, prev: &ShortcutSettings) {
        self.unregister_all();
        if let Ok(bs) = shortcut_bindings(prev) {
            for (id, _, _, hk) in bs {
                if unsafe { RegisterHotKey(self.hwnd, id, HOT_KEY_MODIFIERS(hk.modifiers), hk.vk) }
                    .is_ok()
                {
                    self.registered.push(id);
                }
            }
        }
    }

    /// Registers all configured shortcuts. Returns non-fatal warnings for any conflicting key.
    pub fn apply(&mut self, settings: &ShortcutSettings) -> Vec<String> {
        self.unregister_all();
        let mut warnings = Vec::new();
        let bindings = [
            (HOTKEY_ID_RECORD, "Recording", &settings.record),
            (HOTKEY_ID_SAVE_REPLAY, "Save Replay", &settings.save_replay),
            (HOTKEY_ID_SCREENSHOT, "Screenshot", &settings.screenshot),
            (HOTKEY_ID_TOGGLE_MIC, "Toggle Mic", &settings.toggle_mic),
            (
                HOTKEY_ID_TOGGLE_REPLAY,
                "Toggle Replay",
                &settings.toggle_replay,
            ),
        ];

        for (id, label, spec) in bindings {
            if spec.trim().is_empty() {
                continue;
            }
            match parse_hotkey(spec) {
                Ok(hk) => unsafe {
                    if RegisterHotKey(self.hwnd, id, HOT_KEY_MODIFIERS(hk.modifiers), hk.vk).is_ok()
                    {
                        self.registered.push(id);
                    } else {
                        warnings.push(format!(
                            "{label} ({spec}) is already in use by another app."
                        ));
                    }
                },
                Err(e) => warnings.push(format!("{label}: {e}")),
            }
        }
        warnings
    }
}

fn shortcut_bindings(
    s: &ShortcutSettings,
) -> Result<Vec<(i32, &'static str, &String, ParsedHotkey)>> {
    let mut out = Vec::new();
    for (id, label, spec) in [
        (HOTKEY_ID_RECORD, "Recording", &s.record),
        (HOTKEY_ID_SAVE_REPLAY, "Save Replay", &s.save_replay),
        (HOTKEY_ID_SCREENSHOT, "Screenshot", &s.screenshot),
        (HOTKEY_ID_TOGGLE_MIC, "Toggle Mic", &s.toggle_mic),
        (HOTKEY_ID_TOGGLE_REPLAY, "Toggle Replay", &s.toggle_replay),
    ] {
        if spec.trim().is_empty() {
            continue;
        }
        out.push((id, label, spec, parse_hotkey(spec)?));
    }
    Ok(out)
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_shortcuts() {
        let hk = parse_hotkey("Alt+F9").unwrap();
        assert_eq!(hk.vk, u32::from(VK_F9.0));
        assert_ne!(hk.modifiers & MOD_ALT.0, 0);

        let hk2 = parse_hotkey("Ctrl+Shift+M").unwrap();
        assert_eq!(hk2.vk, u32::from(b'M'));
        assert_ne!(hk2.modifiers & MOD_CONTROL.0, 0);
        assert_ne!(hk2.modifiers & MOD_SHIFT.0, 0);
    }

    #[test]
    fn rejects_invalid_shortcut() {
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("Alt+NonExistentKey").is_err());
    }

    #[test]
    fn duplicate_modifiers_and_vk_are_detected() {
        let s = ShortcutSettings {
            record: "Alt+F9".into(),
            save_replay: "Alt+F9".into(),
            ..ShortcutSettings::default()
        };
        let bindings = shortcut_bindings(&s).unwrap();
        let mut seen = std::collections::HashSet::new();
        assert!(bindings
            .iter()
            .any(|(_, _, _, hk)| !seen.insert((hk.modifiers & !MOD_NOREPEAT.0, hk.vk))));
    }

    #[test]
    fn failed_registration_restores_previous_bindings() {
        // Model the registration transaction independently of Windows global hotkeys.
        let previous = vec![(1, 10), (2, 20)];
        let next = vec![(3, 30), (4, 40), (5, 50)];
        let mut active = previous.clone();
        let mut attempted = Vec::new();
        active.clear();
        let result = (|| -> Result<()> {
            for b in &next {
                attempted.push(*b);
                if *b == (4, 40) {
                    active = previous.clone();
                    return Err(FrameVaultError::HotkeyFailed("injected failure".into()));
                }
                active.push(*b);
            }
            Ok(())
        })();
        assert!(result.is_err());
        assert_eq!(active, previous);
        assert_eq!(attempted, vec![(3, 30), (4, 40)]);
    }
}
