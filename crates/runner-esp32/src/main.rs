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
//! Without a CA certificate the device refuses to call the API. The certificate is the DER root
//! of the API host's chain: run `openssl s_client -connect <api host>:443 -showcerts` on a
//! network without a TLS-inspecting proxy and convert the last certificate with
//! `openssl x509 -outform der`. embedded-tls checks the chain and checks the host against the
//! certificate's Common Name only, so Gemini's wildcard `*.googleapis.com` may be rejected. The
//! chip has no clock of its own, so expiry is not checked. TLS 1.3 only. With `[tools.time]` the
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

mod board;
mod network;
mod platform;
mod wifi;

use embassy_executor::Spawner;
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};
use esp_hal::system::software_reset;
use esp_hal::time::{Duration, Instant};
use esp_hal::timer::timg::TimerGroup;
use runner::shutdown::{Ending, Shutdown};
use runner_embedded::agents::PeerLink;
use runner_embedded::config::{MAX_AGENTS, MAX_SITE_PORTS};
use runner_embedded::firmware::{Firmware, TimeKeeper};
use runner_embedded::secrets::Secrets;
use runner_embedded::site::SiteServer;
use runner_embedded::websocket::{ClientServer, SERVER_TASKS};

use esp_backtrace as _;

use board::EspBoard;
use platform::flash::Flash;

esp_bootloader_esp_idf::esp_app_desc!();

mod config {
    include!(concat!(env!("OUT_DIR"), "/config.rs"));
}

const HEAP_BYTES: usize = 160 * 1024;
const RECLAIMED_HEAP_BYTES: usize = 64 * 1024;
const RESTART_DELAY_SECONDS: u64 = 10;
const SHUTDOWN_DELAY_SECONDS: u64 = 1;
// Deep sleep with no wake-up source panics, which resets the chip, so "off" is a sleep that
// outlasts any plausible power supply but still fits the RTC's 48-bit alarm.
const OFF: Duration = Duration::from_hours(10 * 365 * 24);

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

async fn run(spawner: Spawner) -> anyhow::Result<()> {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let low_power = LowPower::new(peripherals.LPWR);
    init_heap();
    esp_rtos::start(
        TimerGroup::new(peripherals.TIMG0).timer0,
        peripherals.FROM_CPU_INTR0,
    );
    let config = config::built_in();
    let secrets = Secrets::check(runner_embedded::built_in_secrets!())?;
    let (controller, station) = wifi::start(peripherals.WIFI, &secrets)?;
    let sniffer = controller.sniffer();
    spawner.spawn(wifi::stay_connected(controller)?);
    let stack = network::start(spawner, station)?;
    let port = config.runner.listen_port;
    let board = EspBoard {
        stack,
        flash: Flash::open(peripherals.FLASH)?,
        sensor: Some(peripherals.TSENS),
        sniffer: Some(sniffer),
    };
    let firmware = runner_embedded::firmware::start(board, config, &secrets).await?;
    let agent = spawn_servers(spawner, firmware)?;
    network::announce(stack, port).await;
    if let Ending::Shutdown(shutdown) = agent.run().await {
        shut_down(shutdown, low_power).await;
    }
    Ok(())
}

fn spawn_servers(spawner: Spawner, firmware: Firmware) -> anyhow::Result<runner::agent::Agent> {
    let clients = runner::leak(firmware.clients);
    for task in 0..SERVER_TASKS {
        spawner.spawn(serve_clients(clients, task)?);
    }
    for site in firmware.sites {
        spawner.spawn(serve_site(site)?);
    }
    for peer in firmware.peers {
        spawner.spawn(serve_peer(peer)?);
    }
    if let Some(time) = firmware.time {
        spawner.spawn(keep_time(time)?);
    }
    Ok(firmware.agent)
}

#[embassy_executor::task(pool_size = SERVER_TASKS)]
async fn serve_clients(server: &'static ClientServer, task: usize) {
    server.serve(task).await
}

#[embassy_executor::task(pool_size = MAX_SITE_PORTS)]
async fn serve_site(server: SiteServer) {
    server.serve().await
}

#[embassy_executor::task(pool_size = MAX_AGENTS)]
async fn serve_peer(link: PeerLink) {
    link.serve().await
}

#[embassy_executor::task]
async fn keep_time(keeper: TimeKeeper) {
    keeper.keep().await
}

// The short wait lets the clients receive the end of the turn before the network goes.
async fn shut_down(shutdown: Shutdown, low_power: LowPower<'static>) -> ! {
    log::info!("the agent asked to shut down: {shutdown}");
    embassy_time::Timer::after_secs(SHUTDOWN_DELAY_SECONDS).await;
    match shutdown {
        Shutdown::Stop => sleep_deep(low_power, OFF),
        Shutdown::Restart { after_seconds: 0 } => software_reset(),
        Shutdown::Restart { after_seconds } => {
            sleep_deep(low_power, Duration::from_secs(after_seconds.into()))
        }
    }
}

fn sleep_deep(mut low_power: LowPower<'static>, duration: Duration) -> ! {
    low_power.set_wakeup_deadline(Instant::now() + duration);
    low_power.sleep_deep(RtcSleepConfig::deep())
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
