use alloc::boxed::Box;
use alloc::format;

use embassy_net::Stack;
use embassy_time::Instant;
use esp_hal::efuse::InterfaceMacAddress;
use esp_hal::peripherals::TSENS;
use esp_hal::tsens::TemperatureSensor;
use esp_radio::wifi::WifiController;
use runner_embedded::radio::{LinkAnswer, Radio};
use runner_embedded::tools::mac::Mac;
use runner_embedded::tools::status::{Chip, ChipStatus, HeapUse, WifiLink};

pub struct EspChip {
    temperature: TemperatureSensor<'static>,
    stack: Stack<'static>,
    radio: &'static Radio,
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
            wifi: self.radio.link().await,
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
        radio: &'static Radio,
    ) -> anyhow::Result<Self> {
        let temperature = TemperatureSensor::new(sensor, Default::default())
            .map_err(|error| anyhow::anyhow!("starting the temperature sensor: {error:?}"))?;
        Ok(Self {
            temperature,
            stack,
            radio,
        })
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
