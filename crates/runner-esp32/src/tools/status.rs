use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::net::Ipv4Addr;

use runner::platform::wall_clock::{TimeReading, WallClock};
use runner::tools::Tool;
use runner::tools::get_time::describe;
use runner::tools::input::NoToolConfig;

use crate::elapsed::elapsed;
use crate::tools::mac::{Mac, MacAddress};

const CHIP_MODEL: &str = "ESP32-C3";

#[derive(Clone, Debug, PartialEq)]
pub struct ChipStatus {
    pub revision: (u8, u8),
    pub cpu_mhz: u32,
    pub mac: Mac,
    pub temperature_celsius: f32,
    pub uptime_seconds: u64,
    pub reset_code: Option<u8>,
    pub heap: HeapUse,
    pub wifi: Result<WifiLink, String>,
    pub ip_address: Option<Ipv4Addr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeapUse {
    pub size: usize,
    pub used: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WifiLink {
    pub ssid: String,
    pub channel: u8,
    pub signal_dbm: i8,
}

#[cfg_attr(test, autospy::autospy)]
#[async_trait::async_trait(?Send)]
pub trait Chip {
    async fn status(&self) -> ChipStatus;
}

pub struct StatusTool<C> {
    chip: C,
    clock: Option<&'static dyn WallClock>,
}

#[async_trait::async_trait(?Send)]
impl<C: Chip> Tool for StatusTool<C> {
    type Input = NoToolConfig;

    const NAME: &'static str = "chip_status";

    fn description(&self) -> String {
        "Report the device's own state: chip model and revision, CPU clock, MAC address, chip \
         temperature, uptime, why it last reset, heap use, and the Wi-Fi network, channel, signal \
         and IP address it is on, and the time of day if the device keeps it. Answers at once."
            .into()
    }

    async fn run(&self, _input: NoToolConfig) -> anyhow::Result<String> {
        let chip = report(&self.chip.status().await);
        Ok(match self.clock {
            Some(clock) => format!("{chip}\nTime: {}", time(clock.read())),
            None => chip,
        })
    }
}

impl<C: Chip> StatusTool<C> {
    pub fn new(chip: C) -> Self {
        Self { chip, clock: None }
    }

    pub fn with_time(self, clock: &'static dyn WallClock) -> Self {
        Self {
            clock: Some(clock),
            ..self
        }
    }
}

fn time(reading: TimeReading) -> String {
    match reading {
        TimeReading::Known {
            unix_seconds,
            source,
        } => describe(unix_seconds, &source),
        TimeReading::Unknown(why) => format!("not known yet: {why}"),
    }
}

fn report(status: &ChipStatus) -> String {
    let (major, minor) = status.revision;
    [
        format!(
            "Chip: {CHIP_MODEL} revision {major}.{minor} at {} MHz",
            status.cpu_mhz
        ),
        format!("MAC address: {}", MacAddress(status.mac)),
        temperature(status.temperature_celsius),
        format!("Uptime: {}", elapsed(status.uptime_seconds)),
        format!("Last reset: {}", reset_reason(status.reset_code)),
        heap(&status.heap),
        format!("Wi-Fi: {}", wifi(&status.wifi)),
        format!("IP address: {}", ip_address(status.ip_address)),
    ]
    .join("\n")
}

fn temperature(celsius: f32) -> String {
    format!(
        "Chip temperature: {celsius:.1} °C (measured inside the chip, which runs warmer than \
        the air around it)"
    )
}

const RESET_REASONS: &[(u8, &str)] = &[
    (
        0x01,
        "power-on (also reported after a brownout or super watchdog reset)",
    ),
    (0x03, "software restart of the digital core"),
    (0x05, "wake from deep sleep"),
    (0x07, "main watchdog 0 reset the digital core"),
    (0x08, "main watchdog 1 reset the digital core"),
    (0x09, "RTC watchdog reset the digital core"),
    (0x0B, "main watchdog 0 reset the CPU"),
    (0x0C, "software restart of the CPU"),
    (0x0D, "RTC watchdog reset the CPU"),
    (0x0F, "brownout: the supply voltage dipped"),
    (0x10, "RTC watchdog reset the whole chip"),
    (0x11, "main watchdog 1 reset the CPU"),
    (0x12, "super watchdog reset the whole chip"),
    (0x13, "clock glitch"),
    (0x14, "eFuse CRC error"),
    (0x15, "reset over the USB serial port"),
    (0x16, "reset over USB JTAG"),
    (0x17, "power glitch"),
];

fn reset_reason(code: Option<u8>) -> String {
    let Some(code) = code else {
        return "unknown".into();
    };
    RESET_REASONS
        .iter()
        .find(|(known, _)| *known == code)
        .map_or_else(
            || format!("unknown (code {code})"),
            |(_, reason)| (*reason).into(),
        )
}

fn heap(heap: &HeapUse) -> String {
    let free = heap.size.saturating_sub(heap.used);
    format!(
        "Heap: {} bytes used, {free} free, of {}",
        heap.used, heap.size
    )
}

fn wifi(link: &Result<WifiLink, String>) -> String {
    match link {
        Ok(link) => format!(
            "\"{}\" on channel {} at {} dBm",
            link.ssid, link.channel, link.signal_dbm
        ),
        Err(error) => format!("not connected ({error})"),
    }
}

fn ip_address(address: Option<Ipv4Addr>) -> String {
    address.map_or_else(|| "none yet".into(), |address| format!("{address}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use runner::tools::AnyTool;

    struct FixedClock(TimeReading);

    impl WallClock for FixedClock {
        fn read(&self) -> TimeReading {
            self.0.clone()
        }
    }

    fn status() -> ChipStatus {
        ChipStatus {
            revision: (0, 4),
            cpu_mhz: 160,
            mac: [0x0a, 0xbc, 0, 1, 0xff, 0x10],
            temperature_celsius: 41.26,
            uptime_seconds: 3_723,
            reset_code: Some(0x0C),
            heap: HeapUse {
                size: 229_376,
                used: 98_304,
            },
            wifi: Ok(WifiLink {
                ssid: "Home".into(),
                channel: 6,
                signal_dbm: -48,
            }),
            ip_address: Some(Ipv4Addr::new(192, 168, 1, 20)),
        }
    }

    fn chip_reporting(status: ChipStatus) -> ChipSpy {
        let chip = ChipSpy::default();
        chip.status.returns.set([status]);
        chip
    }

    async fn output_for(status: ChipStatus) -> String {
        let tool = StatusTool::new(chip_reporting(status));
        tool.call(&json!({})).await.unwrap()
    }

    async fn time_line(reading: TimeReading) -> String {
        let clock = runner::leak(FixedClock(reading));
        let tool = StatusTool::new(chip_reporting(status())).with_time(clock);
        let output = tool.call(&json!({})).await.unwrap();
        output.lines().last().unwrap().into()
    }

    async fn line_for(status: ChipStatus, label: &str) -> String {
        let output = output_for(status).await;
        let line = output.lines().find(|line| line.starts_with(label));
        line.unwrap().into()
    }

    #[test]
    fn is_named_chip_status_and_takes_no_input() {
        let spec = StatusTool::new(ChipSpy::default()).spec();
        assert_eq!(spec.name, "chip_status");
        assert_eq!(spec.input_schema["properties"], json!({}));
        assert_eq!(spec.input_schema["additionalProperties"], false);
    }

    #[tokio::test]
    async fn reports_every_reading() {
        let output = output_for(status()).await;
        assert_eq!(
            output,
            "Chip: ESP32-C3 revision 0.4 at 160 MHz\n\
            MAC address: 0a:bc:00:01:ff:10\n\
            Chip temperature: 41.3 °C (measured inside the chip, which runs warmer than the air around it)\n\
            Uptime: 1 h 2 min 3 s\n\
            Last reset: software restart of the CPU\n\
            Heap: 98304 bytes used, 131072 free, of 229376\n\
            Wi-Fi: \"Home\" on channel 6 at -48 dBm\n\
            IP address: 192.168.1.20"
        );
    }

    #[tokio::test]
    async fn without_a_clock_there_is_no_time_line() {
        assert!(!output_for(status()).await.contains("Time:"));
    }

    #[tokio::test]
    async fn a_known_time_ends_the_report() {
        let line = time_line(TimeReading::Known {
            unix_seconds: 1_796_972_400,
            source: "pool.ntp.org, synced 5 s ago".into(),
        })
        .await;
        assert_eq!(
            line,
            "Time: 2026-12-11T07:00:00Z, a Friday (UTC, from pool.ntp.org, synced 5 s ago)"
        );
    }

    #[tokio::test]
    async fn says_why_the_time_is_not_known() {
        let reading = TimeReading::Unknown("syncing with pool.ntp.org is in progress".into());
        assert_eq!(
            time_line(reading).await,
            "Time: not known yet: syncing with pool.ntp.org is in progress"
        );
    }

    #[test]
    fn describes_known_reset_reasons() {
        assert_eq!(
            reset_reason(Some(0x0F)),
            "brownout: the supply voltage dipped"
        );
        assert_eq!(
            reset_reason(Some(0x03)),
            "software restart of the digital core"
        );
    }

    #[test]
    fn an_unrecognised_reset_code_is_shown() {
        assert_eq!(reset_reason(Some(0x02)), "unknown (code 2)");
    }

    #[test]
    fn a_missing_reset_reason_is_unknown() {
        assert_eq!(reset_reason(None), "unknown");
    }

    #[test]
    fn free_heap_never_goes_negative() {
        let heap_line = heap(&HeapUse { size: 10, used: 12 });
        assert_eq!(heap_line, "Heap: 12 bytes used, 0 free, of 10");
    }

    #[tokio::test]
    async fn says_why_wifi_details_are_missing() {
        let disconnected = ChipStatus {
            wifi: Err("no answer from the Wi-Fi task".into()),
            ..status()
        };
        let line = line_for(disconnected, "Wi-Fi:").await;
        assert_eq!(line, "Wi-Fi: not connected (no answer from the Wi-Fi task)");
    }

    #[tokio::test]
    async fn says_when_there_is_no_ip_address() {
        let without_address = ChipStatus {
            ip_address: None,
            ..status()
        };
        let line = line_for(without_address, "IP address:").await;
        assert_eq!(line, "IP address: none yet");
    }
}
