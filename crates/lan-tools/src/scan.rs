use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use runner::conversation::ToolSpec;
use runner::tools::Tool;
use serde_json::{Value, json};

use crate::mac::MacAddress;

const SCAN_WIFI: &str = "scan_wifi";
const MAX_REPORTED: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct AccessPoint {
    pub ssid: String,
    pub bssid: [u8; 6],
    pub channel: u8,
    pub signal_dbm: i8,
    pub security: String,
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait AccessPoints: runner::MaybeSend + runner::MaybeSync {
    async fn scan(&self) -> anyhow::Result<Vec<AccessPoint>>;
}

pub struct ScanTool {
    radio: Box<dyn AccessPoints>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for ScanTool {
    fn spec(&self) -> ToolSpec {
        scan_spec()
    }

    async fn run(&self, _input: &Value) -> anyhow::Result<String> {
        let access_points = self.radio.scan().await?;
        Ok(report(access_points))
    }
}

impl ScanTool {
    pub fn new(radio: Box<dyn AccessPoints>) -> Self {
        Self { radio }
    }
}

fn scan_spec() -> ToolSpec {
    ToolSpec {
        name: SCAN_WIFI.into(),
        description: format!(
            "Scan for nearby Wi-Fi access points and list up to {MAX_REPORTED}, strongest first, \
            with name, BSSID, channel, signal and security. Takes a second or two, during which \
            the device's own connection may stall."
        ),
        input_schema: json!({"type": "object", "properties": {}}),
    }
}

fn report(mut access_points: Vec<AccessPoint>) -> String {
    if access_points.is_empty() {
        return "No Wi-Fi access points found.".into();
    }
    access_points.sort_by_key(|access_point| core::cmp::Reverse(access_point.signal_dbm));
    let lines: Vec<String> = access_points
        .iter()
        .take(MAX_REPORTED)
        .map(describe)
        .collect();
    format!("{}\n{}", heading(access_points.len()), lines.join("\n"))
}

fn heading(found: usize) -> String {
    match found {
        found if found > MAX_REPORTED => {
            format!("Found {found} access points; the {MAX_REPORTED} strongest:")
        }
        1 => "Found 1 access point:".into(),
        found => format!("Found {found} access points:"),
    }
}

fn describe(access_point: &AccessPoint) -> String {
    format!(
        "{}  {}  channel {}  {} dBm  {}",
        ssid_label(&access_point.ssid),
        MacAddress(access_point.bssid),
        access_point.channel,
        access_point.signal_dbm,
        access_point.security,
    )
}

fn ssid_label(ssid: &str) -> String {
    match ssid {
        "" => "(hidden)".into(),
        ssid => format!("\"{ssid}\""),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    fn access_point(ssid: &str, signal_dbm: i8) -> AccessPoint {
        AccessPoint {
            ssid: ssid.into(),
            bssid: [0xaa, 0xbb, 0xcc, 0, 0, 1],
            channel: 6,
            signal_dbm,
            security: "Wpa2Personal".into(),
        }
    }

    async fn output_for(access_points: Vec<AccessPoint>) -> String {
        let radio = AccessPointsSpy::default();
        radio.scan.returns.set([Ok(access_points)]);
        ScanTool::new(Box::new(radio))
            .run(&json!({}))
            .await
            .unwrap()
    }

    #[test]
    fn is_named_scan_wifi_and_takes_no_input() {
        let spec = ScanTool::new(Box::new(AccessPointsSpy::default())).spec();
        assert_eq!(spec.name, "scan_wifi");
        assert_eq!(spec.input_schema["properties"], json!({}));
    }

    #[tokio::test]
    async fn describes_each_access_point() {
        let output = output_for(vec![access_point("Home", -48)]).await;
        assert_eq!(
            output,
            "Found 1 access point:\n\"Home\"  aa:bb:cc:00:00:01  channel 6  -48 dBm  Wpa2Personal"
        );
    }

    #[tokio::test]
    async fn lists_the_strongest_first() {
        let access_points = vec![access_point("Far", -80), access_point("Near", -30)];
        let output = output_for(access_points).await;
        let near = output.find("Near").unwrap();
        assert!(near < output.find("Far").unwrap());
        assert!(output.starts_with("Found 2 access points:\n"));
    }

    #[tokio::test]
    async fn a_hidden_network_is_labelled() {
        let output = output_for(vec![access_point("", -50)]).await;
        assert!(output.contains("\n(hidden)  aa:bb"));
    }

    #[tokio::test]
    async fn reports_at_most_twenty() {
        let access_points = (0..25).map(|n| access_point("Net", -n)).collect();
        let output = output_for(access_points).await;
        assert!(output.starts_with("Found 25 access points; the 20 strongest:\n"));
        assert_eq!(output.lines().count(), 21);
        assert!(output.contains(" -19 dBm"));
        assert!(!output.contains(" -20 dBm"));
    }

    #[tokio::test]
    async fn says_when_nothing_was_found() {
        assert_eq!(output_for(vec![]).await, "No Wi-Fi access points found.");
    }

    #[tokio::test]
    async fn scan_errors_are_returned() {
        let radio = AccessPointsSpy::default();
        radio.scan.returns.set([Err(anyhow!("radio busy"))]);
        let error = ScanTool::new(Box::new(radio)).run(&json!({})).await;
        assert_eq!(error.unwrap_err().to_string(), "radio busy");
    }
}
