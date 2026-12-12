//! The `dns_lookup` and `ping` tools, over the platform's [`Network`] port.

mod dns_lookup;
mod ping;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::net::IpAddr;

use crate::platform::network::{Host, Network};
use crate::tools::AnyTool;

pub use dns_lookup::DnsLookupTool;
pub use ping::{PingTool, TIMEOUT};

const HOST_RULES: &str = "A host name, such as example.com, or an IP address.";

pub fn network_tools<N: Network + 'static>(network: &'static N) -> Vec<Box<dyn AnyTool>> {
    vec![
        Box::new(DnsLookupTool::new(network)),
        Box::new(PingTool::new(network)),
    ]
}

async fn addresses<N: Network>(network: &N, host: &Host) -> anyhow::Result<Vec<IpAddr>> {
    let mut unique = Vec::new();
    for address in network.lookup(host).await? {
        if !unique.contains(&address) {
            unique.push(address);
        }
    }
    Ok(unique)
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use crate::platform::network::NetworkSpy;

    use super::*;

    pub fn network(addresses: &'static [&'static str]) -> &'static NetworkSpy {
        let network = NetworkSpy::default();
        network
            .lookup
            .returns
            .set_fn(move |_| Ok(addresses.iter().map(|text| text.parse().unwrap()).collect()));
        crate::leak(network)
    }

    #[test]
    fn offers_dns_lookup_and_ping() {
        let names: Vec<String> = network_tools(network(&[]))
            .iter()
            .map(|tool| tool.spec().name)
            .collect();
        assert_eq!(names, ["dns_lookup", "ping"]);
    }

    #[tokio::test]
    async fn addresses_are_listed_once_in_the_order_given() {
        let network = network(&["10.0.0.2", "::1", "10.0.0.2", "10.0.0.1"]);
        let host = Host::parse("a").unwrap();
        let found = addresses(network, &host).await.unwrap();
        let expected: Vec<IpAddr> = ["10.0.0.2", "::1", "10.0.0.1"]
            .iter()
            .map(|text| text.parse().unwrap())
            .collect();
        assert_eq!(found, expected);
        assert_eq!(network.lookup.arguments, [host]);
    }
}
