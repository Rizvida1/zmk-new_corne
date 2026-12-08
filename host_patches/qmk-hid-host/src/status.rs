//! Shared state and the "smart status line".
//!
//! The display has one free-text slot: the firmware's media widget (raw HID
//! type 0xAE). It prints `lead + text` (10 bytes max) in a 68 px wide area,
//! so the text is two lines of 4 characters: "AAAA\nTTTT".
//!
//! Every source (media, Teams, Outlook, mic, focus timer, battery) writes
//! into `State`. The `StatusProvider` picks the most important thing and is
//! the only code that sends 0xAE, so sources never overwrite each other.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

use crate::config::get_config;
use crate::data_type::DataType;
use crate::providers::_base::Provider;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TeamsState {
    pub in_meeting: bool,
    pub muted: bool,
}

#[derive(Default)]
pub struct State {
    /// Keyboards currently connected over raw HID.
    pub connected: i32,
    /// "USB" or "Bluetooth" for the last keyboard that connected.
    pub transport: String,
    /// What the media source wants to show: (lead, "AAAA\nTTTT", readable).
    pub media: Option<(u8, String, String)>,
    /// Set while the Teams local API is connected.
    pub teams: Option<TeamsState>,
    pub teams_api: String,
    /// Windows default microphone is muted.
    pub mic_system_muted: bool,
    /// Some app is recording from a microphone right now.
    pub mic_in_use: bool,
    /// Upcoming meetings from Outlook as (start, end) unix seconds.
    pub meetings: Vec<(i64, i64)>,
    pub focus_end: Option<SystemTime>,
    pub focus_done_until: Option<SystemTime>,
    /// Battery % of [left (central), right (peripheral)].
    pub battery: [Option<u8>; 2],
    pub temperature: Option<i8>,
    /// Human-readable copy of what the display currently shows.
    pub line: String,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.get_or_init(|| Mutex::new(State::default())).lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn start_focus(minutes: u64) {
    with(|s| {
        s.focus_end = Some(SystemTime::now() + Duration::from_secs(minutes * 60));
        s.focus_done_until = None;
    });
    tracing::info!("Focus started: {} min", minutes);
}

pub fn stop_focus() {
    with(|s| {
        s.focus_end = None;
        s.focus_done_until = None;
    });
    tracing::info!("Focus stopped");
}

pub fn toggle_focus() {
    if with(|s| s.focus_end.is_some()) {
        stop_focus();
    } else {
        start_focus(get_config().focus_minutes());
    }
}

/// Whole minutes left, rounded up, so "1m" means "less than a minute".
fn minutes_until(secs: i64) -> i64 {
    (secs + 59) / 60
}

/// Picks what the display shows. Returns (lead, text, readable).
pub fn compose(s: &mut State) -> (u8, String, String) {
    let now = unix_now();
    let now_st = SystemTime::now();

    // A finished focus session turns into a 60 s "DONE" message.
    if let Some(end) = s.focus_end {
        if now_st >= end {
            s.focus_end = None;
            s.focus_done_until = Some(now_st + Duration::from_secs(60));
        }
    }
    if let Some(until) = s.focus_done_until {
        if now_st >= until {
            s.focus_done_until = None;
        }
    }

    // 1. Microphone: the costly mistake, so it wins.
    let teams_meeting = s.teams.map(|t| t.in_meeting).unwrap_or(false);
    if let Some(t) = s.teams {
        if t.in_meeting && t.muted {
            return (b'!', "MIC\nOFF".into(), "Mic muted (Teams)".into());
        }
    }
    if s.mic_in_use && s.mic_system_muted {
        return (b'!', "MIC\nOFF".into(), "Mic muted (Windows)".into());
    }

    // 2. Next meeting about to start (not while already in a Teams meeting).
    let warn = get_config().meeting_warn_minutes() * 60;
    if !teams_meeting {
        let next = s.meetings.iter().filter(|(start, end)| *end > now && *start > now - 5 * 60).min_by_key(|(start, _)| *start);
        if let Some((start, _)) = next {
            let until = start - now;
            if until <= 0 {
                return (b'@', "MTG\nNOW".into(), "Meeting started".into());
            }
            if until <= warn {
                let m = minutes_until(until);
                return (b'@', format!("MTG\n{}m", m), format!("Meeting in {} min", m));
            }
        }
    }

    // 3. In a call and live: say so.
    if teams_meeting {
        return (b'*', "MIC\nLIVE".into(), "In a meeting, mic live".into());
    }

    // 4. Focus timer.
    if let Some(end) = s.focus_end {
        let left = end.duration_since(now_st).map(|d| d.as_secs() as i64).unwrap_or(0);
        let m = minutes_until(left);
        return (b'*', format!("FOC\n{}m", m), format!("Focus: {} min left", m));
    }
    if s.focus_done_until.is_some() {
        return (b'*', "FOC\nDONE".into(), "Focus session done".into());
    }

    // 5. Right half battery low (the display only shows the left half).
    let low = get_config().low_battery_percent();
    if let Some(r) = s.battery[1] {
        if r <= low {
            return (b'!', format!("BATR\n{}%", r), format!("Right half battery {}%", r));
        }
    }

    // 6. Media, or nothing.
    if let Some((lead, text, readable)) = &s.media {
        return (*lead, text.clone(), readable.clone());
    }
    (b' ', String::new(), "Idle".into())
}

fn send_line(lead: u8, text: &str, sender: &broadcast::Sender<Vec<u8>>) {
    let mut data = text.as_bytes().to_vec();
    data.truncate(9);
    data.insert(0, lead);
    data.insert(0, DataType::MediaTitle as u8);
    if let Err(e) = sender.send(data) {
        tracing::error!("Status line: can not send: {}", e);
    }
}

pub struct StatusProvider {
    sender: broadcast::Sender<Vec<u8>>,
    is_started: Arc<AtomicBool>,
}

impl StatusProvider {
    pub fn new(sender: broadcast::Sender<Vec<u8>>) -> Box<dyn Provider> {
        Box::new(StatusProvider {
            sender,
            is_started: Arc::new(AtomicBool::new(false)),
        })
    }
}

impl Provider for StatusProvider {
    fn start(&self) {
        tracing::info!("Status Provider started");
        self.is_started.store(true, Relaxed);
        let sender = self.sender.clone();
        let is_started = self.is_started.clone();
        std::thread::spawn(move || {
            let mut last: Option<(u8, String)> = None;
            while is_started.load(Relaxed) {
                let (lead, text, readable) = with(|s| {
                    let out = compose(s);
                    s.line = out.2.clone();
                    out
                });
                if last.as_ref() != Some(&(lead, text.clone())) {
                    tracing::info!("Display: {}", readable);
                    send_line(lead, &text, &sender);
                    last = Some((lead, text));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            tracing::info!("Status Provider stopped");
        });
    }

    fn stop(&self) {
        self.is_started.store(false, Relaxed);
    }
}

/// Replaces accented Latin letters with plain ones and drops anything the
/// display font cannot draw.
pub fn to_display_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let rep: &str = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ą' => "a",
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ą' => "A",
            'ç' | 'ć' | 'č' => "c",
            'Ç' | 'Ć' | 'Č' => "C",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => "e",
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ę' | 'Ě' => "E",
            'ì' | 'í' | 'î' | 'ï' | 'ī' => "i",
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' => "I",
            'ñ' | 'ń' | 'ň' => "n",
            'Ñ' | 'Ń' | 'Ň' => "N",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => "U",
            'ý' | 'ÿ' => "y",
            'Ý' | 'Ÿ' => "Y",
            'ś' | 'š' | 'ș' => "s",
            'Ś' | 'Š' | 'Ș' => "S",
            'ź' | 'ż' | 'ž' => "z",
            'Ź' | 'Ż' | 'Ž' => "Z",
            'ł' => "l",
            'Ł' => "L",
            'ř' => "r",
            'Ř' => "R",
            'ț' | 'ť' => "t",
            'Ț' | 'Ť' => "T",
            'ß' => "ss",
            'æ' => "ae",
            'Æ' => "AE",
            'œ' => "oe",
            'Œ' => "OE",
            '‘' | '’' | '´' | '`' => "'",
            '“' | '”' => "\"",
            '–' | '—' | '‐' => "-",
            '…' => "...",
            '\r' | '\n' | '\t' => " ",
            c if c.is_ascii() && !c.is_ascii_control() => {
                out.push(c);
                continue;
            }
            _ => " ",
        };
        out.push_str(rep);
    }
    // Collapse runs of spaces left by dropped characters.
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_space = false;
    for c in out.trim().chars() {
        if c == ' ' {
            if !prev_space {
                collapsed.push(c);
            }
            prev_space = true;
        } else {
            collapsed.push(c);
            prev_space = false;
        }
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transliterates() {
        assert_eq!(to_display_ascii("Beyoncé – Déjà Vu"), "Beyonce - Deja Vu");
        assert_eq!(to_display_ascii("Sigur Rós 日本"), "Sigur Ros");
    }

    #[test]
    fn minutes_round_up() {
        assert_eq!(minutes_until(1), 1);
        assert_eq!(minutes_until(60), 1);
        assert_eq!(minutes_until(61), 2);
    }
}
