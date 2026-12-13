use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::net::IpAddr;
use core::time::Duration;

use anyhow::anyhow;
use embassy_net::Stack;
use embassy_net::dns::{DnsQueryType, Error as DnsError};
use embassy_net::icmp::PacketMetadata;
use embassy_net::icmp::ping::{PingError, PingManager, PingParams};
use runner::platform::network::{Host, Network};

use crate::platform::timer::embassy_duration;

pub const SOCKETS: usize = 1;
const PACKET_BUFFER: usize = 256;

// The stack has no IPv6, so names are looked up as A records only.
pub struct EmbassyNetwork {
    stack: Stack<'static>,
}

impl EmbassyNetwork {
    pub fn new(stack: Stack<'static>) -> Self {
        Self { stack }
    }
}

#[async_trait::async_trait(?Send)]
impl Network for EmbassyNetwork {
    async fn lookup(&self, host: &Host) -> anyhow::Result<Vec<IpAddr>> {
        let found = self
            .stack
            .dns_query(host.as_str(), DnsQueryType::A)
            .await
            .map_err(|error| anyhow!("looking up {host}: {}", dns_problem(error)))?;
        Ok(found.into_iter().map(IpAddr::from).collect())
    }

    async fn echo(&self, address: IpAddr, timeout: Duration) -> anyhow::Result<Option<Duration>> {
        let IpAddr::V4(address) = address else {
            return Err(anyhow!(
                "this device has no IPv6, so it cannot ping {address}"
            ));
        };
        let (mut receive_queue, mut send_queue) =
            ([PacketMetadata::EMPTY; 1], [PacketMetadata::EMPTY; 1]);
        let (mut received, mut sent) = (vec![0; PACKET_BUFFER], vec![0; PACKET_BUFFER]);
        let mut pinger = PingManager::new(
            self.stack,
            &mut receive_queue,
            &mut received,
            &mut send_queue,
            &mut sent,
        );
        let mut params = PingParams::new(address);
        params.set_count(1).set_timeout(embassy_duration(timeout));
        match pinger.ping(&params).await {
            Ok(round_trip) => Ok(Some(Duration::from_micros(round_trip.as_micros()))),
            Err(PingError::DestinationHostUnreachable) => Ok(None),
            Err(error) => Err(anyhow!("pinging {address}: {error:?}")),
        }
    }
}

fn dns_problem(error: DnsError) -> &'static str {
    match error {
        DnsError::InvalidName => "the name is not valid",
        DnsError::NameTooLong => "the name is too long",
        DnsError::Failed => "the lookup failed",
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use core::net::{Ipv4Addr, Ipv6Addr};

    use embassy_futures::select::{Either, select};

    use super::*;
    use crate::loopback::{ADDRESS, on_stack, serve_dns};

    const TIMEOUT: Duration = Duration::from_millis(200);

    async fn lookup(name: &str) -> anyhow::Result<Vec<IpAddr>> {
        on_stack(async |stack| {
            let known = [("printer.lan", Ipv4Addr::new(10, 0, 0, 9))];
            let (network, host) = (EmbassyNetwork::new(stack), Host::parse(name).unwrap());
            let Either::Second(found) =
                select(serve_dns(stack, &known), network.lookup(&host)).await;
            found
        })
        .await
    }

    async fn echo(address: IpAddr) -> anyhow::Result<Option<Duration>> {
        on_stack(async |stack| EmbassyNetwork::new(stack).echo(address, TIMEOUT).await).await
    }

    #[tokio::test]
    async fn looks_a_name_up_with_the_dns_server() {
        let found = lookup("printer.lan").await.unwrap();
        assert_eq!(found, [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9))]);
    }

    #[tokio::test]
    async fn an_address_is_its_own_answer() {
        let found = lookup("10.0.0.7").await.unwrap();
        assert_eq!(found, [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))]);
    }

    #[tokio::test]
    async fn a_name_the_server_does_not_know_fails_the_lookup() {
        let error = lookup("nowhere.lan").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "looking up nowhere.lan: the lookup failed"
        );
    }

    #[tokio::test]
    async fn an_answered_ping_gives_its_round_trip() {
        let round_trip = echo(IpAddr::V4(ADDRESS)).await.unwrap();
        assert!(round_trip.unwrap() < TIMEOUT);
    }

    #[tokio::test]
    async fn an_unanswered_ping_gives_no_round_trip() {
        let round_trip = echo(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))).await.unwrap();
        assert_eq!(round_trip, None);
    }

    #[tokio::test]
    async fn a_ping_that_cannot_be_sent_says_why() {
        let error = echo(IpAddr::V4(Ipv4Addr::UNSPECIFIED)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "pinging 0.0.0.0: SocketSendError(NoRoute)"
        );
    }

    #[tokio::test]
    async fn refuses_to_ping_an_ipv6_address() {
        let error = echo(IpAddr::V6(Ipv6Addr::LOCALHOST)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "this device has no IPv6, so it cannot ping ::1"
        );
    }

    #[test]
    fn names_each_dns_problem() {
        assert_eq!(dns_problem(DnsError::InvalidName), "the name is not valid");
        assert_eq!(dns_problem(DnsError::NameTooLong), "the name is too long");
        assert_eq!(dns_problem(DnsError::Failed), "the lookup failed");
    }
}
