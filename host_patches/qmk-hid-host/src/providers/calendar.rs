//! Upcoming meetings from classic Outlook, every 5 minutes.
//!
//! Runs a hidden PowerShell that attaches to the Outlook already running
//! (it never starts Outlook) and prints start/end times of the next 14 hours.
//! Only times are read: no subjects, people or bodies. Skips all-day, free,
//! declined and cancelled items.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::providers::weather::CREATE_NO_WINDOW;
use crate::status;

const SCRIPT: &str = r#"
try { $o = [Runtime.InteropServices.Marshal]::GetActiveObject('Outlook.Application') } catch { exit 0 }
$items = $o.Session.GetDefaultFolder(9).Items
$items.IncludeRecurrences = $true
$items.Sort('[Start]')
$now = Get-Date
$f = "[End] >= '" + $now.ToString('g') + "' AND [Start] <= '" + $now.AddHours(14).ToString('g') + "'"
$epoch = [DateTime]'1970-01-01'
foreach ($a in $items.Restrict($f)) {
  if ($a.AllDayEvent -or $a.BusyStatus -eq 0 -or $a.ResponseStatus -eq 4 -or $a.MeetingStatus -eq 5 -or $a.MeetingStatus -eq 7) { continue }
  '{0} {1}' -f [long]($a.StartUTC - $epoch).TotalSeconds, [long]($a.EndUTC - $epoch).TotalSeconds
}
"#;

fn encoded_script() -> String {
    let bytes: Vec<u8> = SCRIPT.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64(&bytes)
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn fetch() -> Option<Vec<(i64, i64)>> {
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded_script()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| tracing::warn!("Outlook: can not start PowerShell: {}", e))
        .ok()?;

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                tracing::warn!("Outlook: query timed out");
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => return None,
        }
    }

    let output = child.wait_with_output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let meetings = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .collect();
    Some(meetings)
}

pub fn spawn() {
    std::thread::spawn(|| {
        let mut last_count = usize::MAX;
        loop {
            if let Some(meetings) = fetch() {
                if meetings.len() != last_count {
                    tracing::info!("Outlook: {} meeting(s) in the next 14 hours", meetings.len());
                    last_count = meetings.len();
                }
                status::with(|s| s.meetings = meetings);
            }
            std::thread::sleep(Duration::from_secs(5 * 60));
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_reference() {
        assert_eq!(super::base64(b"Man"), "TWFu");
        assert_eq!(super::base64(b"Ma"), "TWE=");
        assert_eq!(super::base64(b"M"), "TQ==");
    }
}
