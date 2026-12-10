use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use embassy_time::{Duration, with_timeout};
use esp_radio::wifi::WifiController;
use esp_radio::wifi::ap::AccessPointInfo;
use esp_radio::wifi::scan::ScanConfig;
use runner_esp32::tools::scan::{AccessPoint, AccessPoints};

use crate::platform::requests::Requests;

const MAX_SCANNED: usize = 32;
// A scan of every channel takes a few seconds; the Wi-Fi task only answers while connected.
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);

pub type ScanAnswer = Result<Vec<AccessPoint>, String>;

pub struct RadioScanner {
    requests: &'static Requests<ScanAnswer>,
}

impl RadioScanner {
    pub fn new(requests: &'static Requests<ScanAnswer>) -> Self {
        Self { requests }
    }
}

#[async_trait::async_trait(?Send)]
impl AccessPoints for RadioScanner {
    async fn scan(&self) -> anyhow::Result<Vec<AccessPoint>> {
        with_timeout(SCAN_TIMEOUT, self.requests.ask())
            .await
            .map_err(|_| anyhow!("the Wi-Fi task did not answer; is Wi-Fi connected?"))?
            .map_err(|error| anyhow!(error))
    }
}

pub async fn scan(controller: &mut WifiController<'static>) -> ScanAnswer {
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
