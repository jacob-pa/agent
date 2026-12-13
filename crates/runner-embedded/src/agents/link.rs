use alloc::format;
use alloc::string::String;
use alloc::vec;

use embassy_net::tcp::TcpSocket;
use embassy_net::{IpEndpoint, Stack};
use embassy_time::Duration;
use runner::Hub;
use runner::tools::ask_agent::Peer;

use super::{PeerUrl, Ports, Requests, talk};
use crate::config::MAX_AGENTS;
use crate::platform::entropy::Entropy;
use crate::platform::resolve::resolve;
use crate::platform::timer::EmbassyTimer;

pub const SOCKETS: usize = MAX_AGENTS;
const TCP_BUFFER: usize = 2048;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// One agent's side of `ask_agent`: each time the agent is asked, a connection to it.
pub struct PeerLink {
    pub hub: &'static Hub,
    pub stack: Stack<'static>,
    pub requests: &'static Requests,
    pub peer: Peer,
    pub entropy: &'static dyn Entropy,
    connect_timeout: Duration,
}

impl PeerLink {
    pub fn new(
        hub: &'static Hub,
        stack: Stack<'static>,
        requests: &'static Requests,
        peer: Peer,
        entropy: &'static dyn Entropy,
    ) -> Self {
        Self {
            hub,
            stack,
            requests,
            peer,
            entropy,
            connect_timeout: CONNECT_TIMEOUT,
        }
    }

    pub async fn serve(&self) -> ! {
        loop {
            self.requests.next(&self.peer.name).await;
            self.ask().await;
        }
    }

    async fn ask(&self) {
        let url = match PeerUrl::parse(&self.peer.url) {
            Ok(url) => url,
            Err(error) => return self.unreachable(&error).await,
        };
        let (mut rx, mut tx) = (vec![0; TCP_BUFFER], vec![0; TCP_BUFFER]);
        let mut socket = TcpSocket::new(self.stack, &mut rx, &mut tx);
        if let Err(error) = self.connect(&mut socket, &url).await {
            return self.unreachable(&error).await;
        }
        let ports = Ports {
            timer: &EmbassyTimer,
            entropy: self.entropy,
        };
        talk(self.hub, &self.peer, &url, socket.split(), ports).await;
        socket.close();
        let _ = embassy_time::with_timeout(CLOSE_TIMEOUT, socket.flush()).await;
    }

    async fn connect(&self, socket: &mut TcpSocket<'_>, url: &PeerUrl) -> Result<(), String> {
        let connecting = async {
            let address = resolve(self.stack, &url.host).await?;
            let endpoint = IpEndpoint::new(address, url.port);
            let connected = socket.connect(endpoint).await;
            connected.map_err(|error| format!("connecting to {endpoint}: {error:?}"))
        };
        let seconds = self.connect_timeout.as_secs();
        embassy_time::with_timeout(self.connect_timeout, connecting)
            .await
            .unwrap_or_else(|_| Err(format!("connecting took over {seconds} seconds")))
    }

    async fn unreachable(&self, error: &str) {
        self.hub.peer_unreachable(&self.peer.name, error).await;
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;
    use core::cell::RefCell;

    use embassy_futures::select::select3;
    use runner::Receiver;
    use runner::platform::link::Link;
    use ui_protocol::{Incoming, ServerMsg};

    use super::*;
    use crate::agents::fixtures::{answering, asked, peer, queued};
    use crate::loopback::{ADDRESS, Ending, on_stack, serve_dns, serve_http};

    struct Zero;

    impl Entropy for Zero {
        fn random(&self) -> u32 {
            0
        }
    }

    const KNOWN: [(&str, core::net::Ipv4Addr); 2] = [
        ("pi", ADDRESS),
        ("silent", core::net::Ipv4Addr::new(10, 0, 0, 2)),
    ];

    /// Asks agent "a" at `url` once, with a peer on port 7800 that answers `reply`, and returns
    /// what the hub queued and what the peer was sent.
    async fn ask_at(url: &str, reply: &[u8]) -> (Vec<Incoming>, Vec<u8>) {
        let (hub, mut events) = asked().await;
        let sent = on_stack(async |stack| {
            let seen = RefCell::new(Vec::new());
            let peer = Peer {
                url: url.into(),
                ..peer("a")
            };
            let requests = runner::leak(Requests::new(core::slice::from_ref(&peer)));
            let link = PeerLink {
                connect_timeout: Duration::from_millis(100),
                ..PeerLink::new(hub, stack, requests, peer.clone(), &Zero)
            };
            requests.start(&peer);
            let peer_server = serve_http(stack, 7800, (reply, Ending::Close), &seen);
            let asking = async {
                let mut events = hub.lock().await.connect_client().events;
                let serving = link.serve();
                embassy_futures::select::select(serving, settled(&mut events)).await;
            };
            select3(serve_dns(stack, &KNOWN), peer_server, asking).await;
            seen.take()
        })
        .await;
        (queued(&mut events), sent)
    }

    async fn settled(events: &mut Receiver<'static, ServerMsg>) {
        while !matches!(events.recv().await, Ok(ServerMsg::Queued(_))) {}
    }

    fn failure(queued: &[Incoming]) -> &str {
        queued[0].text.as_str()
    }

    #[tokio::test]
    async fn asks_the_agent_over_a_websocket_and_queues_its_reply() {
        let (queued, sent) = ask_at("ws://pi:7800/ws", &answering()).await;
        assert_eq!(queued, [Incoming::from_peer("a", "done")]);
        assert!(sent.starts_with(b"GET /ws HTTP/1.1\r\nHost: pi:7800\r\n"));
    }

    #[tokio::test]
    async fn an_agent_whose_url_cannot_be_read_is_unreachable() {
        let (queued, _) = ask_at("http://pi/", b"").await;
        assert!(failure(&queued).contains("it could not be reached: "));
    }

    #[tokio::test]
    async fn an_agent_that_cannot_be_looked_up_is_unreachable() {
        let (queued, _) = ask_at("ws://nowhere:7800/ws", b"").await;
        assert!(failure(&queued).contains("looking up nowhere: Failed"));
    }

    #[tokio::test]
    async fn an_agent_that_refuses_the_connection_is_unreachable() {
        let (queued, _) = ask_at("ws://pi:7801/ws", b"").await;
        assert!(failure(&queued).contains("connecting to 10.0.0.1:7801: ConnectionReset"));
    }

    #[tokio::test]
    async fn an_agent_that_never_answers_times_out() {
        let (queued, _) = ask_at("ws://silent:7800/ws", b"").await;
        assert!(failure(&queued).contains("connecting took over 0 seconds"));
    }
}
