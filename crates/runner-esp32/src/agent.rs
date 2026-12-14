//! The autonomous firmware: the agent runs on the chip and calls the provider itself.

use embassy_executor::Spawner;
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};
use esp_hal::system::software_reset;
use esp_hal::time::{Duration, Instant};
use esp_hal::timer::timg::TimerGroup;
use runner::shutdown::{Ending, Shutdown};
use runner_embedded::agents::PeerLink;
use runner_embedded::config::MAX_AGENTS;
use runner_embedded::firmware::Firmware;
use runner_embedded::secrets::Secrets;
use runner_embedded::websocket::{ClientServer, SERVER_TASKS};

use crate::board::EspBoard;
use crate::platform::flash::Flash;
use crate::{config, init_heap, keep_time, network, serve_site, wifi};

const SHUTDOWN_DELAY_SECONDS: u64 = 1;
// Deep sleep with no wake-up source panics, which resets the chip, so "off" is a sleep that
// outlasts any plausible power supply but still fits the RTC's 48-bit alarm.
const OFF: Duration = Duration::from_hours(10 * 365 * 24);

pub async fn run(spawner: Spawner) -> anyhow::Result<()> {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let low_power = LowPower::new(peripherals.LPWR);
    init_heap();
    esp_rtos::start(
        TimerGroup::new(peripherals.TIMG0).timer0,
        peripherals.FROM_CPU_INTR0,
    );
    let config = config::built_in();
    let secrets = Secrets::check(runner_embedded::built_in_secrets!())?;
    let (controller, station) = wifi::start(peripherals.WIFI, &secrets.wifi())?;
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
    network::announce(stack, port, "ws").await;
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

#[embassy_executor::task(pool_size = MAX_AGENTS)]
async fn serve_peer(link: PeerLink) {
    link.serve().await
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
