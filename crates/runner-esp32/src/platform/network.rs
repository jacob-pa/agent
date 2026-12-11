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
pub struct EspNetwork {
    stack: Stack<'static>,
}

impl EspNetwork {
    pub fn new(stack: Stack<'static>) -> Self {
        Self { stack }
    }
}

#[async_trait::async_trait(?Send)]
impl Network for EspNetwork {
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
