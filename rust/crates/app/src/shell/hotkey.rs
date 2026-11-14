//! Shortcut labels such as `Ctrl + Shift + Space`: parsing, the global summon
//! registration, and the in-window dock keystroke.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub canonical: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// `A`-`Z`, `0`-`9`, `Space` or `F1`-`F11`.
    pub key: String,
}

impl Binding {
    /// Supported modifiers are Ctrl, Alt and Shift; at least one is required so
    /// an unmodified key is never captured. F12 is reserved by Windows.
    pub fn parse(source: &str) -> Result<Self, String> {
        let parts: Vec<&str> = source.split('+').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err("Use modifiers and one key separated by +.".into());
        }
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut key: Option<String> = None;
        for part in parts {
            let flag = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Some((&mut ctrl, "Ctrl")),
                "alt" => Some((&mut alt, "Alt")),
                "shift" => Some((&mut shift, "Shift")),
                _ => None,
            };
            match flag {
                Some((flag, name)) => {
                    if *flag {
                        return Err(format!("{name} is listed more than once."));
                    }
                    *flag = true;
                }
                None => {
                    if key.is_some() {
                        return Err("Choose exactly one shortcut key.".into());
                    }
                    key = Some(canonical_key(part)?);
                }
            }
        }
        if !(ctrl || alt || shift) {
            return Err("A global shortcut must include Ctrl, Alt or Shift.".into());
        }
        let key = key.ok_or("Choose a shortcut key.")?;
        let mut names = Vec::new();
        if ctrl {
            names.push("Ctrl");
        }
        if alt {
            names.push("Alt");
        }
        if shift {
            names.push("Shift");
        }
        names.push(&key);
        Ok(Self {
            canonical: names.join(" + "),
            ctrl,
            alt,
            shift,
            key,
        })
    }

    pub fn global(&self) -> HotKey {
        let mut mods = Modifiers::empty();
        if self.ctrl {
            mods |= Modifiers::CONTROL;
        }
        if self.alt {
            mods |= Modifiers::ALT;
        }
        if self.shift {
            mods |= Modifiers::SHIFT;
        }
        HotKey::new(Some(mods), code_for(&self.key))
    }

    /// GPUI keystroke text, e.g. `ctrl-shift-space`.
    pub fn keystroke(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("ctrl-");
        }
        if self.alt {
            out.push_str("alt-");
        }
        if self.shift {
            out.push_str("shift-");
        }
        out.push_str(&self.key.to_ascii_lowercase());
        out
    }
}

fn canonical_key(source: &str) -> Result<String, String> {
    let value = source.to_ascii_uppercase();
    if value.len() == 1 && value.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(value);
    }
    if value == "SPACE" {
        return Ok("Space".into());
    }
    if value == "F12" {
        return Err("F12 is reserved by Windows for debugging.".into());
    }
    if let Some(n) = value.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        if (1..=11).contains(&n) && !value[1..].starts_with('0') {
            return Ok(format!("F{n}"));
        }
    }
    Err(format!("Unsupported shortcut key \"{source}\"."))
}

fn code_for(key: &str) -> Code {
    use Code::*;
    const LETTERS: [Code; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [Code; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    const FKEYS: [Code; 11] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11];
    if key == "Space" {
        return Space;
    }
    if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<usize>().ok()) {
        return FKEYS[n - 1];
    }
    let c = key.as_bytes()[0];
    if c.is_ascii_digit() {
        DIGITS[(c - b'0') as usize]
    } else {
        LETTERS[(c - b'A') as usize]
    }
}

/// Owns the OS registration of the summon shortcut.
pub struct Summon {
    manager: Option<GlobalHotKeyManager>,
    current: Option<HotKey>,
}

impl Summon {
    pub fn new() -> Self {
        Self {
            manager: GlobalHotKeyManager::new().ok(),
            current: None,
        }
    }

    /// Register `label`, keeping the previous shortcut if it fails.
    pub fn bind(&mut self, label: &str) -> Result<String, String> {
        let binding = Binding::parse(label)?;
        let manager = self
            .manager
            .as_ref()
            .ok_or("Global shortcuts are unavailable on this system.")?;
        let hotkey = binding.global();
        if self.current == Some(hotkey) {
            return Ok(binding.canonical);
        }
        manager
            .register(hotkey)
            .map_err(|e| format!("Could not register {}: {e}", binding.canonical))?;
        if let Some(previous) = self.current.replace(hotkey) {
            let _ = manager.unregister(previous);
        }
        Ok(binding.canonical)
    }

    /// True when the summon shortcut was pressed since the last poll.
    pub fn pressed(&self) -> bool {
        let mut pressed = false;
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if Some(event.id) == self.current.map(|h| h.id()) && event.state == HotKeyState::Pressed
            {
                pressed = true;
            }
        }
        pressed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalizes() {
        let b = Binding::parse("shift + ctrl + space").unwrap();
        assert_eq!(b.canonical, "Ctrl + Shift + Space");
        assert_eq!(b.keystroke(), "ctrl-shift-space");
        assert_eq!(Binding::parse("Alt+f11").unwrap().canonical, "Alt + F11");
        assert_eq!(Binding::parse("Ctrl + d").unwrap().keystroke(), "ctrl-d");
    }

    #[test]
    fn rejects_invalid_shortcuts() {
        assert!(Binding::parse("Space").is_err());
        assert!(Binding::parse("Ctrl + Ctrl + A").is_err());
        assert!(Binding::parse("Ctrl + A + B").is_err());
        assert!(Binding::parse("Ctrl + F12").is_err());
        assert!(Binding::parse("Ctrl + F01").is_err());
        assert!(Binding::parse("Ctrl + ").is_err());
        assert!(Binding::parse("Ctrl + Tab").is_err());
    }
}
