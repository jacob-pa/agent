//! The ESP32-C3's parts, as the firmware in `runner-embedded` asks for them.

use alloc::boxed::Box;

use anyhow::anyhow;
use embassy_net::Stack;
use esp_hal::peripherals::TSENS;
use esp_radio::wifi::sniffer::Sniffer as RadioSniffer;
use runner_embedded::files::FlashFiles;
use runner_embedded::firmware::Board;
use runner_embedded::memory::FlashMemory;
use runner_embedded::platform::entropy::Entropy;
use runner_embedded::radio::Radio;

use crate::platform::chip::EspChip;
use crate::platform::entropy::RadioEntropy;
use crate::platform::flash::{Flash, PartitionFlash};
use crate::platform::sniffer::EspSniffer;
use crate::wifi::RADIO;

pub struct EspBoard {
    pub stack: Stack<'static>,
    pub flash: Flash,
    pub sensor: Option<TSENS<'static>>,
    pub sniffer: Option<RadioSniffer>,
}

#[async_trait::async_trait(?Send)]
impl Board for EspBoard {
    type Memory = FlashMemory<PartitionFlash>;
    type Files = FlashFiles<PartitionFlash>;
    type Chip = EspChip;
    type Sniffer = EspSniffer;

    fn stack(&self) -> Stack<'static> {
        self.stack
    }

    fn entropy(&self) -> &'static dyn Entropy {
        &RadioEntropy
    }

    fn radio(&self) -> &'static Radio {
        &RADIO
    }

    async fn open_memory(&mut self) -> anyhow::Result<&'static Self::Memory> {
        self.flash.memory().await
    }

    async fn open_files(&mut self) -> anyhow::Result<&'static Self::Files> {
        self.flash.files().await
    }

    fn open_chip(&mut self) -> anyhow::Result<Self::Chip> {
        let sensor = self
            .sensor
            .take()
            .ok_or_else(|| anyhow!("the temperature sensor is taken"))?;
        EspChip::new(sensor, self.stack, &RADIO)
    }

    fn open_sniffer(&mut self) -> anyhow::Result<Self::Sniffer> {
        let sniffer = self
            .sniffer
            .take()
            .ok_or_else(|| anyhow!("the Wi-Fi sniffer is taken"))?;
        Ok(EspSniffer::new(sniffer))
    }
}
