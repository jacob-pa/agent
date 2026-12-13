use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use anyhow::anyhow;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack};
use embassy_time::Instant;
use runner_embedded::tools::discover::{Datagram, Exchange, Multicast};

use crate::platform::timer::embassy_duration;

pub const SOCKETS: usize = 1;
const MAX_DATAGRAMS: usize = 48;
const MAX_DATAGRAM_BYTES: usize = 1500;
const RECEIVE_BUFFER: usize = 6 * 1024;
const RECEIVE_QUEUE: usize = 8;
const SEND_BUFFER: usize = 1024;

pub struct EspMulticast {
    stack: Stack<'static>,
}

impl EspMulticast {
    pub fn new(stack: Stack<'static>) -> Self {
        Self { stack }
    }
}

#[async_trait::async_trait(?Send)]
impl Multicast for EspMulticast {
    async fn exchange(&self, exchange: Exchange) -> anyhow::Result<Vec<Datagram>> {
        let (mut receive_queue, mut send_queue) = (
            [PacketMetadata::EMPTY; RECEIVE_QUEUE],
            [PacketMetadata::EMPTY; 1],
        );
        let (mut received, mut sent) = (vec![0; RECEIVE_BUFFER], vec![0; SEND_BUFFER]);
        let mut socket = UdpSocket::new(
            self.stack,
            &mut receive_queue,
            &mut received,
            &mut send_queue,
            &mut sent,
        );
        socket
            .bind(0)
            .map_err(|error| anyhow!("opening a UDP socket: {error:?}"))?;
        let group = IpEndpoint::new(
            IpAddress::Ipv4(Ipv4Address::from(exchange.group)),
            exchange.port,
        );
        socket
            .send_to(&exchange.request, group)
            .await
            .map_err(|error| anyhow!("sending to {group}: {error:?}"))?;
        Ok(collect(&socket, exchange.listen).await)
    }
}

async fn collect(socket: &UdpSocket<'_>, listen: Duration) -> Vec<Datagram> {
    let deadline = Instant::now() + embassy_duration(listen);
    let mut buffer = vec![0; MAX_DATAGRAM_BYTES];
    let mut datagrams = Vec::new();
    while datagrams.len() < MAX_DATAGRAMS {
        match embassy_time::with_deadline(deadline, socket.recv_from(&mut buffer)).await {
            Ok(Ok((length, metadata))) => {
                datagrams.push(datagram(&buffer[..length], metadata.endpoint.addr))
            }
            Ok(Err(_truncated)) => {}
            Err(_timed_out) => break,
        }
    }
    datagrams
}

fn datagram(payload: &[u8], source: IpAddress) -> Datagram {
    let IpAddress::Ipv4(source) = source;
    Datagram {
        source: source.octets(),
        payload: payload.into(),
    }
}
