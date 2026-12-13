use alloc::format;
use alloc::string::String;

use embassy_net::dns::DnsQueryType;
use embassy_net::{IpAddress, Stack};

pub async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, String> {
    let addresses = stack.dns_query(host, DnsQueryType::A).await;
    let addresses = addresses.map_err(|error| format!("looking up {host}: {error:?}"))?;
    addresses
        .first()
        .copied()
        .ok_or_else(|| format!("{host} has no address"))
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use embassy_futures::select::{Either, select};

    use super::*;
    use crate::loopback::{on_stack, serve_dns};

    async fn resolve_with(known: &[(&str, Ipv4Addr)], host: &str) -> Result<IpAddress, String> {
        on_stack(async |stack| {
            let Either::Second(found) = select(serve_dns(stack, known), resolve(stack, host)).await;
            found
        })
        .await
    }

    #[tokio::test]
    async fn finds_the_address_of_a_name() {
        let known = [("time.lan", Ipv4Addr::new(10, 0, 0, 5))];
        let found = resolve_with(&known, "time.lan").await;
        assert_eq!(found, Ok(IpAddress::Ipv4(Ipv4Addr::new(10, 0, 0, 5))));
    }

    #[tokio::test]
    async fn says_which_name_could_not_be_looked_up() {
        let found = resolve_with(&[], "time.lan").await;
        assert_eq!(found, Err("looking up time.lan: Failed".into()));
    }
}
