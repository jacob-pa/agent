mod devices;
mod dns;
mod mdns;
mod ssdp;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use runner::tools::Tool;
use runner::tools::input::WholeNumber;
use schemars::JsonSchema;
use serde::Deserialize;

use devices::Devices;
use dns::Name;

const DEFAULT_SECONDS: u64 = 3;
const MAX_SECONDS: u64 = 10;
const ROUNDS: u32 = 3;

#[derive(Clone, Debug, PartialEq)]
pub struct Exchange {
    pub group: [u8; 4],
    pub port: u16,
    pub request: Vec<u8>,
    pub listen: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Datagram {
    pub source: [u8; 4],
    pub payload: Vec<u8>,
}

#[cfg_attr(test, autospy::autospy)]
#[async_trait::async_trait(?Send)]
pub trait Multicast {
    async fn exchange(&self, exchange: Exchange) -> anyhow::Result<Vec<Datagram>>;
}

pub struct DiscoverTool<M> {
    lan: M,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverToolConfig {
    #[schemars(description = format!(
        "How long to wait for answers in total, in seconds. Defaults to {DEFAULT_SECONDS}."
    ))]
    seconds: Option<WholeNumber<1, MAX_SECONDS>>,
}

#[async_trait::async_trait(?Send)]
impl<M: Multicast> Tool for DiscoverTool<M> {
    type Input = DiscoverToolConfig;

    const NAME: &'static str = "discover_devices";

    fn description(&self) -> String {
        "Find devices on the local network by asking over mDNS (Bonjour) and SSDP (UPnP), and \
         list each one that answers by IP address with its host names, the services it offers \
         and descriptive details such as model or server string. Only devices that run one of \
         these protocols answer; use sniff_stations to find quiet ones."
            .into()
    }

    async fn run(&self, input: DiscoverToolConfig) -> anyhow::Result<String> {
        let seconds = input.seconds.map_or(DEFAULT_SECONDS, WholeNumber::get);
        let round = Duration::from_secs(seconds) / ROUNDS;
        let mut devices = Devices::default();
        let service_types = self
            .ask_mdns(mdns::service_types_query()?, round, &mut devices)
            .await?;
        if !service_types.is_empty() {
            self.ask_mdns(mdns::instances_query(&service_types)?, round, &mut devices)
                .await?;
        }
        self.ask_ssdp(round, &mut devices).await?;
        Ok(devices.report())
    }
}

impl<M: Multicast> DiscoverTool<M> {
    pub fn new(lan: M) -> Self {
        Self { lan }
    }

    async fn ask_mdns(
        &self,
        request: Vec<u8>,
        listen: Duration,
        devices: &mut Devices,
    ) -> anyhow::Result<Vec<Name>> {
        let exchange = Exchange {
            group: mdns::GROUP,
            port: mdns::PORT,
            request,
            listen,
        };
        let mut answered = Vec::new();
        for datagram in self.lan.exchange(exchange).await? {
            let Ok(records) = dns::records(&datagram.payload) else {
                continue;
            };
            devices.add_mdns(datagram.source, &records);
            answered.extend(records);
        }
        Ok(mdns::service_types(answered.iter()))
    }

