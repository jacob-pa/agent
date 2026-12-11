//! The `[tools.network]` kit: `dns_lookup` through the system resolver, and `ping` through
//! unprivileged ICMP sockets, which need the runner's group in `net.ipv4.ping_group_range`.

use serde::Deserialize;

use crate::platform::network::SystemNetwork;
use crate::tools::{Deps, ToolKit, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkKit {}

impl ToolKit for NetworkKit {
    const NAME: &'static str = "network";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        let network = runner::leak(SystemNetwork::new());
        Ok(runner::tools::network::network_tools(network))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{deps, names, section};

    #[test]
    fn takes_no_settings() {
        assert!(section("timeout = 1").try_into::<NetworkKit>().is_err());
    }

    #[tokio::test]
    async fn gives_dns_lookup_and_ping() {
        let kit: NetworkKit = section("").try_into().unwrap();
        let tools = kit.build(&deps().await).unwrap();
        assert_eq!(names(&tools), ["dns_lookup", "ping"]);
    }
}
