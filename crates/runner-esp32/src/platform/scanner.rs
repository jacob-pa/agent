use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_radio::wifi::WifiController;
use esp_radio::wifi::ap::AccessPointInfo;
use esp_radio::wifi::scan::ScanConfig;
use runner_esp32::tools::scan::{AccessPoint, AccessPoints};

const MAX_SCANNED: usize = 32;

type Answer = Result<Vec<AccessPoint>, String>;

// The Wi-Fi task owns the controller, so a scan is asked of it rather than run here.
pub struct ScanRequests {
    asked: Signal<CriticalSectionRawMutex, ()>,
    answered: Signal<CriticalSectionRawMutex, Answer>,
}

impl ScanRequests {
    pub const fn new() -> Self {
        Self {
            asked: Signal::new(),
            answered: Signal::new(),
        }
    }

    pub async fn next(&self) {
        self.asked.wait().await;
    }

    pub async fn answer(&self, controller: &mut WifiController<'static>) {
        self.answered.signal(scan(controller).await);
    }

    async fn ask(&self) -> Answer {
        self.answered.reset();
        self.asked.signal(());
        self.answered.wait().await
    }
}

pub struct RadioScanner {
    requests: &'static ScanRequests,
}

impl RadioScanner {
    pub fn new(requests: &'static ScanRequests) -> Self {
        Self { requests }
    }
}

#[async_trait::async_trait(?Send)]
impl AccessPoints for RadioScanner {
    async fn scan(&self) -> anyhow::Result<Vec<AccessPoint>> {
        self.requests.ask().await.map_err(|error| anyhow!(error))
    }
}

async fn scan(controller: &mut WifiController<'static>) -> Answer {
    let config = ScanConfig::default().with_max(MAX_SCANNED);
    let found = controller
        .scan_async(&config)
        .await
        .map_err(|error| format!("scanning Wi-Fi: {error:?}"))?;
    Ok(found.iter().map(access_point).collect())
}

fn access_point(info: &AccessPointInfo) -> AccessPoint {
    AccessPoint {
        ssid: info.ssid.as_str().into(),
        bssid: info.bssid,
        channel: info.channel,
        signal_dbm: info.signal_strength,
        security: info
            .auth_method
            .map_or_else(|| "unknown security".into(), |method| format!("{method:?}")),
    }
}