    async fn ask_ssdp(&self, listen: Duration, devices: &mut Devices) -> anyhow::Result<()> {
        let request = ssdp::search_request();
        let exchange = Exchange {
            group: ssdp::GROUP,
            port: ssdp::PORT,
            request,
            listen,
        };
        for datagram in self.lan.exchange(exchange).await? {
            if let Some(reply) = ssdp::reply(&datagram.payload) {
                devices.add_ssdp(datagram.source, &reply);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use anyhow::anyhow;
    use serde_json::{Value, json};

    use super::dns::tests::{Response, name};
    use super::*;
    use runner::tools::AnyTool;

    const TV: [u8; 4] = [192, 168, 1, 20];
    const NAS: [u8; 4] = [192, 168, 1, 40];

    fn datagram(source: [u8; 4], payload: Vec<u8>) -> Datagram {
        Datagram { source, payload }
    }

    fn listing() -> Vec<u8> {
        Response::new()
            .ptr(
                &["_services", "_dns-sd", "_udp", "local"],
                &["_googlecast", "_tcp", "local"],
            )
            .build()
    }

    fn instances() -> Vec<u8> {
        Response::new()
            .ptr(
                &["_googlecast", "_tcp", "local"],
                &["Lounge", "_googlecast", "_tcp", "local"],
            )
            .a(&["tv", "local"], TV)
            .build()
    }

    fn ssdp_reply() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nSERVER: Synology DSM\r\n\r\n".to_vec()
    }

    fn lan(replies: Vec<anyhow::Result<Vec<Datagram>>>) -> MulticastSpy {
        let lan = MulticastSpy::default();
        lan.exchange.returns.set(replies);
        lan
    }

    async fn run(lan: &MulticastSpy, input: Value) -> anyhow::Result<String> {
        DiscoverTool::new(lan.clone()).call(&input).await
    }

    #[test]
    fn is_named_discover_devices() {
        let tool = DiscoverTool::new(MulticastSpy::default());
        assert_eq!(tool.spec().name, "discover_devices");
        let seconds = &tool.spec().input_schema["properties"]["seconds"];
        assert_eq!(seconds["maximum"], 10);
        assert_eq!(
            seconds["description"],
            "How long to wait for answers in total, in seconds. Defaults to 3."
        );
    }

    #[tokio::test]
    async fn asks_for_types_then_instances_then_upnp_devices() {
        let lan = lan(vec![
            Ok(vec![datagram(TV, listing())]),
            Ok(vec![]),
            Ok(vec![]),
        ]);
        run(&lan, json!({})).await.unwrap();
        let second = Duration::from_secs(1);
        let types = vec![name(&["_googlecast", "_tcp", "local"])];
        assert_eq!(
            lan.exchange.arguments,
            [
                Exchange {
                    group: mdns::GROUP,
                    port: 5353,
                    request: mdns::service_types_query().unwrap(),
                    listen: second
                },
                Exchange {
                    group: mdns::GROUP,
                    port: 5353,
                    request: mdns::instances_query(&types).unwrap(),
                    listen: second
                },
                Exchange {
                    group: ssdp::GROUP,
                    port: 1900,
                    request: ssdp::search_request(),
                    listen: second
                },
            ]
        );
    }

    #[tokio::test]
    async fn splits_the_seconds_asked_across_the_rounds() {
        let lan = lan(vec![Ok(vec![]), Ok(vec![])]);
        run(&lan, json!({"seconds": 6})).await.unwrap();
        let listens: Vec<Duration> = lan
            .exchange
            .arguments
            .take()
            .into_iter()
            .map(|exchange| exchange.listen)
            .collect();
        assert_eq!(listens, [Duration::from_secs(2); 2]);
    }

    #[tokio::test]
    async fn skips_the_instance_round_when_no_types_are_listed() {
        let lan = lan(vec![Ok(vec![]), Ok(vec![])]);
        let output = run(&lan, json!({})).await.unwrap();
        assert_eq!(lan.exchange.arguments.take().len(), 2);
        assert_eq!(output, "No device answered mDNS or SSDP.");
    }

    #[tokio::test]
    async fn reports_what_every_round_found() {
        let lan = lan(vec![
            Ok(vec![datagram(TV, listing())]),
            Ok(vec![datagram(TV, instances())]),
            Ok(vec![datagram(NAS, ssdp_reply())]),
        ]);
        assert_eq!(
            run(&lan, json!({})).await.unwrap(),
            "Found 2 devices:\n192.168.1.20\n  names: tv.local\n  services: Lounge (_googlecast._tcp)\n\
            192.168.1.40\n  details: server: Synology DSM"
        );
    }

    #[tokio::test]
    async fn unreadable_datagrams_are_skipped() {
        let lan = lan(vec![
            Ok(vec![datagram(TV, vec![1, 2, 3]), datagram(NAS, listing())]),
            Ok(vec![datagram(NAS, b"garbage".to_vec())]),
            Ok(vec![datagram(TV, b"not http".to_vec())]),
        ]);
        let output = run(&lan, json!({})).await.unwrap();
        assert_eq!(output, "No device answered mDNS or SSDP.");
        assert_eq!(lan.exchange.arguments.take().len(), 3);
    }

    #[tokio::test]
    async fn bad_seconds_are_rejected_without_asking() {
        let lan = MulticastSpy::default();
        let error = run(&lan, json!({"seconds": 0})).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid input: expected a whole number from 1 to 10, got 0"
        );
        assert!(lan.exchange.arguments.take().is_empty());
    }

    #[tokio::test]
    async fn network_errors_in_the_upnp_round_are_returned() {
        let lan = lan(vec![Ok(Vec::new()), Err(anyhow!("no route"))]);
        let error = run(&lan, json!({})).await.unwrap_err();
        assert_eq!(error.to_string(), "no route");
    }

    #[tokio::test]
    async fn network_errors_are_returned() {
        let lan = lan(vec![Err(anyhow!("no route"))]);
        let error = run(&lan, json!({})).await.unwrap_err();
        assert_eq!(error.to_string(), "no route");
    }
}
