//! The runner as firmware for the ESP32-C3, over Wi-Fi. The agent, its tools and its servers are
//! `runner-embedded`'s, which builds and tests on the host; this crate opens the chip's parts as a
//! [`board::EspBoard`] and gives each server a task. It is kept outside the workspace because it
//! only builds for the chip.
//!
//! ```sh
//! export WIFI_SSID=... WIFI_PASSWORD=... ANTHROPIC_API_KEY=...
//! export ANTHROPIC_CA_CERT=/path/to/root-ca.der
//! cargo run --release   # flashes with espflash and opens the serial monitor
//! ```
//!
//! Secrets and config are read at build time and end up in the image: the settings in
//! `package/esp32.toml`, whose comments explain each one, and the key and CA certificate of its
//! provider (`<PROVIDER>_API_KEY` and `<PROVIDER>_CA_CERT`). Only Anthropic has been tried on the
//! chip. The serial log prints the device's address once DHCP is done; point a client at
//! `ws://<address>:<listen_port>/ws`, with the port from `[runner]`.
//!
//! Without a CA certificate the device refuses to call the API; `script/deploy-esp32.sh` fetches
//! it. embedded-tls checks that it signed the last certificate the API host sends, which is often
//! cross-signed by an older root, so it is that certificate's issuer, in DER. It checks the host
//! against the server certificate's Common Name only, and Gemini's names another host
//! (`upload.video.google.com`), so Gemini is rejected. The chip has no clock of its own, so expiry is not checked. TLS 1.3 only. With `[tools.time]` the
//! firmware asks an SNTP server for the time in the background, every few hours.
//!
//! The agent's memory notes and files live in the `memory` and `files` partitions of
//! `partitions.csv`, which `espflash.toml` makes espflash write, and survive restarts and
//! reflashing; erase them with `espflash erase-parts memory` or `files`. The websites the agent
//! serves from its files, on the ports in `[tools.files].serve_ports`, are served at
//! `http://<address>:<port>/`. The session lives in RAM, so a restart loses it.
//! Running out of heap cannot be returned as an error: the panic handler prints a backtrace and
//! restarts the chip, as does any startup error after a 10 second pause. While idle, Wi-Fi modem
//! power saving lets the radio sleep between DTIM beacons; deep sleep would drop Wi-Fi and the
//! session, so the chip deep sleeps only when the agent shuts it down with `[tools.shutdown]`.

#![no_std]
#![no_main]

extern crate alloc;

#[cfg(not(feature = "executor"))]
mod agent;
mod board;
#[cfg(feature = "executor")]
mod executor;
mod network;
mod platform;
mod wifi;

use embassy_executor::Spawner;
use esp_hal::system::software_reset;
use runner_embedded::config::MAX_SITE_PORTS;
use runner_embedded::firmware::TimeKeeper;
use runner_embedded::site::SiteServer;

use esp_backtrace as _;

#[cfg(not(feature = "executor"))]
use agent::run;
#[cfg(feature = "executor")]
use executor::run;

esp_bootloader_esp_idf::esp_app_desc!();

mod config {
    include!(concat!(env!("OUT_DIR"), "/config.rs"));
}

const HEAP_BYTES: usize = 160 * 1024;
const RECLAIMED_HEAP_BYTES: usize = 64 * 1024;
const RESTART_DELAY_SECONDS: u64 = 10;

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    esp_println::logger::init_logger_from_env();
    match run(spawner).await {
        Ok(()) => log::info!("the client detached and the agent is done"),
        Err(error) => log::error!("the runner stopped: {error:#}"),
    }
    log::info!("restarting in {RESTART_DELAY_SECONDS} seconds");
    embassy_time::Timer::after_secs(RESTART_DELAY_SECONDS).await;
    software_reset()
}

#[embassy_executor::task(pool_size = MAX_SITE_PORTS)]
async fn serve_site(server: SiteServer) {
    server.serve().await
}

#[embassy_executor::task]
async fn keep_time(keeper: TimeKeeper) {
    keeper.keep().await
}

fn init_heap() {
    esp_alloc::heap_allocator!(size: HEAP_BYTES);
    esp_alloc::heap_allocator!(#[unsafe(link_section = ".dram2_uninit")] size: RECLAIMED_HEAP_BYTES);
}

// A panic has already been printed with its backtrace; restarting gets the device serving again.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    software_reset()
}
