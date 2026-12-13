//! What the tools ask of the radio. On a chip one task owns the Wi-Fi controller, so the tools
//! hand it their requests here, and it answers between watching the connection.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, with_timeout};
use runner::platform::power::PowerSaving;

use crate::tools::scan::{AccessPoint, AccessPoints};
use crate::tools::status::WifiLink;

pub type ScanAnswer = Result<Vec<AccessPoint>, String>;
pub type LinkAnswer = Result<WifiLink, String>;

// A scan of every channel takes a few seconds; the radio task only answers while connected.
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
const LINK_TIMEOUT: Duration = Duration::from_millis(500);

pub struct Radio {
    pub scans: Handoff<ScanAnswer>,
    pub links: Handoff<LinkAnswer>,
    /// The latest choice waits here while the radio task is reconnecting.
    pub power_saving: Signal<CriticalSectionRawMutex, bool>,
    scan_timeout: Duration,
    link_timeout: Duration,
}

impl Radio {
    pub const fn new() -> Self {
        Self::with_timeouts(SCAN_TIMEOUT, LINK_TIMEOUT)
    }

    const fn with_timeouts(scan_timeout: Duration, link_timeout: Duration) -> Self {
        Self {
            scans: Handoff::new(),
            links: Handoff::new(),
            power_saving: Signal::new(),
            scan_timeout,
            link_timeout,
        }
    }

    pub async fn link(&self) -> LinkAnswer {
        with_timeout(self.link_timeout, self.links.ask())
            .await
            .unwrap_or_else(|_| Err("the Wi-Fi task did not answer".into()))
    }
}

impl Default for Radio {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait(?Send)]
impl AccessPoints for &'static Radio {
    async fn scan(&self) -> anyhow::Result<Vec<AccessPoint>> {
        with_timeout(self.scan_timeout, self.scans.ask())
            .await
            .map_err(|_| anyhow!("the Wi-Fi task did not answer; is Wi-Fi connected?"))?
            .map_err(|error| anyhow!(error))
    }
}

impl PowerSaving for &'static Radio {
    fn set_saving(&self, saving: bool) {
        self.power_saving.signal(saving);
    }
}

/// One request at a time, handed to the task that can answer it.
pub struct Handoff<Answer> {
    asked: Signal<CriticalSectionRawMutex, ()>,
    answered: Signal<CriticalSectionRawMutex, Answer>,
}

impl<Answer> Handoff<Answer> {
    const fn new() -> Self {
        Self {
            asked: Signal::new(),
            answered: Signal::new(),
        }
    }

    pub async fn next(&self) {
        self.asked.wait().await;
    }

    pub fn answer(&self, answer: Answer) {
        self.answered.signal(answer);
    }

    pub async fn ask(&self) -> Answer {
        self.answered.reset();
        self.asked.signal(());
        self.answered.wait().await
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use embassy_futures::join::join;

    use super::*;

    fn radio() -> &'static Radio {
        runner::leak(Radio::with_timeouts(
            Duration::from_millis(50),
            Duration::from_millis(50),
        ))
    }

    fn access_point() -> AccessPoint {
        AccessPoint {
            ssid: "home".into(),
            bssid: [1, 2, 3, 4, 5, 6],
            channel: 6,
            signal_dbm: -40,
            security: "WPA2".into(),
        }
    }

    async fn answer_scan(radio: &Radio, answer: ScanAnswer) {
        radio.scans.next().await;
        radio.scans.answer(answer);
    }

    #[tokio::test]
    async fn a_scan_returns_what_the_radio_task_found() {
        let radio = radio();
        let (found, ()) = join(radio.scan(), answer_scan(radio, Ok(vec![access_point()]))).await;
        assert_eq!(found.unwrap(), vec![access_point()]);
    }

    #[tokio::test]
    async fn a_scan_the_radio_task_failed_reports_its_error() {
        let radio = radio();
        let (found, ()) = join(radio.scan(), answer_scan(radio, Err("busy".into()))).await;
        assert_eq!(found.unwrap_err().to_string(), "busy");
    }

    #[tokio::test]
    async fn a_scan_nobody_answers_times_out() {
        let error = radio().scan().await.unwrap_err();
        assert!(error.to_string().contains("did not answer"));
    }

    #[tokio::test]
    async fn the_link_comes_from_the_radio_task() {
        let radio = radio();
        let link = WifiLink {
            ssid: "home".into(),
            channel: 1,
            signal_dbm: -50,
        };
        let answer = async {
            radio.links.next().await;
            radio.links.answer(Ok(link.clone()));
        };
        let (got, ()) = join(radio.link(), answer).await;
        assert_eq!(got, Ok(link));
    }

    #[tokio::test]
    async fn a_link_nobody_answers_says_so() {
        let got = radio().link().await;
        assert_eq!(got, Err("the Wi-Fi task did not answer".into()));
    }

    #[tokio::test]
    async fn an_old_answer_is_not_taken_for_a_new_one() {
        let radio = radio();
        radio.links.answer(Err("stale".into()));
        let got = radio.link().await;
        assert_eq!(got, Err("the Wi-Fi task did not answer".into()));
    }

    #[tokio::test]
    async fn power_saving_keeps_the_latest_choice_for_the_radio_task() {
        let radio = radio();
        radio.set_saving(true);
        radio.set_saving(false);
        assert!(!radio.power_saving.wait().await);
    }

    #[test]
    fn a_default_radio_waits_the_chip_timeouts() {
        let radio = Radio::default();
        assert_eq!(radio.scan_timeout, SCAN_TIMEOUT);
        assert_eq!(radio.link_timeout, LINK_TIMEOUT);
    }
}
