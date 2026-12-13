use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::dns::DnsQueryType;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{IpAddress, IpEndpoint, Stack};
use embassy_time::{Duration, with_timeout};
use runner_embedded::time::TimeServer;
use runner_embedded::time::sntp::{PACKET_BYTES, PORT};

pub const SOCKETS: usize = 1;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const BUFFER_BYTES: usize = 128;

pub struct SntpServer {
    stack: Stack<'static>,
    host: String,
}

#[async_trait::async_trait(?Send)]
impl TimeServer for SntpServer {
    async fn exchange(&self, request: [u8; PACKET_BYTES]) -> Result<Vec<u8>, String> {
        self.stack.wait_config_up().await;
        let server = IpEndpoint::new(self.address().await?, PORT);
        let (mut receive_queue, mut send_queue) =
            ([PacketMetadata::EMPTY; 1], [PacketMetadata::EMPTY; 1]);
        let (mut received, mut sent) = (vec![0; BUFFER_BYTES], vec![0; BUFFER_BYTES]);
        let mut socket = UdpSocket::new(
            self.stack,
            &mut receive_queue,
            &mut received,
            &mut send_queue,
            &mut sent,
        );
        socket
            .bind(0)
            .map_err(|error| format!("opening a UDP socket: {error:?}"))?;
        socket
            .send_to(&request, server)
            .await
            .map_err(|error| format!("sending to {server}: {error:?}"))?;
        answer(&socket).await
    }
}

impl SntpServer {
    pub fn new(stack: Stack<'static>, host: String) -> Self {
        Self { stack, host }
    }

    async fn address(&self) -> Result<IpAddress, String> {
        let addresses = self
            .stack
            .dns_query(&self.host, DnsQueryType::A)
            .await
            .map_err(|error| format!("looking up {}: {error:?}", self.host))?;
        addresses
            .first()
            .copied()
            .ok_or_else(|| format!("{} has no address", self.host))
    }
}

async fn answer(socket: &UdpSocket<'_>) -> Result<Vec<u8>, String> {
    let mut buffer = vec![0; BUFFER_BYTES];
    let (length, _) = with_timeout(ANSWER_TIMEOUT, socket.recv_from(&mut buffer))
        .await
        .map_err(|_| String::from("no answer within 5 s"))?
        .map_err(|error| format!("receiving the answer: {error:?}"))?;
    buffer.truncate(length);
    Ok(buffer)
}
