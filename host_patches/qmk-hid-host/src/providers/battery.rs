//! Battery level of both halves, read over Bluetooth every 5 minutes.
//!
//! The left (central) half has the standard Battery service. With
//! CONFIG_ZMK_SPLIT_BLE_CENTRAL_BATTERY_LEVEL_FETCHING + _PROXY it adds a
//! second Battery service for the right half, described as "Peripheral 0".
//! The keyboard's Bluetooth address is taken from its HID device path, so no
//! setting is needed. Works whenever the keyboard is paired and connected
//! over Bluetooth, even while typing goes over USB.

use std::time::Duration;
use hidapi::HidApi;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
use windows::Devices::Bluetooth::GenericAttributeProfile::{GattCharacteristicUuids, GattCommunicationStatus, GattServiceUuids};
use windows::Storage::Streams::DataReader;

use crate::status;

/// Finds the 12 hex digit Bluetooth address in a BLE HID path such as
/// `...{00001812-...}_dev_vid&011d50_pid&615e_rev&0001_daca56d34f8e&col02#...`
fn address_from_path(path: &str) -> Option<u64> {
    let lower = path.to_lowercase();
    if !lower.contains("{00001812-") {
        return None;
    }
    let after_rev = &lower[lower.find("_rev&")? + 5..];
    let after = &after_rev[after_rev.find('_')? + 1..];
    let hex: String = after.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 {
        return None;
    }
    u64::from_str_radix(&hex, 16).ok()
}

fn find_address(product_id: u16) -> Option<u64> {
    let api = HidApi::new().ok()?;
    let found = api
        .device_list()
        .filter(|d| d.product_id() == product_id)
        .find_map(|d| address_from_path(&d.path().to_string_lossy()));
    found
}

/// Returns [left, right].
fn read_levels(address: u64) -> windows::core::Result<[Option<u8>; 2]> {
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)?.get()?;
    let services = device
        .GetGattServicesForUuidWithCacheModeAsync(GattServiceUuids::Battery()?, BluetoothCacheMode::Uncached)?
        .get()?;
    let mut levels = [None, None];
    let mut index = 0;
    if services.Status()? == GattCommunicationStatus::Success {
        for service in services.Services()? {
            let chars = service
                .GetCharacteristicsForUuidWithCacheModeAsync(GattCharacteristicUuids::BatteryLevel()?, BluetoothCacheMode::Uncached)?
                .get()?;
            if chars.Status()? == GattCommunicationStatus::Success {
                for ch in chars.Characteristics()? {
                    let read = ch.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?.get()?;
                    if read.Status()? != GattCommunicationStatus::Success {
                        continue;
                    }
                    let level = DataReader::FromBuffer(&read.Value()?)?.ReadByte()?;
                    let description = ch.UserDescription().map(|d| d.to_string()).unwrap_or_default();
                    let slot = if description.to_lowercase().contains("peripheral") { 1 } else { index.min(1) };
                    levels[slot] = Some(level);
                    index += 1;
                }
            }
            let _ = service.Close();
        }
    }
    let _ = device.Close();
    Ok(levels)
}

pub fn spawn(product_id: u16) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        loop {
            let levels = match find_address(product_id) {
                Some(address) => read_levels(address).unwrap_or_else(|e| {
                    tracing::warn!("Battery: read failed: {}", e);
                    [None, None]
                }),
                None => [None, None],
            };
            status::with(|s| {
                if s.battery != levels {
                    tracing::info!("Battery: left {:?}, right {:?}", levels[0], levels[1]);
                }
                s.battery = levels;
            });
            std::thread::sleep(Duration::from_secs(5 * 60));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::address_from_path;

    #[test]
    fn parses_ble_path() {
        let p = r"\\?\HID#{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&011d50_PID&615e_REV&0001_daca56d34f8e&Col02#9&540cb5&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(address_from_path(p), Some(0xdaca56d34f8e));
        assert_eq!(address_from_path(r"\\?\HID#VID_1D50&PID_615E&MI_03#8&37f3def8&0&0000#{4d1e55b2}"), None);
    }
}
