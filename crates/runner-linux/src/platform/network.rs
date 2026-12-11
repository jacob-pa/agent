use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::Context;
use runner::platform::network::{Host, Network};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::time::Instant;

const PAYLOAD: &[u8] = b"agent ping";
const MAX_REPLY_BYTES: usize = 1500;

// Echoes go through unprivileged ICMP sockets, which need the runner's group in
// `net.ipv4.ping_group_range`; the kernel then sets the identifier and checksum, and delivers
// only the replies to this socket's own requests.
pub struct SystemNetwork {
    interval: Duration,
}

impl SystemNetwork {
    pub fn new() -> Self {
        Self {
            interval: Duration::from_secs(1),
        }
    }
}

#[async_trait::async_trait]
impl Network for SystemNetwork {
    async fn lookup(&self, host: &Host) -> anyhow::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host.as_str(), 0))
            .await
            .with_context(|| format!("looking up {host}"))?;
        Ok(found.map(|address| address.ip()).collect())
    }

    async fn echo(&self, address: IpAddr, timeout: Duration) -> anyhow::Result<Option<Duration>> {
        let started = Instant::now();
        let round_trip = echo(address, timeout).await;
        tokio::time::sleep_until(started + self.interval).await;
        round_trip
    }
}

async fn echo(address: IpAddr, timeout: Duration) -> anyhow::Result<Option<Duration>> {
    let socket = icmp_socket(address)?;
    let started = Instant::now();
    socket
        .send_to(&request(address), SocketAddr::new(address, 0))
        .await
        .with_context(|| format!("pinging {address}"))?;
    let mut reply = [0; MAX_REPLY_BYTES];
    match tokio::time::timeout(timeout, socket.recv(&mut reply)).await {
        Ok(received) => received
            .map(|_| Some(started.elapsed()))
            .with_context(|| format!("pinging {address}")),
        Err(_timed_out) => Ok(None),
    }
}

fn icmp_socket(address: IpAddr) -> anyhow::Result<UdpSocket> {
    let (domain, protocol) = match address {
        IpAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4),
        IpAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6),
    };
    let socket = Socket::new(domain, Type::DGRAM, Some(protocol))
        .context("opening an ICMP socket; is the runner's group in net.ipv4.ping_group_range?")?;
    socket.set_nonblocking(true)?;
    Ok(UdpSocket::from_std(socket.into())?)
}

fn request(address: IpAddr) -> Vec<u8> {
    let echo_request = match address {
        IpAddr::V4(_) => 8,
        IpAddr::V6(_) => 128,
    };
    let header = [echo_request, 0, 0, 0, 0, 0, 0, 1];
    [&header[..], PAYLOAD].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network() -> SystemNetwork {
        SystemNetwork {
            interval: Duration::ZERO,
        }
    }

    fn host(text: &str) -> Host {
        Host::parse(text).unwrap()
    }

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[tokio::test]
    async fn looks_up_names_and_returns_addresses_as_they_are() {
        let found = network().lookup(&host("localhost")).await.unwrap();
        assert!(found.iter().all(IpAddr::is_loopback), "{found:?}");
        assert!(!found.is_empty());
        let found = network().lookup(&host("10.1.2.3")).await.unwrap();
        assert_eq!(found, [address("10.1.2.3")]);
    }

    #[tokio::test]
    async fn an_unknown_name_is_an_error() {
        let error = network().lookup(&host("no-such-host.invalid")).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "looking up no-such-host.invalid"
        );
    }

    #[tokio::test]
    async fn loopback_answers_over_ipv4_and_ipv6() {
        for loopback in ["127.0.0.1", "::1"] {
            let round_trip = network()
                .echo(address(loopback), Duration::from_secs(2))
                .await
                .unwrap();
            assert!(round_trip.unwrap() < Duration::from_secs(2), "{loopback}");
        }
    }

    #[tokio::test]
    async fn no_reply_within_the_timeout_is_none() {
        let documentation_only = address("192.0.2.1");
        let round_trip = network()
            .echo(documentation_only, Duration::from_millis(100))
            .await
            .unwrap();
        assert_eq!(round_trip, None);
    }

    #[tokio::test]
    async fn each_echo_takes_at_least_the_interval() {
        let network = SystemNetwork::new();
        let started = Instant::now();
        network
            .echo(address("127.0.0.1"), Duration::from_secs(2))
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_broadcast_address_is_refused() {
        let error = network()
            .echo(address("255.255.255.255"), Duration::from_secs(1))
            .await;
        assert!(error.is_err());
    }

    #[test]
    fn requests_are_echo_requests_of_their_family() {
        assert_eq!(request(address("10.0.0.1"))[..8], [8, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(request(address("::1"))[0], 128);
        assert!(request(address("::1")).ends_with(PAYLOAD));
    }
}
