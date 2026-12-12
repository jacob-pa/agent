mod census;
mod frame;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use runner::tools::Tool;
use runner::tools::input::WholeNumber;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::mac::{Mac, MacAddress, is_locally_administered};

pub use census::Census;
pub use frame::Role;

use census::Radio;

const DEFAULT_SECONDS: u64 = 10;
const MAX_SECONDS: u64 = 60;

#[cfg_attr(test, autospy::autospy)]
#[async_trait::async_trait(?Send)]
pub trait Sniffer {
    async fn listen(&self, window: Duration) -> anyhow::Result<Box<Census>>;
}

pub struct SniffTool<S> {
    sniffer: S,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SniffToolConfig {
    #[schemars(description = format!("How long to listen, in seconds. Defaults to {DEFAULT_SECONDS}."))]
    seconds: Option<WholeNumber<1, MAX_SECONDS>>,
}

#[async_trait::async_trait(?Send)]
impl<S: Sniffer> Tool for SniffTool<S> {
    type Input = SniffToolConfig;

    const NAME: &'static str = "sniff_stations";

    fn description(&self) -> String {
        "Listen to raw Wi-Fi frames on the device's own channel and list every radio heard: \
         access points (with network names from their beacons), stations talking to an access \
         point, and phones probing for networks. Payloads are encrypted, so this gives only MAC \
         address, frame count and average signal; it finds devices that never announce \
         themselves. No vendor list is built in: any vendor you name from a MAC prefix is a \
         guess, and locally administered (randomised) MACs carry no vendor at all."
            .into()
    }

    async fn run(&self, input: SniffToolConfig) -> anyhow::Result<String> {
        let seconds = input.seconds.map_or(DEFAULT_SECONDS, WholeNumber::get);
        let census = self.sniffer.listen(Duration::from_secs(seconds)).await?;
        Ok(report(&census, seconds))
    }
}

impl<S: Sniffer> SniffTool<S> {
    pub fn new(sniffer: S) -> Self {
        Self { sniffer }
    }
}

fn report(census: &Census, seconds: u64) -> String {
    let radios: Vec<&Radio> = census.radios().collect();
    let mut sections = Vec::from([heading(radios.len(), seconds)]);
    for role in [Role::AccessPoint, Role::Station, Role::Probing] {
        sections.extend(section(census, &radios, role));
    }
    if census.unrecorded_frames > 0 {
        sections.push(format!(
            "{} more frames came from radios that did not fit in the table.",
            census.unrecorded_frames
        ));
    }
    sections.join("\n")
}

fn heading(heard: usize, seconds: u64) -> String {
    let radios = if heard == 1 { "radio" } else { "radios" };
    format!("Listened for {seconds} s and heard {heard} {radios}.")
}

fn section(census: &Census, radios: &[&Radio], role: Role) -> Option<String> {
    let mut members: Vec<&Radio> = radios
        .iter()
        .copied()
        .filter(|radio| radio.role == role)
        .collect();
    if members.is_empty() {
        return None;
    }
    members.sort_by_key(|radio| core::cmp::Reverse(radio.frames));
    let lines: Vec<String> = members
        .iter()
        .map(|radio| describe(census, radio))
        .collect();
    Some(format!("{}\n{}", section_title(role), lines.join("\n")))
}

fn section_title(role: Role) -> &'static str {
    match role {
        Role::AccessPoint => "Access points:",
        Role::Station => "Stations:",
        Role::Probing => "Probing, not seen on a network:",
    }
}

fn describe(census: &Census, radio: &Radio) -> String {
    let mut parts = Vec::from([format!("  {}", MacAddress(radio.mac))]);
    parts.extend(
        radio
            .network
            .map(|bssid| network_label(census, radio, &bssid)),
    );
    parts.push(format!("{} dBm", radio.average_signal_dbm()));
    parts.push(frames(radio.frames));
    if is_locally_administered(&radio.mac) {
        parts.push("randomised MAC".into());
    }
    parts.join("  ")
}

fn network_label(census: &Census, radio: &Radio, bssid: &Mac) -> String {
    let name = census.network_name(bssid).map(String::from_utf8_lossy);
    match (radio.mac == *bssid, name) {
        (true, Some(name)) => format!("\"{name}\""),
        (true, None) => "(name not heard)".into(),
        (false, Some(name)) => format!("on \"{name}\" ({})", MacAddress(*bssid)),
        (false, None) => format!("on {}", MacAddress(*bssid)),
    }
}

