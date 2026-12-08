#![cfg_attr(
    all(target_os = "windows", feature = "silent", not(debug_assertions)),
    windows_subsystem = "windows"
)]

//! zmk-hid-host: Windows companion for the Eyelash Corne's nice!view.
//! Patched from zzeneg/qmk-hid-host; Windows only. See host_patches/README.md.

mod config;
mod data_type;
mod keyboard;
mod keys;
mod providers;
mod status;
mod tray;
mod utils;

use std::sync::Mutex;

use clap::Parser;
use config::{app_dir, get_config, load_config};
use keyboard::Keyboard;
use providers::{
    _base::Provider, layout::LayoutProvider, media::MediaProvider, relay::RelayProvider, time::TimeProvider, volume::VolumeProvider,
    weather::WeatherProvider,
};
use status::StatusProvider;
use tokio::sync::{broadcast, mpsc};
use utils::print_hids::print_unique_hid_devices;

#[derive(Parser, Debug)]
struct Args {
    /// Path to the configuration file (default: zmk-hid-host.json next to the exe)
    #[arg(short, long)]
    config: Option<std::path::PathBuf>,
    /// Print all connected HIDs
    #[arg(short, long)]
    print_hids: bool,
    /// Turn "Start with Windows" on and exit
    #[arg(long)]
    install_autostart: bool,
}

pub fn log_path() -> std::path::PathBuf {
    app_dir().join("zmk-hid-host.log")
}

/// Logs to zmk-hid-host.log next to the exe. Keeps one old file at 1 MB.
fn init_logging() {
    let path = log_path();
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    let env_filter = tracing_subscriber::EnvFilter::builder()
        .with_default_directive(tracing::level_filters::LevelFilter::INFO.into())
        .from_env_lossy();
    let builder = tracing_subscriber::fmt().with_env_filter(env_filter).with_ansi(false);
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let _ = match file {
        Ok(file) => tracing::subscriber::set_global_default(builder.with_writer(Mutex::new(file)).finish()),
        Err(_) => tracing::subscriber::set_global_default(builder.finish()),
    };
}

fn main() {
    let args = Args::parse();
    if args.print_hids {
        return print_unique_hid_devices();
    }
    if args.install_autostart {
        tray::set_autostart(true);
        return;
    }

    init_logging();
    if !tray::claim_single_instance() {
        tracing::info!("Already running; this copy exits");
        return;
    }
    tracing::info!("Starting zmk-hid-host from {:?}", app_dir());

    let config = load_config(args.config.unwrap_or_else(|| app_dir().join("zmk-hid-host.json")));

    // 64 slots: with 1 slot, start-up messages (time, volume, weather...) overwrote each other.
    let (is_connected_sender, is_connected_receiver) = mpsc::channel::<bool>(8);
    let (host_to_device_sender, _) = broadcast::channel::<Vec<u8>>(64);
    let (device_to_host_sender, _) = broadcast::channel::<Vec<u8>>(64);

    // Inputs that run all the time, connected or not.
    providers::mic::spawn();
    if config.teams_enabled() {
        providers::teams::spawn();
    }
    if config.outlook_enabled() {
        providers::calendar::spawn();
    }
    if let Some(device) = config.devices.first() {
        providers::battery::spawn(device.product_id);
    }
    tray::spawn();

    let reconnect_delay = config.reconnect_delay.unwrap_or(5000);
    for device in &config.devices {
        let keyboard = Keyboard::new(device, reconnect_delay);
        keyboard.connect(host_to_device_sender.clone(), device_to_host_sender.clone(), is_connected_sender.clone());
    }

    start(host_to_device_sender, device_to_host_sender, is_connected_receiver);
}

fn get_providers(host_to_device_sender: &broadcast::Sender<Vec<u8>>, device_to_host_sender: &broadcast::Sender<Vec<u8>>) -> Vec<Box<dyn Provider>> {
    let mut providers: Vec<Box<dyn Provider>> = vec![
        TimeProvider::new(host_to_device_sender.clone()),
        VolumeProvider::new(host_to_device_sender.clone()),
        LayoutProvider::new(host_to_device_sender.clone()),
        MediaProvider::new(host_to_device_sender.clone()),
        RelayProvider::new(host_to_device_sender.clone(), device_to_host_sender.clone()),
        StatusProvider::new(host_to_device_sender.clone()),
    ];

    if let Some(weather_config) = &get_config().weather {
        providers.push(WeatherProvider::new(host_to_device_sender.clone(), weather_config.url.clone()));
    }

    providers
}

fn start(
    host_to_device_sender: broadcast::Sender<Vec<u8>>,
    device_to_host_sender: broadcast::Sender<Vec<u8>>,
    mut is_connected_receiver: mpsc::Receiver<bool>,
) {
    let providers = get_providers(&host_to_device_sender, &device_to_host_sender);

    let mut connected_count = 0;
    let mut is_started = false;

    loop {
        if let Some(is_connected) = is_connected_receiver.blocking_recv() {
            connected_count += if is_connected { 1 } else { -1 };
            connected_count = connected_count.max(0);
            status::with(|s| s.connected = connected_count);
            tracing::info!("Connected devices: {}", connected_count);

            // if new device is connected - restart providers to send all available data
            if is_started && (connected_count == 0 || is_connected) {
                tracing::info!("Stopping providers");
                is_started = false;
                providers.iter().for_each(|p| p.stop());
                std::thread::sleep(std::time::Duration::from_millis(700));
            }

            if !is_started && connected_count > 0 {
                tracing::info!("Starting providers");
                is_started = true;
                providers.iter().for_each(|p| p.start());
            }
        }
    }
}
