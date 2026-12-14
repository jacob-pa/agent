//! The executor firmware: the chip only runs tools for a host that runs the agent, so it has no
//! agent, session, provider key or CA certificate.

use embassy_executor::Spawner;
use esp_hal::timer::timg::TimerGroup;
use runner_embedded::executor::{SERVER_TASKS, ToolServer};
use runner_embedded::firmware::ExecutorFirmware;
use runner_embedded::secrets::WifiCredentials;

use crate::board::EspBoard;
use crate::platform::flash::Flash;
use crate::{config, init_heap, keep_time, network, serve_site, wifi};

pub async fn run(spawner: Spawner) -> anyhow::Result<()> {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    init_heap();
    esp_rtos::start(
        TimerGroup::new(peripherals.TIMG0).timer0,
        peripherals.FROM_CPU_INTR0,
    );
    let config = config::built_in();
    let wifi_credentials =
        WifiCredentials::check(option_env!("WIFI_SSID"), option_env!("WIFI_PASSWORD"))?;
    let (controller, station) = wifi::start(peripherals.WIFI, &wifi_credentials)?;
    let sniffer = controller.sniffer();
    spawner.spawn(wifi::stay_connected(controller)?);
    let stack = network::start(spawner, station)?;
    let port = config.executor.listen_port;
    let board = EspBoard {
        stack,
        flash: Flash::open(peripherals.FLASH)?,
        sensor: Some(peripherals.TSENS),
        sniffer: Some(sniffer),
    };
    let firmware = runner_embedded::firmware::start_executor(board, config).await?;
    spawn_servers(spawner, firmware)?;
    network::announce(stack, port, "tools").await;
    core::future::pending().await
}

fn spawn_servers(spawner: Spawner, firmware: ExecutorFirmware) -> anyhow::Result<()> {
    let tools = runner::leak(firmware.tools);
    for task in 0..SERVER_TASKS {
        spawner.spawn(serve_tools(tools, task)?);
    }
    for site in firmware.sites {
        spawner.spawn(serve_site(site)?);
    }
    if let Some(time) = firmware.time {
        spawner.spawn(keep_time(time)?);
    }
    Ok(())
}

#[embassy_executor::task(pool_size = SERVER_TASKS)]
async fn serve_tools(server: &'static ToolServer, task: usize) {
    server.serve(task).await
}
