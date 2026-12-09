//! Upcoming meetings from classic Outlook, every 5 minutes.
//!
//! Runs a hidden PowerShell that attaches to the Outlook already running
//! (it never starts Outlook) and prints start, end and subject of every
//! meeting from midnight today to 14 hours ahead. Subjects stay in memory
//! and only go to the keyboard display; they are never logged. No people or
//! bodies are read. Skips all-day, free, declined and cancelled items.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::providers::weather::CREATE_NO_WINDOW;
use crate::status::{self, Meeting};

const SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
try { $o = [Runtime.InteropServices.Marshal]::GetActiveObject('Outlook.Application') } catch { exit 0 }
$items = $o.Session.GetDefaultFolder(9).Items
$items.IncludeRecurrences = $true
$items.Sort('[Start]')
$now = Get-Date
$f = "[End] >= '" + $now.Date.ToString('g') + "' AND [Start] <= '" + $now.AddHours(14).ToString('g') + "'"
$epoch = [DateTime]'1970-01-01'
foreach ($a in $items.Restrict($f)) {
  if ($a.AllDayEvent -or $a.BusyStatus -eq 0 -or $a.ResponseStatus -eq 4 -or $a.MeetingStatus -eq 5 -or $a.MeetingStatus -eq 7) { continue }
  "{0}`t{1}`t{2}" -f [long]($a.StartUTC - $epoch).TotalSeconds, [long]($a.EndUTC - $epoch).TotalSeconds, ($a.Subject -replace '\s+', ' ')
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

fn parse_line(line: &str) -> Option<Meeting> {
    let mut parts = line.trim_end_matches('\r').splitn(3, '\t');
    let start = parts.next()?.trim().parse().ok()?;
    let end = parts.next()?.trim().parse().ok()?;
    let subject = status::to_display_ascii(parts.next().unwrap_or(""));
    Some(Meeting { start, end, subject })
}

fn fetch() -> Option<Vec<Meeting>> {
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
    Some(text.lines().filter_map(parse_line).collect())
}

pub fn spawn() {
    std::thread::spawn(|| {
        let mut last_count = usize::MAX;
        loop {
            if let Some(meetings) = fetch() {
                if meetings.len() != last_count {
                    tracing::info!("Outlook: {} meeting(s) today and in the next 14 hours", meetings.len());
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

    #[test]
    fn parses_lines() {
        let m = super::parse_line("100\t200\tWeekly  café sync\r").unwrap();
        assert_eq!((m.start, m.end, m.subject.as_str()), (100, 200, "Weekly cafe sync"));
        let m = super::parse_line("100\t200").unwrap();
        assert_eq!(m.subject, "");
        assert!(super::parse_line("garbage").is_none());
    }
}
