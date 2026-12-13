use esp_radio::wifi::{PowerSaveMode, WifiController};

// Minimum still wakes for every DTIM beacon, so a client's message is delayed by at most one
// beacon interval rather than the several that Maximum may sleep through.
pub fn apply(controller: &mut WifiController<'static>, saving: bool) {
    let mode = if saving {
        PowerSaveMode::Minimum
    } else {
        PowerSaveMode::None
    };
    match controller.set_power_saving(mode) {
        Ok(()) => log::info!("Wi-Fi power saving: {mode:?}"),
        Err(error) => log::warn!("setting Wi-Fi power saving failed: {error:?}"),
    }
}
