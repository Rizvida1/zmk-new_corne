//! Shared state and the status line.
//!
//! The left display (firmware shield `rizvi_view`) shows three lines of
//! 10 characters in a 1-bit pixel font, sent as one raw HID report:
//! `[0xB0, flags, line1[10], line2[10], line3[10]]`. Flag bit 0 draws
//! line 1 inverted, for alerts such as MIC MUTED; bits 1 and 2 show a play or
//! pause icon.
//!
//! Every source (media, Teams, Outlook, mic, focus timer, battery) writes
//! into `State`. The `StatusProvider` picks the most important thing and is
//! the only code that sends the status report, so sources never overwrite
//! each other.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

use crate::config::get_config;
use crate::data_type::DataType;
use crate::providers::_base::Provider;

/// Characters per display line (6 px per character, 62 px wide).
pub const LINE_CHARS: usize = 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TeamsState {
    pub in_meeting: bool,
    pub muted: bool,
}

/// One Outlook meeting. The subject stays in memory and only goes to the
/// keyboard; it is never logged.
#[derive(Clone, PartialEq, Debug)]
pub struct Meeting {
    pub start: i64,
    pub end: i64,
    pub subject: String,
}

/// What is playing, already transliterated for the display font.
#[derive(Clone, PartialEq, Debug)]
pub struct Media {
    pub playing: bool,
    pub title: String,
    pub artist: String,
}

#[derive(Default)]
pub struct State {
    /// Keyboards currently connected over raw HID.
    pub connected: i32,
    /// "USB" or "Bluetooth" for the last keyboard that connected.
    pub transport: String,
    pub media: Option<Media>,
    /// Set while the Teams local API is connected.
    pub teams: Option<TeamsState>,
    pub teams_api: String,
    /// Windows default microphone is muted.
    pub mic_system_muted: bool,
    /// Some app is recording from a microphone right now.
    pub mic_in_use: bool,
    /// Meetings from Outlook in the next 14 hours.
    pub meetings: Vec<Meeting>,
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

/// Whole minutes left, rounded up, so "1 min" means "less than a minute".
fn minutes_until(secs: i64) -> i64 {
    (secs + 59) / 60
}

/// Word-wraps `text` into at most `max` lines of `LINE_CHARS`. Words longer
/// than a line are split; text that does not fit is dropped.
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while !word.is_empty() {
            let need = if cur.is_empty() { word.len() } else { cur.len() + 1 + word.len() };
            if need <= LINE_CHARS {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(&word);
                break;
            }
            if cur.is_empty() {
                // Longer than a whole line: split it.
                cur = word[..LINE_CHARS].to_string();
                word = word[LINE_CHARS..].to_string();
            }
            lines.push(std::mem::take(&mut cur));
            if lines.len() == max {
                return lines;
            }
        }
    }
    if !cur.is_empty() && lines.len() < max {
        lines.push(cur);
    }
    lines
}

fn cut(text: &str) -> String {
    text.chars().take(LINE_CHARS).collect()
}

/// What the display shows.
#[derive(Clone, PartialEq, Debug)]
pub struct Shown {
    /// Line 1 drawn inverted.
    pub alert: bool,
    /// Something is playing (true) or paused (false): an icon beside the weather.
    pub media: Option<bool>,
    pub lines: [String; 3],
    /// For the tray and the log. Never contains a meeting subject.
    pub readable: String,
}

fn shown(alert: bool, lines: Vec<String>, readable: impl Into<String>) -> Shown {
    let mut out: [String; 3] = Default::default();
    for (slot, line) in out.iter_mut().zip(lines) {
        *slot = cut(&line);
    }
    Shown { alert, media: None, lines: out, readable: readable.into() }
}

fn subject_or(m: Option<&Meeting>, fallback: &str) -> String {
    match m {
        Some(m) if !m.subject.is_empty() => m.subject.clone(),
        _ => fallback.to_string(),
    }
}

/// Picks what the display shows.
pub fn compose(s: &mut State) -> Shown {
    let mut out = compose_lines(s);
    out.media = s.media.as_ref().map(|m| m.playing);
    out
}

