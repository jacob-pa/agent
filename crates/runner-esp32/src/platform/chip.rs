use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use embassy_net::Stack;
use embassy_time::{Duration, Instant, with_timeout};
use esp_hal::efuse::InterfaceMacAddress;
use esp_hal::peripherals::TSENS;
use esp_hal::tsens::TemperatureSensor;
use esp_radio::wifi::WifiController;
use runner_esp32::tools::mac::Mac;
use runner_esp32::tools::status::{Chip, ChipStatus, HeapUse, WifiLink};

use crate::platform::requests::Requests;

// The Wi-Fi task answers only while connected; between attempts nobody is listening.
const LINK_TIMEOUT: Duration = Duration::from_millis(500);

pub type LinkAnswer = Result<WifiLink, String>;

pub struct EspChip {
    temperature: TemperatureSensor<'static>,
    stack: Stack<'static>,
    links: &'static Requests<LinkAnswer>,
}

#[async_trait::async_trait(?Send)]
impl Chip for EspChip {
    async fn status(&self) -> ChipStatus {
        let revision = esp_hal::efuse::chip_revision();
        ChipStatus {
            revision: (revision.major, revision.minor),
            cpu_mhz: esp_hal::clock::cpu_clock().as_mhz(),
            mac: station_mac(),
            temperature_celsius: self.temperature.get_temperature().to_celsius(),
            uptime_seconds: Instant::now().as_secs(),
            reset_code: esp_hal::system::reset_reason().map(|reason| reason as u8),
            heap: heap_use(),
            wifi: self.link().await,
            ip_address: self
                .stack
                .config_v4()
                .map(|config| config.address.address()),
        }
    }
}

impl EspChip {
    pub fn new(
        sensor: TSENS<'static>,
        stack: Stack<'static>,
        links: &'static Requests<LinkAnswer>,
    ) -> anyhow::Result<Self> {
        let temperature = TemperatureSensor::new(sensor, Default::default())
            .map_err(|error| anyhow::anyhow!("starting the temperature sensor: {error:?}"))?;
        Ok(Self {
            temperature,
            stack,
            links,
        })
    }

    async fn link(&self) -> LinkAnswer {
        with_timeout(LINK_TIMEOUT, self.links.ask())
            .await
            .unwrap_or_else(|_| Err("the Wi-Fi task did not answer".into()))
    }
}

pub fn link(controller: &WifiController<'static>) -> LinkAnswer {
    let info = controller
        .ap_info()
        .map_err(|error| format!("reading the access point: {error:?}"))?;
    Ok(WifiLink {
        ssid: info.ssid.as_str().into(),
        channel: info.channel,
        signal_dbm: info.signal_strength,
    })
}

fn station_mac() -> Mac {
    let address = esp_hal::efuse::interface_mac_address(InterfaceMacAddress::Station);
    let mut mac = Mac::default();
    mac.copy_from_slice(address.as_bytes());
    mac
}

fn heap_use() -> HeapUse {
    let stats = esp_alloc::HEAP.stats();
    HeapUse {
        size: stats.size,
        used: stats.current_usage,
    }
}
