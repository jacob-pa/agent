use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{IpEndpoint, Stack};
use embassy_time::{Duration, with_timeout};

use crate::platform::resolve::resolve;
use crate::time::TimeServer;
use crate::time::sntp::{PACKET_BYTES, PORT};

pub const SOCKETS: usize = 1;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const BUFFER_BYTES: usize = 128;

pub struct SntpServer {
    stack: Stack<'static>,
    host: String,
    answer_timeout: Duration,
}

#[async_trait::async_trait(?Send)]
impl TimeServer for SntpServer {
    async fn exchange(&self, request: [u8; PACKET_BYTES]) -> Result<Vec<u8>, String> {
        self.stack.wait_config_up().await;
        let server = IpEndpoint::new(resolve(self.stack, &self.host).await?, PORT);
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
        self.answer(&socket).await
    }
}

impl SntpServer {
    pub fn new(stack: Stack<'static>, host: String) -> Self {
        Self {
            stack,
            host,
            answer_timeout: ANSWER_TIMEOUT,
        }
    }

    async fn answer(&self, socket: &UdpSocket<'_>) -> Result<Vec<u8>, String> {
        let mut buffer = vec![0; BUFFER_BYTES];
        let seconds = self.answer_timeout.as_secs();
        let (length, _) = with_timeout(self.answer_timeout, socket.recv_from(&mut buffer))
            .await
            .map_err(|_| format!("no answer within {seconds} s"))?
            .map_err(|error| format!("receiving the answer: {error:?}"))?;
        buffer.truncate(length);
        Ok(buffer)
    }
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;
    use core::net::Ipv4Addr;

    use embassy_futures::select::{Either3, select3};

    use super::*;
    use crate::loopback::{ADDRESS, on_stack, serve_dns, serve_udp};

    const KNOWN: [(&str, Ipv4Addr); 2] = [
        ("time.lan", ADDRESS),
        ("zero.lan", Ipv4Addr::UNSPECIFIED),
    ];

    async fn exchange(host: &str, answer: Vec<u8>) -> Result<Vec<u8>, String> {
        on_stack(async |stack| {
            let server = SntpServer {
                answer_timeout: Duration::from_millis(100),
                ..SntpServer::new(stack, host.to_owned())
            };
            let time = serve_udp(stack, PORT, |_| {
                (!answer.is_empty())
                    .then(|| answer.clone())
                    .into_iter()
                    .collect()
            });
            let exchange = server.exchange([7; PACKET_BYTES]);
            let Either3::Third(answer) = select3(serve_dns(stack, &KNOWN), time, exchange).await;
            answer
        })
        .await
    }

    #[tokio::test]
    async fn returns_the_servers_answer() {
        let answer = exchange("time.lan", vec![1, 2, 3]).await;
        assert_eq!(answer, Ok(vec![1, 2, 3]));
    }

    #[tokio::test]
    async fn a_silent_server_times_out() {
        let answer = exchange("time.lan", Vec::new()).await;
        assert_eq!(answer, Err("no answer within 0 s".into()));
    }

    #[tokio::test]
    async fn a_server_that_cannot_be_looked_up_says_so() {
        let answer = exchange("nowhere.lan", vec![1]).await;
        assert_eq!(answer, Err("looking up nowhere.lan: Failed".into()));
    }

    #[tokio::test]
    async fn a_server_at_no_address_cannot_be_sent_to() {
        let answer = exchange("zero.lan", vec![1]).await;
        assert_eq!(answer, Err("sending to 0.0.0.0:123: NoRoute".into()));
    }
}