fn frames(count: u32) -> String {
    match count {
        1 => "1 frame".into(),
        count => format!("{count} frames"),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use serde_json::json;

    use super::frame::tests::{AP, OTHER, PHONE, beacon, probe_request, station_data};
    use super::*;
    use runner::tools::AnyTool;

    fn census_of(frames: &[(Vec<u8>, i8)]) -> Census {
        let mut census = Census::new();
        frames
            .iter()
            .for_each(|(frame, signal)| census.record(frame, *signal));
        census
    }

    fn sniffer_returning(census: Census) -> SnifferSpy {
        let sniffer = SnifferSpy::default();
        sniffer.listen.returns.set([Ok(Box::new(census))]);
        sniffer
    }

    async fn output_for(census: Census) -> String {
        let tool = SniffTool::new(sniffer_returning(census));
        tool.call(&json!({})).await.unwrap()
    }

    #[test]
    fn is_named_sniff_stations() {
        let tool = SniffTool::new(SnifferSpy::default());
        assert_eq!(tool.spec().name, "sniff_stations");
        let seconds = &tool.spec().input_schema["properties"]["seconds"];
        assert_eq!(seconds["minimum"], 1);
        assert_eq!(seconds["maximum"], 60);
        assert_eq!(
            seconds["description"],
            "How long to listen, in seconds. Defaults to 10."
        );
    }

    #[tokio::test]
    async fn listens_for_ten_seconds_by_default() {
        let sniffer = sniffer_returning(Census::new());
        SniffTool::new(sniffer.clone())
            .call(&json!({}))
            .await
            .unwrap();
        assert_eq!(sniffer.listen.arguments, [Duration::from_secs(10)]);
    }

    #[tokio::test]
    async fn null_seconds_mean_the_default() {
        let sniffer = sniffer_returning(Census::new());
        let tool = SniffTool::new(sniffer.clone());
        tool.call(&json!({"seconds": null})).await.unwrap();
        assert_eq!(sniffer.listen.arguments, [Duration::from_secs(10)]);
    }

    #[tokio::test]
    async fn unknown_fields_are_rejected_without_listening() {
        let sniffer = SnifferSpy::default();
        let tool = SniffTool::new(sniffer.clone());
        let error = tool.call(&json!({"channel": 6})).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid input: unknown field `channel`, expected `seconds`"
        );
        assert!(sniffer.listen.arguments.is_empty());
    }

    #[tokio::test]
    async fn listens_for_the_seconds_asked() {
        let sniffer = sniffer_returning(Census::new());
        let tool = SniffTool::new(sniffer.clone());
        tool.call(&json!({"seconds": 30})).await.unwrap();
        assert_eq!(sniffer.listen.arguments, [Duration::from_secs(30)]);
    }

    #[tokio::test]
    async fn bad_seconds_are_rejected_without_listening() {
        let sniffer = SnifferSpy::default();
        let tool = SniffTool::new(sniffer.clone());
        let error = tool.call(&json!({"seconds": 61})).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid input: expected a whole number from 1 to 60, got 61"
        );
        assert!(sniffer.listen.arguments.is_empty());
    }

    #[tokio::test]
    async fn sniffer_errors_are_returned() {
        let sniffer = SnifferSpy::default();
        sniffer.listen.returns.set([Err(anyhow!("no radio"))]);
        let error = SniffTool::new(sniffer).call(&json!({})).await;
        assert_eq!(error.unwrap_err().to_string(), "no radio");
    }

    #[tokio::test]
    async fn says_when_nothing_was_heard() {
        assert_eq!(
            output_for(Census::new()).await,
            "Listened for 10 s and heard 0 radios."
        );
    }

    #[tokio::test]
    async fn groups_radios_by_role_with_network_names() {
        let census = census_of(&[
            (beacon(AP, &[0, 4, b'H', b'o', b'm', b'e']), -30),
            (station_data(PHONE, AP), -50),
            (station_data(PHONE, AP), -60),
            (probe_request(OTHER), -80),
        ]);
        assert_eq!(
            output_for(census).await,
            "Listened for 10 s and heard 3 radios.\n\
            Access points:\n  00:11:22:33:44:55  \"Home\"  -30 dBm  1 frame\n\
            Stations:\n  da:a1:19:00:00:01  on \"Home\" (00:11:22:33:44:55)  -55 dBm  2 frames  randomised MAC\n\
            Probing, not seen on a network:\n  00:1a:2b:3c:4d:5e  -80 dBm  1 frame"
        );
    }

    #[tokio::test]
    async fn unnamed_networks_show_their_bssid() {
        let census = census_of(&[(station_data(OTHER, AP), -50)]);
        let output = output_for(census).await;
        assert!(output.contains("\n  00:1a:2b:3c:4d:5e  on 00:11:22:33:44:55  -50 dBm"));
    }

    #[tokio::test]
    async fn an_access_point_without_a_beacon_says_so() {
        let census = census_of(&[(
            super::frame::tests::header(2, 0, 2, [PHONE, AP, OTHER]),
            -40,
        )]);
        let output = output_for(census).await;
        assert!(output.contains("\n  00:11:22:33:44:55  (name not heard)  -40 dBm"));
    }

    #[tokio::test]
    async fn busiest_radios_come_first() {
        let census = census_of(&[
            (station_data(OTHER, AP), -50),
            (station_data(PHONE, AP), -50),
            (station_data(PHONE, AP), -50),
        ]);
        let output = output_for(census).await;
        let phone = output.find("da:a1").unwrap();
        assert!(phone < output.find("00:1a:2b").unwrap());
    }

    #[tokio::test]
    async fn mentions_frames_from_radios_that_did_not_fit() {
        let mut census = Census::new();
        census.unrecorded_frames = 7;
        let output = output_for(census).await;
        assert!(
            output.ends_with("\n7 more frames came from radios that did not fit in the table.")
        );
    }
}
