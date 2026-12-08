//! Tray icon: shows the app is alive, keyboard connection, both batteries and
//! what the display shows. Menu: focus timer, start with Windows, open
//! config/log, restart, exit. Also owns the F13..F24 smart-key hotkeys.

use std::cell::RefCell;
use std::time::{Duration, SystemTime};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, MOD_NOREPEAT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{app_dir, config_path, get_config};
use crate::{keys, status};

const WM_TRAY: u32 = WM_APP + 1;
const ID_FOCUS: usize = 10;
const ID_FOCUS_LONG: usize = 11;
const ID_AUTOSTART: usize = 20;
const ID_CONFIG: usize = 21;
const ID_LOG: usize = 22;
const ID_RESTART: usize = 23;
const ID_EXIT: usize = 24;
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: PCWSTR = w!("zmk-hid-host");

struct Tray {
    hwnd: HWND,
    icon_on: HICON,
    icon_off: HICON,
    shown_connected: Option<bool>,
    taskbar_created: u32,
    hotkeys: Vec<String>,
    battery_warned: [bool; 2],
    focus_done_seen: bool,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = RefCell::new(None);
}

static INSTANCE_MUTEX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill(dst: &mut [u16], s: &str) {
    let src: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..src.len()].copy_from_slice(&src);
    dst[src.len()] = 0;
}

/// Only one copy may run; a second start exits quietly.
pub fn claim_single_instance() -> bool {
    unsafe {
        match windows::Win32::System::Threading::CreateMutexW(None, true, w!("Local\\zmk-hid-host-single-instance")) {
            Ok(handle) => {
                if windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    return false;
                }
                INSTANCE_MUTEX.store(handle.0, std::sync::atomic::Ordering::Relaxed);
                true
            }
            Err(_) => true,
        }
    }
}

// ── Icon: a small keyboard with a status dot, drawn in code ─────────────────

