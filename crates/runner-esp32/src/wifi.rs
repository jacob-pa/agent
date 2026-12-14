use anyhow::anyhow;
use embassy_futures::select::{Either4, select4};
use embassy_time::Timer;
use esp_hal::peripherals::WIFI;
use esp_radio::wifi::sta::{DisconnectedInfo, StationConfig};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, ControllerConfig, Interface, Password, Ssid,
    WifiController, WifiError,
};
use runner_embedded::radio::Radio;
use runner_embedded::secrets::WifiCredentials;

const RECONNECT_DELAY_SECONDS: u64 = 5;

pub fn start(
    wifi: WIFI<'static>,
    credentials: &WifiCredentials,
) -> anyhow::Result<(WifiController<'static>, Interface)> {
    let config = ControllerConfig::default().with_initial_config(station_config(credentials)?);
    let controller =
        WifiController::new(wifi, config).map_err(|error| anyhow!("starting Wi-Fi: {error:?}"))?;
    let station = Interface::try_station().ok_or_else(|| anyhow!("the Wi-Fi station is taken"))?;
    Ok((controller, station))
}

fn station_config(credentials: &WifiCredentials) -> anyhow::Result<Config> {
    let ssid = Ssid::try_from(credentials.ssid)
        .map_err(|error| anyhow!("WIFI_SSID is not a valid SSID: {error:?}"))?;
    let password = Password::try_from(credentials.password)
        .map_err(|error| anyhow!("WIFI_PASSWORD is not a valid password: {error:?}"))?;
    Ok(Config::Station(
        StationConfig::default()
            .with_ssid(ssid)
            .with_authentication(AuthenticationMethodConfig::WpaWpa2Personal(password)),
    ))
}

/// The tools' requests to the radio, which only the task owning the controller can answer.
pub static RADIO: Radio = Radio::new();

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
            RADIO.scans.next(),
            RADIO.links.next(),
            RADIO.power_saving.wait(),
        )
        .await;
        match event {
            Either4::First(disconnect) => return report_disconnect(disconnect),
            Either4::Second(()) => RADIO
                .scans
                .answer(crate::platform::scanner::scan(controller).await),
            Either4::Third(()) => RADIO.links.answer(crate::platform::chip::link(controller)),
            Either4::Fourth(saving) => crate::platform::power::apply(controller, saving),
        }
    }
}

fn report_disconnect(disconnect: Result<DisconnectedInfo, WifiError>) {
    if let Err(error) = disconnect {
        log::warn!("watching the Wi-Fi connection failed: {error:?}");
    }
    log::warn!("Wi-Fi disconnected");
}
