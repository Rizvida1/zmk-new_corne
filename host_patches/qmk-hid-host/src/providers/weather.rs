use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use tokio::sync::broadcast;

use crate::data_type::DataType;
use crate::status;

use super::_base::Provider;

/// Hides the console window that curl.exe would otherwise flash on screen.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Weather icon codes, as the firmware (rizvi_view) draws them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Condition {
    None = 0,
    Sun = 1,
    Cloud = 2,
    Rain = 3,
    Snow = 4,
}

/// wttr.in's plain-text symbol (`%x`): o sun, m/mm/mmm cloud, = fog,
/// . light showers, x sleet,
/// / // /// rain, ! thunder, * ** snow, */* sleet.
fn condition(symbol: &str) -> Condition {
    let s = symbol.trim();
    if s.contains('*') || s.contains('x') {
        Condition::Snow
    } else if s.contains('/') || s.contains('!') || s.contains('.') {
        Condition::Rain
    } else if s.contains('m') || s.contains('=') {
        Condition::Cloud
    } else if s.contains('o') {
        Condition::Sun
    } else {
        Condition::None
    }
}

/// Parses "+2°C|mm" (temperature, then an optional `%x` symbol).
fn parse(reply: &str) -> Option<(i8, Condition)> {
    let mut parts = reply.trim().splitn(2, '|');
    let temp = parts.next()?.trim().replace(['+', '°', 'C', 'F'], "");
    let temp = temp.trim().parse::<i8>().ok()?;
    Some((temp, parts.next().map(condition).unwrap_or(Condition::None)))
}

/// Older configs ask for the temperature only; add the condition symbol.
fn with_condition(url: &str) -> String {
    if url.contains("format=%t") && !url.contains("%x") {
        url.replacen("format=%t", "format=%t|%x", 1)
    } else {
        url.to_string()
    }
}

fn get_weather(url: &str) -> Option<(i8, Condition)> {
    let output = Command::new("curl")
        .args(["-s", "-f", "--max-time", "15", url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    if let Ok(output) = output {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(weather) = parse(&text) {
                tracing::info!("Weather Provider got {}C, {:?}", weather.0, weather.1);
                return Some(weather);
            }
            tracing::warn!("Weather Provider: unexpected reply {:?}", text);
        }
    }
    tracing::warn!("Weather Provider failed to get weather");
    None
}

fn send_data(value: &(i8, Condition), host_to_device_sender: &broadcast::Sender<Vec<u8>>) {
    let data = vec![DataType::Weather as u8, value.0 as u8, value.1 as u8];
    if let Err(e) = host_to_device_sender.send(data) {
        tracing::error!("Weather Provider failed to send data: {:?}", e);
    }
}

pub struct WeatherProvider {
    host_to_device_sender: broadcast::Sender<Vec<u8>>,
    is_started: Arc<AtomicBool>,
    url: String,
}

impl WeatherProvider {
    pub fn new(host_to_device_sender: broadcast::Sender<Vec<u8>>, url: String) -> Box<dyn Provider> {
        let provider = WeatherProvider {
            host_to_device_sender,
            is_started: Arc::new(AtomicBool::new(false)),
            url: with_condition(&url),
        };
        return Box::new(provider);
    }
}

impl Provider for WeatherProvider {
    fn start(&self) {
        tracing::info!("Weather Provider started");
        self.is_started.store(true, Relaxed);
        let host_to_device_sender = self.host_to_device_sender.clone();
        let is_started = self.is_started.clone();
        let url = self.url.clone();
        std::thread::spawn(move || {
            loop {
                if !is_started.load(Relaxed) {
                    break;
                }

                // Always send after a (re)start: the keyboard forgets it on reconnect.
                let wait_secs = match get_weather(&url) {
                    Some(weather) => {
                        status::with(|s| s.temperature = Some(weather.0));
                        send_data(&weather, &host_to_device_sender);
                        15 * 60
                    }
                    None => 2 * 60,
                };

                // 200 ms steps: a restart waits 700 ms, so the old thread must notice.
                for _ in 0..wait_secs * 5 {
                    if !is_started.load(Relaxed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }

            tracing::info!("Weather Provider stopped");
        });
    }

    fn stop(&self) {
        self.is_started.store(false, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        assert_eq!(parse("+2°C|mm"), Some((2, Condition::Cloud)));
        assert_eq!(parse("-4°C|*"), Some((-4, Condition::Snow)));
        assert_eq!(parse("+5°C|o"), Some((5, Condition::Sun)));
        assert_eq!(parse("+7°C|//"), Some((7, Condition::Rain)));
        assert_eq!(parse("+1°C|."), Some((1, Condition::Rain)));
        assert_eq!(parse("+0°C|x/"), Some((0, Condition::Snow)));
        assert_eq!(parse("+1°C"), Some((1, Condition::None)));
        assert_eq!(parse("Unknown location"), None);
    }

    #[test]
    fn adds_condition_to_old_urls() {
        assert_eq!(with_condition("https://wttr.in/?format=%t&m"), "https://wttr.in/?format=%t|%x&m");
        assert_eq!(with_condition("https://wttr.in/?format=%t|%x&m"), "https://wttr.in/?format=%t|%x&m");
    }
}
