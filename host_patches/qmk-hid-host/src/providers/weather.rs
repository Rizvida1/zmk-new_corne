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

fn get_weather(url: &str) -> Option<i8> {
    let output = Command::new("curl")
        .args(["-s", "-f", "--max-time", "15", url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    if let Ok(output) = output {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let text = text.trim().replace(['+', '°', 'C', 'F'], "");
            if let Ok(temp) = text.trim().parse::<i8>() {
                tracing::info!("Weather Provider got temperature: {}", temp);
                return Some(temp);
            }
            tracing::warn!("Weather Provider: unexpected reply {:?}", text);
        }
    }
    tracing::warn!("Weather Provider failed to get weather");
    None
}

fn send_data(value: &i8, host_to_device_sender: &broadcast::Sender<Vec<u8>>) {
    let data = vec![DataType::Weather as u8, *value as u8];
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
            url,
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
                        status::with(|s| s.temperature = Some(weather));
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
