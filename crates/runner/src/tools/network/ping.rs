use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::IpAddr;
use core::time::Duration;

use anyhow::anyhow;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{HOST_RULES, addresses};
use crate::platform::network::{Host, Network};
use crate::tools::Tool;
use crate::tools::input::WholeNumber;

pub const TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_COUNT: u64 = 4;
const MAX_COUNT: u64 = 10;

pub struct PingTool<N: 'static> {
    network: &'static N,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PingToolConfig {
    #[schemars(description = HOST_RULES)]
    host: Host,
    #[schemars(description = format!(
        "How many echo requests to send, one a second. Defaults to {DEFAULT_COUNT}."
    ))]
    count: Option<WholeNumber<1, MAX_COUNT>>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<N: Network> Tool for PingTool<N> {
    type Input = PingToolConfig;

    const NAME: &'static str = "ping";

    fn description(&self) -> String {
        format!(
            "Ping a host: send ICMP echo requests, one a second, and report how many were \
             answered within {} seconds and their round-trip times. A host name is looked up \
             first and its first address is pinged.",
            TIMEOUT.as_secs()
        )
    }

    async fn run(&self, input: PingToolConfig) -> anyhow::Result<String> {
        let address = self.first_address(&input.host).await?;
        let count = input.count.map_or(DEFAULT_COUNT, WholeNumber::get);
        let mut times = Vec::new();
        for _ in 0..count {
            times.push(self.network.echo(address, TIMEOUT).await?);
        }
        Ok(summary(&target(&input.host, address), &times))
    }
}

impl<N: Network> PingTool<N> {
    pub fn new(network: &'static N) -> Self {
        Self { network }
    }

    async fn first_address(&self, host: &Host) -> anyhow::Result<IpAddr> {
        let found = addresses(self.network, host).await?;
        found
            .first()
            .copied()
            .ok_or_else(|| anyhow!("{host} has no addresses"))
    }
}

fn target(host: &Host, address: IpAddr) -> String {
    let address = address.to_string();
    match host.as_str() == address {
        true => address,
        false => format!("{host} ({address})"),
    }
}

fn summary(target: &str, times: &[Option<Duration>]) -> String {
    let answered: Vec<Duration> = times.iter().flatten().copied().collect();
    let header = format!(
        "{target}: {} of {} echo requests answered",
        answered.len(),
        times.len()
    );
    match round_trips(&answered) {
        None => format!(
            "{header} within {} seconds. Many hosts and firewalls ignore ping, so this does \
             not show that the host is down.",
            TIMEOUT.as_secs()
        ),
        Some(round_trips) => format!("{header}. {round_trips} In order: {}.", in_order(times)),
    }
}

fn round_trips(answered: &[Duration]) -> Option<String> {
    let min = answered.iter().min()?;
    let max = answered.iter().max()?;
    let average = answered.iter().sum::<Duration>() / answered.len() as u32;
    Some(format!(
        "Round trip min {}, average {}, max {}.",
        millis(*min),
        millis(average),
        millis(*max)
    ))
}

fn in_order(times: &[Option<Duration>]) -> String {
    let times: Vec<String> = times
        .iter()
        .map(|time| time.map_or_else(|| "no reply".into(), millis))
        .collect();
    times.join(", ")
}

fn millis(time: Duration) -> String {
    format!("{:.1} ms", time.as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use serde_json::{Value, json};

    use super::super::tests::network;
    use super::*;
    use crate::platform::network::NetworkSpy;
    use crate::tools::AnyTool;

    fn answering(times_in_micros: &'static [Option<u64>]) -> &'static NetworkSpy {
        let network = network(&["10.0.0.1", "10.0.0.2"]);
        let replies = core::cell::Cell::new(0);
        network.echo.returns.set_fn(move |_| {
            let index = replies.replace(replies.get() + 1);
            Ok(times_in_micros[index].map(Duration::from_micros))
        });
        network
    }

    async fn ping(network: &'static NetworkSpy, input: Value) -> anyhow::Result<String> {
        PingTool::new(network).call(&input).await
    }

    fn echoed(network: &NetworkSpy) -> Vec<(IpAddr, Duration)> {
        network.echo.arguments.take()
    }

    #[test]
    fn is_named_ping_and_needs_a_host() {
        let spec = PingTool::new(network(&[])).spec();
        assert_eq!(spec.name, "ping");
        assert_eq!(spec.input_schema["required"], json!(["host"]));
        assert_eq!(spec.input_schema["properties"]["count"]["maximum"], 10);
        assert!(spec.description.contains("within 2 seconds"));
    }

    #[tokio::test]
    async fn pings_the_first_address_four_times_by_default() {
        let network = answering(&[Some(1_200), None, Some(3_000), Some(4_800)]);
        let output = ping(network, json!({"host": "router.lan"})).await.unwrap();
        assert_eq!(
            output,
            "router.lan (10.0.0.1): 3 of 4 echo requests answered. Round trip min 1.2 ms, \
             average 3.0 ms, max 4.8 ms. In order: 1.2 ms, no reply, 3.0 ms, 4.8 ms."
        );
        let address = "10.0.0.1".parse().unwrap();
        assert_eq!(echoed(network), vec![(address, TIMEOUT); 4]);
    }

    #[tokio::test]
    async fn sends_as_many_requests_as_asked() {
        let network = answering(&[Some(500)]);
        let output = ping(network, json!({"host": "a", "count": 1}))
            .await
            .unwrap();
        assert!(output.starts_with("a (10.0.0.1): 1 of 1 echo requests answered."));
        assert_eq!(echoed(network).len(), 1);
    }

    #[tokio::test]
    async fn an_address_is_not_repeated_in_the_summary() {
        let network = answering(&[Some(500)]);
        let output = ping(network, json!({"host": "10.0.0.1", "count": 1}))
            .await
            .unwrap();
        assert!(output.starts_with("10.0.0.1: 1 of 1"), "{output}");
    }

    #[tokio::test]
    async fn says_silence_does_not_mean_the_host_is_down() {
        let network = answering(&[None, None]);
        let output = ping(network, json!({"host": "a", "count": 2}))
            .await
            .unwrap();
        assert_eq!(
            output,
            "a (10.0.0.1): 0 of 2 echo requests answered within 2 seconds. Many hosts and \
             firewalls ignore ping, so this does not show that the host is down."
        );
    }

    #[tokio::test]
    async fn a_host_without_addresses_is_an_error() {
        let network = network(&[]);
        let error = ping(network, json!({"host": "a"})).await.unwrap_err();
        assert_eq!(error.to_string(), "a has no addresses");
        assert!(echoed(network).is_empty());
    }

    #[tokio::test]
    async fn echo_errors_are_returned() {
        let network = network(&["::1"]);
        network.echo.returns.set_fn(|_| Err(anyhow!("no IPv6")));
        let error = ping(network, json!({"host": "::1"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no IPv6");
    }

    #[tokio::test]
    async fn a_count_out_of_range_is_refused() {
        for count in [0, MAX_COUNT + 1] {
            let error = ping(network(&[]), json!({"host": "a", "count": count})).await;
            assert!(error.unwrap_err().to_string().starts_with("invalid input"));
        }
    }

    #[test]
    fn no_round_trips_without_answers() {
        assert_eq!(round_trips(&[]), None);
    }
}
