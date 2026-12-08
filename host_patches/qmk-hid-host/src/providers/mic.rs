//! Windows microphone state, checked once a second:
//! - is the default recording device muted in Windows?
//! - is any app recording right now? (same data as the mic icon in the taskbar)

use std::time::Duration;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Media::Audio::{eCapture, eCommunications, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ};

use crate::status;

fn system_mic_muted() -> Option<bool> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications).ok()?;
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        volume.GetMute().ok().map(|b| b.as_bool())
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn open_key(parent: HKEY, sub: &str) -> Option<HKEY> {
    let sub = wide(sub);
    let mut key = HKEY::default();
    if RegOpenKeyExW(parent, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut key) == ERROR_SUCCESS {
        Some(key)
    } else {
        None
    }
}

unsafe fn subkeys(key: HKEY) -> Vec<String> {
    let mut names = Vec::new();
    let mut index = 0;
    loop {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        if RegEnumKeyExW(key, index, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None) != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buf[..len as usize]));
        index += 1;
    }
    names
}

unsafe fn read_u64(key: HKEY, name: PCWSTR) -> Option<u64> {
    let mut value = 0u64;
    let mut size = std::mem::size_of::<u64>() as u32;
    if RegQueryValueExW(key, name, None, None, Some(&mut value as *mut u64 as *mut u8), Some(&mut size)) == ERROR_SUCCESS {
        Some(value)
    } else {
        None
    }
}

/// An app is recording when its entry has a start time and no stop time yet.
unsafe fn any_in_use(key: HKEY) -> bool {
    for name in subkeys(key) {
        let Some(app) = open_key(key, &name) else { continue };
        let in_use = if name == "NonPackaged" {
            any_in_use(app)
        } else {
            let start = read_u64(app, w!("LastUsedTimeStart")).unwrap_or(0);
            let stop = read_u64(app, w!("LastUsedTimeStop")).unwrap_or(1);
            start != 0 && stop == 0
        };
        let _ = RegCloseKey(app);
        if in_use {
            return true;
        }
    }
    false
}

fn mic_in_use() -> bool {
    unsafe {
        let Some(root) = open_key(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone",
        ) else {
            return false;
        };
        let result = any_in_use(root);
        let _ = RegCloseKey(root);
        result
    }
}

pub fn spawn() {
    std::thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        loop {
            let muted = system_mic_muted().unwrap_or(false);
            let in_use = mic_in_use();
            status::with(|s| {
                if s.mic_system_muted != muted || s.mic_in_use != in_use {
                    tracing::info!("Mic: in use {}, muted in Windows {}", in_use, muted);
                }
                s.mic_system_muted = muted;
                s.mic_in_use = in_use;
            });
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}
