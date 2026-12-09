#[cfg(not(target_os = "macos"))]
#[allow(dead_code)] // MediaArtist and MediaTitle: the status line replaced them
pub enum DataType {
    Time = 0xAA, // random value that does not conflict with VIA/VIAL, must match firmware
    Volume,
    Layout,
    MediaArtist,
    MediaTitle,
    Weather = 0xAF,
    /// Three-line status text for the rizvi_view screen: [B0, flags, 3 x 10 chars].
    Status = 0xB0,
    /// Work-day meeting strip: [B1, now column, busy bits[8]].
    DayStrip = 0xB1,

    RelayFromDevice = 0xCC,
    RelayToDevice,
}

#[cfg(target_os = "macos")]
pub enum DataType {
    Time = 0xAA, // random value that does not conflict with VIA/VIAL, must match firmware
    Volume,
    Layout,
    Spotify = 0xAE,
    Weather = 0xAF,
    /// Three-line status text for the rizvi_view screen: [B0, flags, 3 x 10 chars].
    Status = 0xB0,
    /// Work-day meeting strip: [B1, now column, busy bits[8]].
    DayStrip = 0xB1,

    RelayFromDevice = 0xCC,
    RelayToDevice,
}