fn make_icon(connected: bool) -> HICON {
    const N: usize = 32;
    let mut px = [0u32; N * N];
    let mut set = |x: usize, y: usize, argb: u32| {
        if x < N && y < N {
            px[y * N + x] = argb;
        }
    };
    let dark = 0xFF20_2020;
    let body = 0xFFF2_F2F2;
    // Body with a 2 px border.
    for y in 6..26 {
        for x in 0..32 {
            let border = y < 8 || y > 23 || x < 2 || x > 29;
            set(x, y, if border { dark } else { body });
        }
    }
    // Two rows of keys and a space bar.
    for row in [10usize, 15] {
        for k in 0..6 {
            let x0 = 4 + k * 4;
            for y in row..row + 3 {
                for x in x0..x0 + 3 {
                    set(x, y, dark);
                }
            }
        }
    }
    for y in 20..22 {
        for x in 8..24 {
            set(x, y, dark);
        }
    }
    // Status dot, bottom right.
    let dot = if connected { 0xFF22_C55E } else { 0xFF9C_A3AF };
    let (cx, cy) = (25i32, 25i32);
    for y in 17..32i32 {
        for x in 17..32i32 {
            let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            if d2 <= 42 {
                set(x as usize, y as usize, if d2 <= 25 { dot } else { dark });
            }
        }
    }
    unsafe {
        let color = CreateBitmap(N as i32, N as i32, 1, 32, Some(px.as_ptr() as *const _));
        let mask_bits = [0u8; N * N / 8];
        let mask = CreateBitmap(N as i32, N as i32, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

// ── Notify icon helpers ──────────────────────────────────────────────────────

fn base_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn add_icon(t: &Tray) {
    let mut data = base_data(t.hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = t.icon_off;
    fill(&mut data.szTip, "ZMK HID host");
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

fn update_icon(t: &mut Tray, tip: &str, connected: bool) {
    let mut data = base_data(t.hwnd);
    data.uFlags = NIF_TIP | NIF_ICON;
    data.hIcon = if connected { t.icon_on } else { t.icon_off };
    fill(&mut data.szTip, tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
    t.shown_connected = Some(connected);
}

fn notify(hwnd: HWND, title: &str, text: &str) {
    let mut data = base_data(hwnd);
    data.uFlags = NIF_INFO;
    fill(&mut data.szInfoTitle, title);
    fill(&mut data.szInfo, text);
    data.dwInfoFlags = NIIF_INFO;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn remove_icon(hwnd: HWND) {
    let data = base_data(hwnd);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

// ── Status text ──────────────────────────────────────────────────────────────

fn battery_text(b: [Option<u8>; 2]) -> String {
    match b {
        [None, None] => "Battery: n/a (needs Bluetooth)".into(),
        [l, r] => {
            let f = |v: Option<u8>| v.map(|p| format!("{}%", p)).unwrap_or_else(|| "?".into());
            format!("Battery: left {} · right {}", f(l), f(r))
        }
    }
}

fn next_meeting_text(meetings: &[(i64, i64)]) -> Option<String> {
    let now = status::unix_now();
    let (start, _) = meetings.iter().filter(|(s, _)| *s > now).min_by_key(|(s, _)| *s)?;
    use chrono::TimeZone;
    let local = chrono::Local.timestamp_opt(*start, 0).single()?;
    Some(format!("Next meeting: {}", local.format("%H:%M")))
}

struct Snapshot {
    connected: bool,
    transport: String,
    battery: [Option<u8>; 2],
    line: String,
    meeting: Option<String>,
    focus_running: bool,
    focus_done: bool,
    teams_api: String,
}

fn snapshot() -> Snapshot {
    status::with(|s| {
        let (_, _, line) = status::compose(s);
        Snapshot {
            connected: s.connected > 0,
            transport: s.transport.clone(),
            battery: s.battery,
            line,
            meeting: next_meeting_text(&s.meetings),
            focus_running: s.focus_end.is_some(),
            focus_done: s.focus_done_until.is_some(),
            teams_api: s.teams_api.clone(),
        }
    })
}

fn focus_left_minutes() -> Option<u64> {
    status::with(|s| s.focus_end).and_then(|end| end.duration_since(SystemTime::now()).ok()).map(|d| (d.as_secs() + 59) / 60)
}

// ── Autostart (HKCU Run) ────────────────────────────────────────────────────

fn autostart_command() -> String {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    format!("\"{}\"", exe)
}

fn autostart_enabled() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_QUERY_VALUE, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let found = RegQueryValueExW(key, RUN_VALUE, None, None, None, None) == ERROR_SUCCESS;
        let _ = RegCloseKey(key);
        found
    }
}

pub fn set_autostart(enable: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_SET_VALUE, &mut key) != ERROR_SUCCESS {
            return;
        }
        if enable {
            let value = wide(&autostart_command());
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            let _ = RegSetValueExW(key, RUN_VALUE, 0, REG_SZ, Some(bytes));
        } else {
            let _ = RegDeleteValueW(key, RUN_VALUE);
        }
        let _ = RegCloseKey(key);
    }
    tracing::info!("Start with Windows: {}", enable);
}

// ── Menu ─────────────────────────────────────────────────────────────────────

fn open_in_notepad(path: &std::path::Path) {
    let file = wide(&format!("\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(None, w!("open"), w!("notepad.exe"), PCWSTR(file.as_ptr()), None, SW_SHOWNORMAL);
    }
}

fn add_item(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr()));
    }
}

fn show_menu(hwnd: HWND) {
    let snap = snapshot();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let conn = if snap.connected { format!("Keyboard: connected ({})", snap.transport) } else { "Keyboard: not connected".into() };
        add_item(menu, MF_STRING | MF_GRAYED, 1, &conn);
        add_item(menu, MF_STRING | MF_GRAYED, 2, &battery_text(snap.battery));
        add_item(menu, MF_STRING | MF_GRAYED, 3, &format!("Display: {}", snap.line));
        if let Some(m) = &snap.meeting {
            add_item(menu, MF_STRING | MF_GRAYED, 4, m);
        }
        if get_config().teams_enabled() {
            add_item(menu, MF_STRING | MF_GRAYED, 5, &format!("Teams: {}", snap.teams_api));
        }
        add_item(menu, MF_SEPARATOR, 0, "");
        if snap.focus_running {
            let left = focus_left_minutes().unwrap_or(0);
            add_item(menu, MF_STRING, ID_FOCUS, &format!("Stop focus ({} min left)", left));
        } else {
            let m = get_config().focus_minutes();
            add_item(menu, MF_STRING, ID_FOCUS, &format!("Start focus ({} min)", m));
            add_item(menu, MF_STRING, ID_FOCUS_LONG, &format!("Start focus ({} min)", m * 2));
        }
        add_item(menu, MF_SEPARATOR, 0, "");
        let check = if autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED };
        add_item(menu, MF_STRING | check, ID_AUTOSTART, "Start with Windows");
        add_item(menu, MF_STRING, ID_CONFIG, "Open settings file");
        add_item(menu, MF_STRING, ID_LOG, "Open log");
        add_item(menu, MF_STRING, ID_RESTART, "Restart");
        add_item(menu, MF_STRING, ID_EXIT, "Exit");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, None);
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        run_command(hwnd, cmd.0 as usize, snap.focus_running);
    }
}

