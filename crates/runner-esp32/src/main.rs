#![no_std]
#![no_main]

extern crate alloc;

mod config;
mod network;
mod platform;
mod secrets;
mod websocket;
mod wifi;

use alloc::boxed::Box;
use alloc::vec;

use embassy_executor::Spawner;
use embassy_net::Stack;
use esp_hal::system::software_reset;
use esp_hal::timer::timg::TimerGroup;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::hub::{Events, Hub};
use runner::platform::store::MemoryStore;
use runner::session::Session;
use runner::tools::Toolbox;
use runner::transport::Transport;
use runner_esp32::tools::discover::DiscoverTool;
use runner_esp32::tools::scan::ScanTool;
use runner_esp32::tools::sniff::SniffTool;
use runner_esp32::tools::status::StatusTool;

use esp_backtrace as _;

use config::Config;
use platform::chip::EspChip;
use platform::credentials::ApiKey;
use platform::http::{EspHttp, TcpState};
use platform::multicast::EspMulticast;
use platform::requests::RadioRequests;
use platform::scanner::RadioScanner;
use platform::sniffer::EspSniffer;
use platform::timer::EmbassyTimer;
use secrets::Secrets;

esp_bootloader_esp_idf::esp_app_desc!();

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
    let config = config::built_in()?;
    let secrets = secrets::built_in()?;
    let (controller, station) = wifi::start(peripherals.WIFI, &secrets)?;
    let sniffer = EspSniffer::new(controller.sniffer());
    let radio = leak(RadioRequests::new());
    spawner.spawn(wifi::stay_connected(controller, radio)?);
    let stack = network::start(spawner, station)?;
    let hub = start_hub().await?;
    let clients = leak(config.clients.clone());
    serve_clients(spawner, stack, hub, clients, config.esp32.listen_port)?;
    network::announce(stack, config.esp32.listen_port).await;
    let chip = EspChip::new(peripherals.TSENS, stack, &radio.links)?;
    let tools = device_tools(stack, radio, sniffer, chip);
    build_agent(hub, stack, config, &secrets, tools).run().await;
    Ok(())
}

fn init_heap() {
    esp_alloc::heap_allocator!(size: HEAP_BYTES);
    esp_alloc::heap_allocator!(#[unsafe(link_section = ".dram2_uninit")] size: RECLAIMED_HEAP_BYTES);
}

async fn start_hub() -> anyhow::Result<&'static Hub> {
    let session = Session::load(Box::new(MemoryStore::default())).await?;
    let events = leak(Events::new(EVENT_BACKLOG));
    Ok(leak(Hub::new(session, events)))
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

fn build_agent(
    hub: &'static Hub,
    stack: Stack<'static>,
    config: Config,
    secrets: &Secrets,
    tools: Toolbox,
) -> Agent {
    let http = EspHttp::new(stack, leak(TcpState::new()), secrets.ca_certificate);
    let max_steps = config.agent.max_steps_per_turn;
    let transport = Transport::new(
        Box::new(http),
        Box::new(ApiKey(secrets.api_key)),
        Box::new(EmbassyTimer),
    );
    let model = runner::providers::build_model(config.agent, transport);
    Agent::new(hub, model, tools, max_steps)
}

fn device_tools(
    stack: Stack<'static>,
    radio: &'static RadioRequests,
    sniffer: EspSniffer,
    chip: EspChip,
) -> Toolbox {
    Toolbox::new(vec![
        Box::new(DiscoverTool::new(Box::new(EspMulticast::new(stack)))),
        Box::new(ScanTool::new(Box::new(RadioScanner::new(&radio.scans)))),
        Box::new(SniffTool::new(Box::new(sniffer))),
        Box::new(StatusTool::new(Box::new(chip))),
    ])
}

// Everything the firmware builds lives until the chip resets, so it is never freed.
fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

// A panic has already been printed with its backtrace; restarting gets the device serving again.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    software_reset()
}
