use std::collections::BTreeMap;
use std::{path::PathBuf, sync::OnceLock};

#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WeatherConfig {
    pub url: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub devices: Vec<Device>,
    pub layouts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconnect_delay: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weather: Option<WeatherConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extended_media: Option<bool>,

    /// Read mute / in-meeting state from the Teams "third-party app API".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teams: Option<bool>,
    /// Read upcoming meetings from classic Outlook (start/end times only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outlook: Option<bool>,
    /// Show the meeting countdown this many minutes before a meeting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meeting_warn_minutes: Option<i64>,
    /// Work day shown by the display's meeting strip, in whole hours (local).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workday_start: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workday_end: Option<u8>,
    /// Default length of a focus session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_minutes: Option<u64>,
    /// Warn (tray + display) at or below this battery percentage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_battery_percent: Option<u8>,
    /// Smart keys: key name (F13..F24) -> { "app.exe" or "*" -> action }.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(serialize_with = "hex_to_string", deserialize_with = "string_to_hex")]
    pub product_id: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_page: Option<u16>,
}

impl Config {
    pub fn teams_enabled(&self) -> bool {
        self.teams.unwrap_or(true)
    }
    pub fn outlook_enabled(&self) -> bool {
        self.outlook.unwrap_or(true)
    }
    pub fn meeting_warn_minutes(&self) -> i64 {
        self.meeting_warn_minutes.unwrap_or(10)
    }
    /// (start, end) hours; falls back to 8-17 if the setting makes no sense.
    pub fn workday(&self) -> (u8, u8) {
        match (self.workday_start.unwrap_or(8), self.workday_end.unwrap_or(17)) {
            (s, e) if s < e && e <= 24 => (s, e),
            _ => (8, 17),
        }
    }
    pub fn focus_minutes(&self) -> u64 {
        self.focus_minutes.unwrap_or(25)
    }
    pub fn low_battery_percent(&self) -> u8 {
        self.low_battery_percent.unwrap_or(15)
    }
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static CONFIG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Folder of the running exe. Config, log and Teams token live here, so the
/// app finds them no matter which folder it was started from.
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    CONFIG_PATH.get().cloned().unwrap_or_else(|| app_dir().join("zmk-hid-host.json"))
}

pub fn get_config() -> &'static Config {
    CONFIG.get().unwrap()
}

pub fn load_config(path: PathBuf) -> &'static Config {
    if let Some(config) = CONFIG.get() {
        return config;
    }
    let _ = CONFIG_PATH.set(path.clone());

    let default_config = Config {
        devices: vec![Device {
            name: None,
            product_id: 0x0844,
            usage: None,
            usage_page: None,
        }],
        layouts: vec!["en".to_string()],
        reconnect_delay: None,
        weather: Some(WeatherConfig {
            // No city: wttr.in picks the location from your IP address.
            url: "https://wttr.in/?format=%t|%x&m".to_string(),
        }),
        extended_media: None,
        teams: None,
        outlook: None,
        meeting_warn_minutes: None,
        workday_start: None,
        workday_end: None,
        focus_minutes: None,
        low_battery_percent: None,
        // No smart keys by default. Example: "keys": { "F14": { "*": "teams:toggle-video" } }
        keys: None,
    };

    if let Ok(file) = std::fs::read_to_string(&path) {
        let config = serde_json::from_str::<Config>(&file)
            .map_err(|e| tracing::error!("Incorrect config file {:?}: {}", path, e))
            .unwrap();
        return CONFIG.get_or_init(|| config);
    }

    let file_content = serde_json::to_string_pretty(&default_config).unwrap();
    std::fs::write(&path, &file_content)
        .map_err(|e| tracing::error!("Error while saving config file to {:?}: {}", path, e))
        .unwrap();
    tracing::info!("New config file created at {:?}", path);

    CONFIG.get_or_init(|| default_config)
}

fn string_to_hex<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: &str = serde::Deserialize::deserialize(deserializer)?;
    let hex = value.trim_start_matches("0x");
    return u16::from_str_radix(hex, 16).map_err(serde::de::Error::custom);
}

fn hex_to_string<S>(value: &u16, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&format!("0x{:04x}", value))
}