fn compose_lines(s: &mut State) -> Shown {
    let now = unix_now();
    let now_st = SystemTime::now();

    // A finished focus session turns into a 60 s "done" message.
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

    let current = s.meetings.iter().filter(|m| m.start <= now && m.end > now).min_by_key(|m| m.start);
    let next = s.meetings.iter().filter(|m| m.start > now).min_by_key(|m| m.start);
    let teams = s.teams.unwrap_or(TeamsState { in_meeting: false, muted: false });
    let in_call = teams.in_meeting || s.mic_in_use;
    let muted = (teams.in_meeting && teams.muted) || (s.mic_in_use && s.mic_system_muted);

    // 1. Microphone: talking while muted is the costly mistake, so it wins.
    if in_call && muted {
        let mut lines = vec!["MIC MUTED".to_string()];
        lines.extend(wrap(&subject_or(current, ""), 2));
        return shown(true, lines, "Mic muted");
    }
    if in_call {
        let mut lines = vec!["MIC LIVE".to_string()];
        lines.extend(wrap(&subject_or(current, ""), 2));
        return shown(true, lines, "In a call, mic live");
    }

    // 2. Meeting about to start, or started in the last 5 minutes.
    let warn = get_config().meeting_warn_minutes() * 60;
    let starting = s.meetings.iter().filter(|m| m.end > now && m.start > now - 5 * 60).min_by_key(|m| m.start);
    if let Some(m) = starting {
        let until = m.start - now;
        let mut lines = wrap(&subject_or(Some(m), "Meeting"), 2);
        if until <= 0 {
            lines.push("now".into());
            return shown(true, lines, "Meeting started");
        }
        if until <= warn {
            let min = minutes_until(until);
            lines.push(format!("in {} min", min));
            return shown(false, lines, format!("Meeting in {} min", min));
        }
    }

    // 3. Focus timer.
    if let Some(end) = s.focus_end {
        let left = end.duration_since(now_st).map(|d| d.as_secs() as i64).unwrap_or(0);
        let min = minutes_until(left);
        return shown(false, vec!["Focus".into(), format!("{} min left", min)], format!("Focus: {} min left", min));
    }
    if s.focus_done_until.is_some() {
        return shown(true, vec!["FOCUS DONE".into()], "Focus session done");
    }

    // 4. Right half battery low.
    let low = get_config().low_battery_percent();
    if let Some(r) = s.battery[1] {
        if r <= low {
            return shown(true, vec!["BATTERY".into(), "Right half".into(), format!("{}%", r)], format!("Right half battery {}%", r));
        }
    }

    // 5. Now playing: title (up to two lines), then artist in what is left.
    // Play/pause is an icon beside the weather (Shown.media), not a line.
    if let Some(media) = &s.media {
        let mut lines = wrap(&media.title, 2);
        let left = 3 - lines.len();
        lines.extend(wrap(&media.artist, left));
        let what = match (media.artist.is_empty(), media.title.is_empty()) {
            (false, false) => format!("{} - {}", media.artist, media.title),
            (true, _) => media.title.clone(),
            (_, true) => media.artist.clone(),
        };
        let readable = format!("{} {}", if media.playing { "Playing:" } else { "Paused:" }, what);
        return shown(false, lines, readable);
    }

    // 6. Otherwise the next meeting today.
    if let Some(m) = next {
        use chrono::TimeZone;
        if let Some(local) = chrono::Local.timestamp_opt(m.start, 0).single() {
            let at = local.format("%H:%M").to_string();
            let mut lines = vec![format!("Next {}", at)];
            lines.extend(wrap(&m.subject, 2));
            return shown(false, lines, format!("Next meeting {}", at));
        }
    }
    shown(false, vec![], "Idle")
}

fn send_status(shown: &Shown, sender: &broadcast::Sender<Vec<u8>>) {
    let flags = shown.alert as u8 | match shown.media {
        Some(true) => 0b010,
        Some(false) => 0b100,
        None => 0,
    };
    let mut data = vec![DataType::Status as u8, flags];
    for line in &shown.lines {
        let mut bytes = line.as_bytes().to_vec();
        bytes.resize(LINE_CHARS, 0);
        data.extend(bytes);
    }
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
            let mut last: Option<Shown> = None;
            // Resent every 30 s as well: the keyboard hides host data after
            // 65 s of silence.
            let mut sent_at = std::time::Instant::now();
            while is_started.load(Relaxed) {
                let next = with(|s| {
                    let out = compose(s);
                    s.line = out.readable.clone();
                    out
                });
                let changed = last.as_ref().map(|l| (l.alert, l.media, &l.lines)) != Some((next.alert, next.media, &next.lines));
                if changed || sent_at.elapsed() >= Duration::from_secs(30) {
                    if changed {
                        tracing::info!("Display: {}", next.readable);
                    }
                    send_status(&next, &sender);
                    sent_at = std::time::Instant::now();
                    last = Some(next);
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

    #[test]
    fn wraps_words() {
        assert_eq!(wrap("Weekly team standup", 2), vec!["Weekly", "team"]);
        assert_eq!(wrap("Weekly team standup", 3), vec!["Weekly", "team", "standup"]);
        assert_eq!(wrap("Lofi beats", 2), vec!["Lofi beats"]);
        assert_eq!(wrap("Supercalifragilistic", 2), vec!["Supercalif", "ragilistic"]);
        assert_eq!(wrap("", 2), Vec::<String>::new());
    }
}
