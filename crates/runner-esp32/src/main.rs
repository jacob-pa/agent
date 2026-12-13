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

mod link;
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
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};
use esp_hal::system::software_reset;
use esp_hal::time::{Duration, Instant};
use esp_hal::timer::timg::TimerGroup;
use esp_radio::wifi::sniffer::Sniffer as RadioSniffer;
use llm::Transport;
use runner::Hub;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::leak;
use runner::platform::store::MemoryStore;
use runner::platform::wall_clock::WallClock;
use runner::session::Session;
use runner::shutdown::{Ending, Shutdown};
use runner::sites::Sites;
use runner::tools::ask_agent::{agent_tools, peers};
use runner::tools::files::{Access, file_tools, site_tools};
use runner::tools::get_time::GetTimeTool;
use runner::tools::memory::memory_tools;
use runner::tools::shutdown::RestartableShutdownTool;
use runner::tools::wake_after::WakeAfterTool;
use runner::tools::wake_at::WakeAtTool;
use runner::tools::{AnyTool, Toolbox};
use runner_embedded::agents::Requests;
use runner_embedded::config::{Config, TimeSettings, ToolsConfig};
use runner_embedded::memory::FlashMemory;
use runner_embedded::time::SntpClock;
use runner_embedded::tools::discover::DiscoverTool;
use runner_embedded::tools::scan::ScanTool;
use runner_embedded::tools::sniff::SniffTool;
use runner_embedded::tools::status::StatusTool;

use esp_backtrace as _;

use platform::chip::EspChip;
use platform::clock::EmbassyClock;
use platform::credentials::ApiKey;
use platform::flash::{Flash, PartitionFlash};
use platform::http::{EspHttp, TcpState};
use platform::multicast::EspMulticast;
use platform::network::EspNetwork;
use platform::power::WifiPowerSaving;
use platform::scanner::RadioScanner;
use platform::sniffer::EspSniffer;
use platform::time_server::SntpServer;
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
    let clock = start_clock(spawner, stack, &config.tools)?;
    network::announce(stack, config.runner.listen_port).await;
    let devices = Devices {
        stack,
        sniffer,
        sensor: peripherals.TSENS,
        memory,
        files,
        sites,
        clock,
    };
    let mut tools = device_tools(hub, &config.tools, devices)?;
    tools.extend(peer_tools(spawner, hub, stack, &config.tools)?);
    let ending = build_agent(hub, stack, config, &secrets, Toolbox::new(tools))
        .run()
        .await;
    if let Ending::Shutdown(shutdown) = ending {
        shut_down(shutdown, low_power).await;
    }
    Ok(())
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
    clock: Option<&'static SntpClock>,
}

fn device_tools(
    hub: &'static Hub,
    kits: &ToolsConfig,
    devices: Devices,
) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let mut tools = network_tools(kits, devices.stack, devices.sniffer);
    if kits.status.is_some() {
        let chip = EspChip::new(devices.sensor, devices.stack)?;
        tools.push(Box::new(status_tool(chip, devices.clock)));
    }
    tools.push(Box::new(WakeAfterTool::new(hub)));
    if kits.shutdown.is_some() {
        tools.push(Box::new(RestartableShutdownTool::new(hub)));
    }
    if let Some(clock) = devices.clock {
        tools.push(Box::new(WakeAtTool::new(hub, clock)));
        tools.push(Box::new(GetTimeTool::new(clock)));
    }
    if let Some(memory) = devices.memory {
        tools.extend(memory_tools(memory));
    }
    if let Some(files) = devices.files {
        tools.extend(file_tools(files, Access::ReadWrite));
        tools.extend(site_tools(files, devices.sites));
    }
    Ok(tools)
}

fn status_tool(chip: EspChip, clock: Option<&'static SntpClock>) -> StatusTool<EspChip> {
    let tool = StatusTool::new(chip);
    match clock {
        Some(clock) => tool.with_time(clock as &'static dyn WallClock),
        None => tool,
    }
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
    if kits.network.is_some() {
        let network = leak(EspNetwork::new(stack));
        tools.extend(runner::tools::network::network_tools(network));
    }
    tools
}

// Each agent gets a task that talks to it when it is asked.
fn peer_tools(
    spawner: Spawner,
    hub: &'static Hub,
    stack: Stack<'static>,
    kits: &ToolsConfig,
) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let Some(settings) = &kits.agents else {
        return Ok(Vec::new());
    };
    let peers = peers(settings)?;
    let requests = leak(Requests::new(&peers));
    for peer in &peers {
        spawner.spawn(link::serve_peer(hub, stack, requests, leak(peer.clone()))?);
    }
    Ok(agent_tools(hub, peers, Box::new(requests)))
}

fn start_clock(
    spawner: Spawner,
    stack: Stack<'static>,
    kits: &ToolsConfig,
) -> anyhow::Result<Option<&'static SntpClock>> {
    let Some(TimeSettings { server }) = &kits.time else {
        return Ok(None);
    };
    let clock = leak(SntpClock::new(server.clone(), leak(EmbassyClock)));
    let server = leak(SntpServer::new(stack, server.clone()));
    spawner.spawn(keep_time(clock, server)?);
    Ok(Some(clock))
}

#[embassy_executor::task]
async fn keep_time(clock: &'static SntpClock, server: &'static SntpServer) {
    runner_embedded::time::keep_synced(clock, server).await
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