fn run_command(hwnd: HWND, id: usize, focus_running: bool) {
    match id {
        ID_FOCUS if focus_running => status::stop_focus(),
        ID_FOCUS => status::start_focus(get_config().focus_minutes()),
        ID_FOCUS_LONG => status::start_focus(get_config().focus_minutes() * 2),
        ID_AUTOSTART => set_autostart(!autostart_enabled()),
        ID_CONFIG => open_in_notepad(&config_path()),
        ID_LOG => open_in_notepad(&crate::log_path()),
        ID_RESTART => {
            remove_icon(hwnd);
            let handle = HANDLE(INSTANCE_MUTEX.swap(0, std::sync::atomic::Ordering::Relaxed));
            if !handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).args(std::env::args().skip(1)).current_dir(app_dir()).spawn();
            }
            std::process::exit(0);
        }
        ID_EXIT => {
            tracing::info!("Exit from tray menu");
            remove_icon(hwnd);
            std::process::exit(0);
        }
        _ => {}
    }
}

// ── Periodic refresh ─────────────────────────────────────────────────────────

fn tick(t: &mut Tray) {
    let snap = snapshot();
    let mut tip = if snap.connected { format!("Corne: {}", snap.transport) } else { "Corne: not connected".into() };
    if snap.battery.iter().any(|b| b.is_some()) {
        let f = |v: Option<u8>| v.map(|p| format!("{}%", p)).unwrap_or_else(|| "?".into());
        tip.push_str(&format!("\nBattery L {} · R {}", f(snap.battery[0]), f(snap.battery[1])));
    }
    tip.push_str(&format!("\n{}", snap.line));
    update_icon(t, &tip, snap.connected);

    let low = get_config().low_battery_percent();
    for (i, half) in ["Left", "Right"].iter().enumerate() {
        match snap.battery[i] {
            Some(p) if p <= low && !t.battery_warned[i] => {
                t.battery_warned[i] = true;
                notify(t.hwnd, "Keyboard battery low", &format!("{} half: {}%", half, p));
            }
            Some(p) if p > low + 5 => t.battery_warned[i] = false,
            _ => {}
        }
    }

    if snap.focus_done && !t.focus_done_seen {
        notify(t.hwnd, "Focus session done", "Time for a break.");
    }
    t.focus_done_seen = snap.focus_done;
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Returns (handled, hotkey to run). The key runs after the borrow ends.
    let (handled, hotkey) = TRAY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(t) = guard.as_mut() else { return (false, None) };
        match msg {
            WM_TIMER => {
                tick(t);
                (true, None)
            }
            WM_HOTKEY => (true, t.hotkeys.get(wparam.0).cloned()),
            m if m == t.taskbar_created => {
                // Explorer restarted: the icon is gone, add it again.
                add_icon(t);
                t.shown_connected = None;
                (true, None)
            }
            _ => (false, None),
        }
    });
    if let Some(name) = hotkey {
        keys::run_key(&name);
    }
    if handled {
        return LRESULT(0);
    }
    if msg == WM_TRAY {
        let event = (lparam.0 & 0xFFFF) as u32;
        if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
            show_menu(hwnd);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn spawn() {
    std::thread::spawn(|| unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("zmk-hid-host-tray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("ZMK HID host"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, instance, None);

        // Smart keys from the config.
        let mut hotkeys = Vec::new();
        if let Some(map) = &get_config().keys {
            for name in map.keys() {
                match keys::hotkey_vk(name) {
                    Some(vk) => match RegisterHotKey(hwnd, hotkeys.len() as i32, MOD_NOREPEAT, vk) {
                        Ok(()) => hotkeys.push(name.clone()),
                        Err(e) => tracing::warn!("Smart key {}: can not register ({}); another app may own it", name, e),
                    },
                    None => tracing::warn!("Smart key {:?}: only F13..F24 are supported", name),
                }
            }
        }
        tracing::info!("Smart keys: {:?}", hotkeys);

        let tray = Tray {
            hwnd,
            icon_on: make_icon(true),
            icon_off: make_icon(false),
            shown_connected: None,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            hotkeys,
            battery_warned: [false, false],
            focus_done_seen: false,
        };
        add_icon(&tray);
        TRAY.with(|cell| *cell.borrow_mut() = Some(tray));
        SetTimer(hwnd, 1, 1000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    std::thread::sleep(Duration::from_millis(50));
}
