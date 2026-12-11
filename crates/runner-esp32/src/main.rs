//! The runner as firmware for the ESP32-C3, over Wi-Fi, with HTTPS through reqwless and
//! embedded-tls and the WebSocket served by picoserve. It is kept outside the workspace because it
//! only builds for the chip; its tools, in the library, also build and test on the host.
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
//! chip has no clock, so expiry is not checked. TLS 1.3 only.
//!
//! The agent's memory notes and files live in the `memory` and `files` partitions of
//! `partitions.csv`, which `espflash.toml` makes espflash write, and survive restarts and
//! reflashing; erase them with `espflash erase-parts memory` or `files`. The websites the agent
//! serves from its files, on the ports in `[tools.files].serve_ports`, are served at
//! `http://<address>:<port>/`. The session lives in RAM, so a restart loses it.
//! Running out of heap cannot be returned as an error: the panic handler prints a backtrace and
//! restarts the chip, as does any startup error after a 10 second pause. While idle, Wi-Fi modem
//! power saving lets the radio sleep between DTIM beacons; deep sleep would drop Wi-Fi and the
//! session.

#![no_std]
#![no_main]

extern crate alloc;

mod network;
mod platform;
mod secrets;
mod site;
mod websocket;
mod wifi;

use alloc::boxed::Box;
use alloc::vec::Vec;

use embassy_executor::Spawner;
use embassy_net::Stack;
use esp_hal::peripherals::TSENS;
use esp_hal::system::software_reset;
use esp_hal::timer::timg::TimerGroup;
use esp_radio::wifi::sniffer::Sniffer as RadioSniffer;
use llm::transport::Transport;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::hub::Hub;
use runner::leak;
use runner::platform::store::MemoryStore;
use runner::session::Session;
use runner::sites::Sites;
use runner::tools::files::{Access, file_tools, site_tools};
use runner::tools::memory::memory_tools;
use runner::tools::wake_after::WakeAfterTool;
use runner::tools::{AnyTool, Toolbox};
use runner_esp32::config::{Config, ToolsConfig};
use runner_esp32::memory::FlashMemory;
use runner_esp32::tools::discover::DiscoverTool;
use runner_esp32::tools::scan::ScanTool;
use runner_esp32::tools::sniff::SniffTool;
use runner_esp32::tools::status::StatusTool;

use esp_backtrace as _;

use platform::chip::EspChip;
use platform::clock::EmbassyClock;
use platform::credentials::ApiKey;
use platform::flash::{Flash, PartitionFlash};
use platform::http::{EspHttp, TcpState};
use platform::multicast::EspMulticast;
use platform::power::WifiPowerSaving;
use platform::scanner::RadioScanner;
use platform::sniffer::EspSniffer;
use platform::timer::EmbassyTimer;
use secrets::Secrets;
use site::SiteFiles;

esp_bootloader_esp_idf::esp_app_desc!();

mod config {
    include!(concat!(env!("OUT_DIR"), "/config.rs"));
}

const HEAP_BYTES: usize = 160 * 1024;
const RECLAIMED_HEAP_BYTES: usize = 64 * 1024;
const EVENT_BACKLOG: usize = 256;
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

async fn run(spawner: Spawner) -> anyhow::Result<()> {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    init_heap();
    esp_rtos::start(
        TimerGroup::new(peripherals.TIMG0).timer0,
        peripherals.FROM_CPU_INTR0,
    );
    let config = config::built_in();
    let secrets = secrets::built_in()?;
    let flash = Flash::open(peripherals.FLASH)?;
    let memory = open_memory(&config.tools, &flash).await?;
    let files = open_files(&config.tools, &flash).await?;
    let (controller, station) = wifi::start(peripherals.WIFI, &secrets)?;
    let sniffer = controller.sniffer();
    spawner.spawn(wifi::stay_connected(controller)?);
    let stack = network::start(spawner, station)?;
    let hub = start_hub().await?;
    let clients = leak(config.runner.clients.clone());
    serve_clients(spawner, stack, hub, clients, config.runner.listen_port)?;
    let sites = leak(Sites::new(config.site_ports().to_vec()));
    serve_sites(spawner, stack, sites, files)?;
    network::announce(stack, config.runner.listen_port).await;
    let devices = Devices {
        stack,
        sniffer,
        sensor: peripherals.TSENS,
        memory,
        files,
        sites,
    };
    let tools = device_tools(hub, &config.tools, devices)?;
    build_agent(hub, stack, config, &secrets, tools).run().await;
    Ok(())
}

