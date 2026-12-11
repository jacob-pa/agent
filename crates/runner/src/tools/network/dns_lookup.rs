use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::IpAddr;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{HOST_RULES, addresses};
use crate::platform::network::{Host, Network};
use crate::tools::Tool;

pub struct DnsLookupTool<N: 'static> {
    network: &'static N,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DnsLookupToolConfig {
    #[schemars(description = HOST_RULES)]
    host: Host,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<N: Network> Tool for DnsLookupTool<N> {
    type Input = DnsLookupToolConfig;

    const NAME: &'static str = "dns_lookup";

    fn description(&self) -> String {
        "Look up the IP addresses of a host name through this device's DNS resolver.".into()
    }

    async fn run(&self, input: DnsLookupToolConfig) -> anyhow::Result<String> {
        let found = addresses(self.network, &input.host).await?;
        Ok(listed(&input.host, &found))
    }
}

impl<N: Network> DnsLookupTool<N> {
    pub fn new(network: &'static N) -> Self {
        Self { network }
    }
}

fn listed(host: &Host, addresses: &[IpAddr]) -> String {
    if addresses.is_empty() {
        return format!("{host} has no addresses.");
    }
    let addresses: Vec<String> = addresses.iter().map(ToString::to_string).collect();
    format!("{host} resolves to {}.", addresses.join(", "))
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use serde_json::json;

    use super::super::tests::network;
    use super::*;
    use crate::tools::AnyTool;

    #[test]
    fn is_named_dns_lookup_and_needs_a_host() {
        let spec = DnsLookupTool::new(network(&[])).spec();
        assert_eq!(spec.name, "dns_lookup");
        assert_eq!(spec.input_schema["required"], json!(["host"]));
    }

    #[tokio::test]
    async fn lists_each_address_once() {
        let network = network(&["10.0.0.1", "::1", "10.0.0.1"]);
        let output = DnsLookupTool::new(network)
            .call(&json!({"host": "router.lan"}))
            .await
            .unwrap();
        assert_eq!(output, "router.lan resolves to 10.0.0.1, ::1.");
        assert_eq!(
            network.lookup.arguments,
            [Host::parse("router.lan").unwrap()]
        );
    }

    #[tokio::test]
    async fn says_when_there_are_no_addresses() {
        let output = DnsLookupTool::new(network(&[]))
            .call(&json!({"host": "a"}))
            .await
            .unwrap();
        assert_eq!(output, "a has no addresses.");
    }

    #[tokio::test]
    async fn a_bad_host_never_reaches_the_resolver() {
        let network = network(&[]);
        let error = DnsLookupTool::new(network)
            .call(&json!({"host": "-a b"}))
            .await;
        assert!(
            error
                .unwrap_err()
                .to_string()
                .starts_with("invalid input: invalid host")
        );
        assert!(network.lookup.arguments.is_empty());
    }

    #[tokio::test]
    async fn resolver_errors_are_returned() {
        let network = network(&[]);
        network
            .lookup
            .returns
            .set_fn(|_| Err(anyhow!("no such name")));
        let error = DnsLookupTool::new(network)
            .call(&json!({"host": "a"}))
            .await;
        assert_eq!(error.unwrap_err().to_string(), "no such name");
    }
}
