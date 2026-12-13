use alloc::boxed::Box;
use core::cell::RefCell;
use core::time::Duration;

use anyhow::anyhow;
use critical_section::Mutex;
use esp_radio::wifi::sniffer::{PromiscuousPkt, Sniffer as RadioSniffer};
use runner_embedded::tools::sniff::{Census, Sniffer};

use runner_embedded::platform::timer::embassy_duration;

// The radio driver calls back with a bare fn pointer, so the frames it hands over can only reach
// a static.
static CENSUS: Mutex<RefCell<Census>> = Mutex::new(RefCell::new(Census::new()));

pub struct EspSniffer {
    radio: RadioSniffer,
}

impl EspSniffer {
    pub fn new(mut radio: RadioSniffer) -> Self {
        radio.set_receive_cb(record_frame);
        Self { radio }
    }
}

#[async_trait::async_trait(?Send)]
impl Sniffer for EspSniffer {
    async fn listen(&self, window: Duration) -> anyhow::Result<Box<Census>> {
        critical_section::with(|section| *CENSUS.borrow_ref_mut(section) = Census::new());
        let promiscuous = Promiscuous::enter(&self.radio)?;
        embassy_time::Timer::after(embassy_duration(window)).await;
        drop(promiscuous);
        Ok(Box::new(critical_section::with(|section| {
            CENSUS.borrow_ref(section).clone()
        })))
    }
}

fn record_frame(packet: PromiscuousPkt<'_>) {
    if packet.rx_cntl.rx_state != 0 {
        return;
    }
    let signal_dbm = i8::try_from(packet.rx_cntl.rssi).unwrap_or(i8::MIN);
    critical_section::with(|section| {
        CENSUS
            .borrow_ref_mut(section)
            .record(packet.data, signal_dbm);
    });
}

// Leaves promiscuous mode even when the tool call is dropped mid-listen.
struct Promiscuous<'a> {
    radio: &'a RadioSniffer,
}

impl<'a> Promiscuous<'a> {
    fn enter(radio: &'a RadioSniffer) -> anyhow::Result<Self> {
        radio
            .set_promiscuous_mode(true)
            .map_err(|error| anyhow!("starting to sniff: {error:?}"))?;
        Ok(Self { radio })
    }
}

impl Drop for Promiscuous<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.radio.set_promiscuous_mode(false) {
            log::warn!("stopping the sniffer failed: {error:?}");
        }
    }
}
