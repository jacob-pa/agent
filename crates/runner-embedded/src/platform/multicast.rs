use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use anyhow::anyhow;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack};
use embassy_time::Instant;

use crate::platform::timer::embassy_duration;
use crate::tools::discover::{Datagram, Exchange, Multicast};

pub const SOCKETS: usize = 1;
const MAX_DATAGRAMS: usize = 48;
const MAX_DATAGRAM_BYTES: usize = 1500;
const RECEIVE_BUFFER: usize = 6 * 1024;
const RECEIVE_QUEUE: usize = 8;
const SEND_BUFFER: usize = 1024;

pub struct EmbassyMulticast {
    stack: Stack<'static>,
}

impl EmbassyMulticast {
    pub fn new(stack: Stack<'static>) -> Self {
        Self { stack }
    }
}

#[async_trait::async_trait(?Send)]
impl Multicast for EmbassyMulticast {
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

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use embassy_futures::select::{Either, select};

    use super::*;
    use crate::loopback::{ADDRESS, on_stack, serve_udp};

    const PORT: u16 = 1900;

    // The loopback stack has no multicast, so the tests address the "group" to themselves.
    fn exchange(group: [u8; 4]) -> Exchange {
        Exchange {
            group,
            port: PORT,
            request: b"M-SEARCH".to_vec(),
            listen: Duration::from_millis(100),
        }
    }

    async fn run(
        group: [u8; 4],
        replies: impl Fn(&[u8]) -> Vec<Vec<u8>>,
    ) -> anyhow::Result<Vec<Datagram>> {
        on_stack(async |stack| {
            let lan = EmbassyMulticast::new(stack);
            let found = select(
                serve_udp(stack, PORT, replies),
                lan.exchange(exchange(group)),
            );
            let Either::Second(found) = found.await;
            found
        })
        .await
    }

    #[tokio::test]
    async fn collects_every_answer_heard_while_listening() {
        let found = run(ADDRESS.octets(), |request| {
            vec![request.to_vec(), b"second".to_vec()]
        })
        .await
        .unwrap();
        let payloads: Vec<&[u8]> = found.iter().map(|d| d.payload.as_slice()).collect();
        assert_eq!(payloads, [b"M-SEARCH".as_slice(), b"second"]);
        assert!(found.iter().all(|d| d.source == ADDRESS.octets()));
    }

    #[tokio::test]
    async fn skips_an_answer_too_big_for_its_buffer() {
        let found = run(ADDRESS.octets(), |_| {
            vec![vec![0; MAX_DATAGRAM_BYTES + 1], b"fits".to_vec()]
        })
        .await
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].payload, b"fits");
    }

    #[tokio::test]
    async fn stops_listening_once_it_holds_as_many_as_it_keeps() {
        let found = run(ADDRESS.octets(), |_| {
            vec![b"me".to_vec(); MAX_DATAGRAMS + 4]
        })
        .await
        .unwrap();
        assert_eq!(found.len(), MAX_DATAGRAMS);
    }

    #[tokio::test]
    async fn hears_nothing_when_nobody_answers() {
        let found = run(ADDRESS.octets(), |_| Vec::new()).await.unwrap();
        assert!(found.is_empty());
    }

    #[tokio::test]
    async fn a_group_that_is_no_address_cannot_be_sent_to() {
        let error = run([0, 0, 0, 0], |_| Vec::new()).await.unwrap_err();
        assert_eq!(error.to_string(), "sending to 0.0.0.0:1900: NoRoute");
    }
}
