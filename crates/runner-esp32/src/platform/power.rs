use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_radio::wifi::{PowerSaveMode, WifiController};
use runner::platform::power::PowerSaving;

// The Wi-Fi task owns the controller, so it applies the latest choice; one made while it is
// reconnecting waits in the signal until it is connected again.
pub static POWER_SAVING: Signal<CriticalSectionRawMutex, bool> = Signal::new();

pub struct WifiPowerSaving;

impl PowerSaving for WifiPowerSaving {
    fn set_saving(&self, saving: bool) {
        POWER_SAVING.signal(saving);
    }
}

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
