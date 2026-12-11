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
use llm::transport::Transport;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::hub::Hub;
use runner::leak;
use runner::platform::store::MemoryStore;
use runner::session::Session;
use runner::tools::Toolbox;
use runner::tools::wake_after::WakeAfterTool;
use runner_esp32::tools::discover::DiscoverTool;
use runner_esp32::tools::scan::ScanTool;
use runner_esp32::tools::sniff::SniffTool;
use runner_esp32::tools::status::StatusTool;

use esp_backtrace as _;

use config::Config;
use platform::chip::EspChip;
use platform::clock::EmbassyClock;
use platform::credentials::ApiKey;
use platform::http::{EspHttp, TcpState};
use platform::multicast::EspMulticast;
use platform::power::WifiPowerSaving;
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
    spawner.spawn(wifi::stay_connected(controller)?);
    let stack = network::start(spawner, station)?;
    let hub = start_hub().await?;
    let clients = leak(config.clients.clone());
    serve_clients(spawner, stack, hub, clients, config.esp32.listen_port)?;
    network::announce(stack, config.esp32.listen_port).await;
    let chip = EspChip::new(peripherals.TSENS, stack)?;
    let tools = device_tools(hub, stack, sniffer, chip);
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

fn device_tools(
    hub: &'static Hub,
    stack: Stack<'static>,
    sniffer: EspSniffer,
    chip: EspChip,
) -> Toolbox {
    Toolbox::new(vec![
        Box::new(DiscoverTool::new(EspMulticast::new(stack))),
        Box::new(ScanTool::new(RadioScanner)),
        Box::new(SniffTool::new(sniffer)),
        Box::new(StatusTool::new(chip)),
        Box::new(WakeAfterTool::new(hub)),
    ])
}

// A panic has already been printed with its backtrace; restarting gets the device serving again.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    software_reset()
}