fn init_heap() {
    esp_alloc::heap_allocator!(size: HEAP_BYTES);
    esp_alloc::heap_allocator!(#[unsafe(link_section = ".dram2_uninit")] size: RECLAIMED_HEAP_BYTES);
}

async fn start_hub() -> anyhow::Result<&'static Hub> {
    let session = Session::load(Box::new(MemoryStore::default())).await?;
    Ok(Hub::start(session, EVENT_BACKLOG))
}

fn serve_clients(
    spawner: Spawner,
    stack: Stack<'static>,
    hub: &'static Hub,
    clients: &'static ClientsConfig,
    port: u16,
) -> anyhow::Result<()> {
    for task in 0..websocket::SERVER_TASKS {
        spawner.spawn(websocket::serve_clients(task, stack, hub, clients, port)?);
    }
    Ok(())
}

fn serve_sites(
    spawner: Spawner,
    stack: Stack<'static>,
    sites: &'static Sites,
    files: Option<&'static SiteFiles>,
) -> anyhow::Result<()> {
    let Some(files) = files else {
        return Ok(());
    };
    for &port in sites.ports() {
        spawner.spawn(site::serve(stack, port, sites, files)?);
    }
    Ok(())
}

fn build_agent(
    hub: &'static Hub,
    stack: Stack<'static>,
    config: Config,
    secrets: &Secrets,
    tools: Toolbox,
) -> Agent {
    let http = EspHttp::new(stack, leak(TcpState::new()), secrets.ca_certificate);
    let transport = Transport::new(
        Box::new(http),
        Box::new(ApiKey(secrets.api_key)),
        Box::new(EmbassyTimer),
    );
    let max_steps = config.agent.max_steps_per_turn;
    Agent::new(
        hub,
        llm::build_model(config.agent.llm, transport),
        tools,
        Box::new(EmbassyClock),
        max_steps,
    )
    .with_power_saving(Box::new(WifiPowerSaving))
}

struct Devices {
    stack: Stack<'static>,
    sniffer: RadioSniffer,
    sensor: TSENS<'static>,
    memory: Option<&'static FlashMemory<PartitionFlash>>,
    files: Option<&'static SiteFiles>,
    sites: &'static Sites,
}

fn device_tools(
    hub: &'static Hub,
    kits: &ToolsConfig,
    devices: Devices,
) -> anyhow::Result<Toolbox> {
    let mut tools = network_tools(kits, devices.stack, devices.sniffer);
    if kits.status.is_some() {
        let chip = EspChip::new(devices.sensor, devices.stack)?;
        tools.push(Box::new(StatusTool::new(chip)));
    }
    tools.push(Box::new(WakeAfterTool::new(hub)));
    if let Some(memory) = devices.memory {
        tools.extend(memory_tools(memory));
    }
    if let Some(files) = devices.files {
        tools.extend(file_tools(files, Access::ReadWrite));
        tools.extend(site_tools(files, devices.sites));
    }
    Ok(Toolbox::new(tools))
}

fn network_tools(
    kits: &ToolsConfig,
    stack: Stack<'static>,
    sniffer: RadioSniffer,
) -> Vec<Box<dyn AnyTool>> {
    let mut tools: Vec<Box<dyn AnyTool>> = Vec::new();
    if kits.discover.is_some() {
        tools.push(Box::new(DiscoverTool::new(EspMulticast::new(stack))));
    }
    if kits.scan.is_some() {
        tools.push(Box::new(ScanTool::new(RadioScanner)));
    }
    if kits.sniff.is_some() {
        tools.push(Box::new(SniffTool::new(EspSniffer::new(sniffer))));
    }
    tools
}

async fn open_memory(
    kits: &ToolsConfig,
    flash: &Flash,
) -> anyhow::Result<Option<&'static FlashMemory<PartitionFlash>>> {
    match kits.memory {
        Some(_) => Ok(Some(flash.memory().await?)),
        None => Ok(None),
    }
}

async fn open_files(
    kits: &ToolsConfig,
    flash: &Flash,
) -> anyhow::Result<Option<&'static SiteFiles>> {
    match kits.files {
        Some(_) => Ok(Some(flash.files().await?)),
        None => Ok(None),
    }
}

// A panic has already been printed with its backtrace; restarting gets the device serving again.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    software_reset()
}
