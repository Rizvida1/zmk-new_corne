//! Now-playing info from Windows media sessions (Spotify, browsers, ...).
//!
//! The result goes into `status::State.media`; the status line decides when
//! it is shown. This polls every 500 ms instead of using WinRT events: events
//! did not fire reliably for every app, and handlers piled up each time the
//! session changed.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};

use crate::status;

use super::super::_base::Provider;

/// Clear the line after this long paused.
const PAUSED_CLEAR_AFTER: Duration = Duration::from_secs(10 * 60);
const ARTIST_CHARS: usize = 4;
const TITLE_CHARS: usize = 4;

fn get_manager() -> Option<GlobalSystemMediaTransportControlsSessionManager> {
    GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|op| op.get())
        .map_err(|e| tracing::error!("Media: can not get session manager: {}", e))
        .ok()
}

fn read_session(session: &GlobalSystemMediaTransportControlsSession) -> Option<(Status, String, String)> {
    let playback = session.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).unwrap_or(Status::Closed);
    let props = session.TryGetMediaPropertiesAsync().and_then(|op| op.get()).ok()?;
    let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
    let title = props.Title().map(|s| s.to_string()).unwrap_or_default();
    if artist.is_empty() && title.is_empty() {
        return None;
    }
    Some((playback, artist, title))
}

fn format_media(playing: bool, artist: &str, title: &str) -> (u8, String, String) {
    let artist = status::to_display_ascii(artist);
    let title = status::to_display_ascii(title);
    let top: String = artist.chars().take(ARTIST_CHARS).collect();
    let bottom: String = title.chars().take(TITLE_CHARS).collect();
    let top = if top.is_empty() { "----".to_string() } else { top };
    let lead = if playing { b'>' } else { b'|' };
    let readable = match (artist.is_empty(), title.is_empty()) {
        (false, false) => format!("{} - {}", artist, title),
        (true, _) => title.clone(),
        (_, true) => artist.clone(),
    };
    let readable = format!("{} {}", if playing { "Playing:" } else { "Paused:" }, readable);
    (lead, format!("{:<4}\n{}", top, bottom), readable)
}

pub struct MediaProvider {
    is_started: Arc<AtomicBool>,
}

impl MediaProvider {
    pub fn new(_data_sender: broadcast::Sender<Vec<u8>>) -> Box<dyn Provider> {
        Box::new(MediaProvider {
            is_started: Arc::new(AtomicBool::new(false)),
        })
    }
}

impl Provider for MediaProvider {
    fn start(&self) {
        tracing::info!("Media Provider started");
        self.is_started.store(true, Relaxed);
        let is_started = self.is_started.clone();
        std::thread::spawn(move || {
            let Some(manager) = get_manager() else { return };
            let mut paused_since: Option<Instant> = None;

            while is_started.load(Relaxed) {
                let media = manager.GetCurrentSession().ok().and_then(|s| read_session(&s));
                let next = match media {
                    Some((Status::Playing, artist, title)) => {
                        paused_since = None;
                        Some(format_media(true, &artist, &title))
                    }
                    Some((Status::Paused, artist, title)) => {
                        let since = *paused_since.get_or_insert_with(Instant::now);
                        if since.elapsed() < PAUSED_CLEAR_AFTER {
                            Some(format_media(false, &artist, &title))
                        } else {
                            None
                        }
                    }
                    _ => {
                        paused_since = None;
                        None
                    }
                };
                status::with(|s| s.media = next);
                std::thread::sleep(Duration::from_millis(500));
            }

            status::with(|s| s.media = None);
            tracing::info!("Media Provider stopped");
        });
    }

    fn stop(&self) {
        self.is_started.store(false, Relaxed);
    }
}
