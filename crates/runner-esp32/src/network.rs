use alloc::boxed::Box;

use embassy_executor::Spawner;
use embassy_net::{Runner, Stack, StackResources};
use esp_hal::rng::Rng;
use esp_radio::wifi::Interface;

use runner_esp32::config::MAX_SITE_PORTS;

use crate::websocket::SERVER_TASKS;

// One socket per client server task and per website port, one for API calls, one for DNS and one
// for device discovery.
const SOCKETS: usize = SERVER_TASKS + MAX_SITE_PORTS + 3;

pub fn start(spawner: Spawner, station: Interface) -> anyhow::Result<Stack<'static>> {
    let resources = Box::leak(Box::new(StackResources::<SOCKETS>::new()));
    let config = embassy_net::Config::dhcpv4(Default::default());
    let (stack, runner) = embassy_net::new(station, config, resources, random_u64());
    spawner.spawn(run(runner)?);
    Ok(stack)
}

pub fn random_u64() -> u64 {
    let rng = Rng::new();
    (u64::from(rng.random()) << 32) | u64::from(rng.random())
}

pub async fn announce(stack: Stack<'static>, port: u16) {
    stack.wait_config_up().await;
    if let Some(config) = stack.config_v4() {
        log::info!(
            "runner listening on ws://{}:{port}/ws",
            config.address.address()
        );
    }
}

#[embassy_executor::task]
async fn run(mut runner: Runner<'static, Interface>) {
    runner.run().await
}
