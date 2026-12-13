use alloc::format;

use esp_radio::wifi::WifiController;
use esp_radio::wifi::ap::AccessPointInfo;
use esp_radio::wifi::scan::ScanConfig;
use runner_embedded::radio::ScanAnswer;
use runner_embedded::tools::scan::AccessPoint;

const MAX_SCANNED: usize = 32;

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
