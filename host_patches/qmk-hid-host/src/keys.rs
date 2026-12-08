//! Smart keys: F13..F24 from the keyboard do something different per app.
//!
//! Config:  "keys": { "F13": { "zoom.exe": "alt+a", "*": "win+alt+k" } }
//! Actions: a key combo such as "ctrl+shift+m", or
//!          "focus" (start/stop), "focus:50" (start 50 min),
//!          "teams:<action>" e.g. "teams:toggle-mute" (needs the Teams API).

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::config::get_config;
use crate::providers::teams;
use crate::status;

/// "F13" -> VK_F13 for the keys we listen to.
pub fn hotkey_vk(name: &str) -> Option<u32> {
    let n: u32 = name.strip_prefix(['F', 'f'])?.parse().ok()?;
    if (13..=24).contains(&n) {
        Some(VK_F13.0 as u32 + (n - 13))
    } else {
        None
    }
}

fn foreground_exe() -> String {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().unwrap_or("").to_lowercase()
    }
}

pub fn run_key(key: &str) {
    let Some(map) = get_config().keys.as_ref().and_then(|k| k.get(key)) else { return };
    let exe = foreground_exe();
    let action = map
        .iter()
        .find(|(app, _)| app.to_lowercase() == exe)
        .or_else(|| map.iter().find(|(app, _)| app.as_str() == "*"))
        .map(|(_, action)| action.clone());
    let Some(action) = action else { return };
    tracing::info!("Key {} in {:?}: {}", key, exe, action);
    run_action(&action);
}

pub fn run_action(action: &str) {
    let action = action.trim();
    if action == "focus" {
        status::toggle_focus();
    } else if let Some(minutes) = action.strip_prefix("focus:") {
        match minutes.trim().parse::<u64>() {
            Ok(m) if m > 0 => status::start_focus(m),
            _ => status::stop_focus(),
        }
    } else if let Some(teams_action) = action.strip_prefix("teams:") {
        if !teams::is_connected() || !teams::send_action(teams_action.trim()) {
            tracing::warn!("Teams API not connected; {:?} not sent", teams_action);
        }
    } else {
        send_combo(action);
    }
}

fn vk_for(name: &str) -> Option<(VIRTUAL_KEY, bool)> {
    let n = name.trim().to_lowercase();
    let ext = |vk| Some((vk, true));
    let plain = |vk| Some((vk, false));
    match n.as_str() {
        "ctrl" | "control" => plain(VK_LCONTROL),
        "shift" => plain(VK_LSHIFT),
        "alt" => plain(VK_LMENU),
        "win" | "gui" | "cmd" => ext(VK_LWIN),
        "enter" | "return" => plain(VK_RETURN),
        "tab" => plain(VK_TAB),
        "esc" | "escape" => plain(VK_ESCAPE),
        "space" => plain(VK_SPACE),
        "backspace" | "bspc" => plain(VK_BACK),
        "del" | "delete" => ext(VK_DELETE),
        "ins" | "insert" => ext(VK_INSERT),
        "home" => ext(VK_HOME),
        "end" => ext(VK_END),
        "pgup" | "pageup" => ext(VK_PRIOR),
        "pgdn" | "pagedown" => ext(VK_NEXT),
        "up" => ext(VK_UP),
        "down" => ext(VK_DOWN),
        "left" => ext(VK_LEFT),
        "right" => ext(VK_RIGHT),
        "play" | "playpause" => ext(VK_MEDIA_PLAY_PAUSE),
        "next" => ext(VK_MEDIA_NEXT_TRACK),
        "prev" => ext(VK_MEDIA_PREV_TRACK),
        "mute" => ext(VK_VOLUME_MUTE),
        "volup" => ext(VK_VOLUME_UP),
        "voldown" => ext(VK_VOLUME_DOWN),
        "minus" | "-" => plain(VK_OEM_MINUS),
        "equal" | "=" => plain(VK_OEM_PLUS),
        "comma" | "," => plain(VK_OEM_COMMA),
        "period" | "." => plain(VK_OEM_PERIOD),
        "slash" | "/" => plain(VK_OEM_2),
        "semicolon" | ";" => plain(VK_OEM_1),
        "quote" | "'" => plain(VK_OEM_7),
        "backtick" | "`" => plain(VK_OEM_3),
        "[" => plain(VK_OEM_4),
        "]" => plain(VK_OEM_6),
        "\\" => plain(VK_OEM_5),
        _ => {
            if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
                if (1..=24).contains(&f) {
                    return plain(VIRTUAL_KEY(VK_F1.0 + f - 1));
                }
            }
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => plain(VIRTUAL_KEY(c.to_ascii_uppercase() as u16)),
                _ => None,
            }
        }
    }
}

fn key_input(vk: VIRTUAL_KEY, extended: bool, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Presses a combo like "ctrl+shift+m": all keys down in order, then up in reverse.
pub fn send_combo(combo: &str) {
    let mut keys = Vec::new();
    for part in combo.split('+') {
        match vk_for(part) {
            Some(k) => keys.push(k),
            None => {
                tracing::warn!("Smart key: unknown key {:?} in {:?}", part, combo);
                return;
            }
        }
    }
    let mut inputs: Vec<INPUT> = keys.iter().map(|(vk, ext)| key_input(*vk, *ext, false)).collect();
    inputs.extend(keys.iter().rev().map(|(vk, ext)| key_input(*vk, *ext, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keys() {
        assert_eq!(hotkey_vk("F13"), Some(VK_F13.0 as u32));
        assert_eq!(hotkey_vk("F24"), Some(VK_F24.0 as u32));
        assert_eq!(hotkey_vk("F12"), None);
        assert_eq!(vk_for("ctrl"), Some((VK_LCONTROL, false)));
        assert_eq!(vk_for("M"), Some((VIRTUAL_KEY(b'M' as u16), false)));
        assert_eq!(vk_for("f5"), Some((VK_F5, false)));
        assert_eq!(vk_for("bogus"), None);
    }
}
