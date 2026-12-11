use anyhow::anyhow;
use embassy_futures::select::{Either4, select4};
use embassy_time::Timer;
use esp_hal::peripherals::WIFI;
use esp_radio::wifi::sta::{DisconnectedInfo, StationConfig};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, ControllerConfig, Interface, Password, Ssid,
    WifiController, WifiError,
};

use crate::platform::chip;
use crate::platform::power::{self, POWER_SAVING};
use crate::platform::requests::{LINKS, SCANS};
use crate::platform::scanner;
use crate::secrets::Secrets;

const RECONNECT_DELAY_SECONDS: u64 = 5;

pub fn start(
    wifi: WIFI<'static>,
    secrets: &Secrets,
) -> anyhow::Result<(WifiController<'static>, Interface)> {
    let config = ControllerConfig::default().with_initial_config(station_config(secrets)?);
    let controller =
        WifiController::new(wifi, config).map_err(|error| anyhow!("starting Wi-Fi: {error:?}"))?;
    let station = Interface::try_station().ok_or_else(|| anyhow!("the Wi-Fi station is taken"))?;
    Ok((controller, station))
}

fn station_config(secrets: &Secrets) -> anyhow::Result<Config> {
    let ssid = Ssid::try_from(secrets.wifi_ssid)
        .map_err(|error| anyhow!("WIFI_SSID is not a valid SSID: {error:?}"))?;
    let password = Password::try_from(secrets.wifi_password)
        .map_err(|error| anyhow!("WIFI_PASSWORD is not a valid password: {error:?}"))?;
    Ok(Config::Station(
        StationConfig::default()
            .with_ssid(ssid)
            .with_authentication(AuthenticationMethodConfig::WpaWpa2Personal(password)),
    ))
}

#[embassy_executor::task]
pub async fn stay_connected(mut controller: WifiController<'static>) {
    loop {
        match controller.connect_async().await {
            Ok(_) => serve_until_disconnected(&mut controller).await,
            Err(error) => log::warn!("Wi-Fi connection failed: {error:?}"),
        }
        Timer::after_secs(RECONNECT_DELAY_SECONDS).await;
    }
}

async fn serve_until_disconnected(controller: &mut WifiController<'static>) {
    log::info!("Wi-Fi connected");
    loop {
        let event = select4(
            controller.wait_for_disconnect_async(),
            SCANS.next(),
            LINKS.next(),
            POWER_SAVING.wait(),
        )
        .await;
        match event {
            Either4::First(disconnect) => return report_disconnect(disconnect),
            Either4::Second(()) => SCANS.answer(scanner::scan(controller).await),
            Either4::Third(()) => LINKS.answer(chip::link(controller)),
            Either4::Fourth(saving) => power::apply(controller, saving),
        }
    }
}

fn report_disconnect(disconnect: Result<DisconnectedInfo, WifiError>) {
    if let Err(error) = disconnect {
        log::warn!("watching the Wi-Fi connection failed: {error:?}");
    }
    log::warn!("Wi-Fi disconnected");
}
