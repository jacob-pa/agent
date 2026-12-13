//! `runner::tools::ask_agent` on the chip. The firmware runs one task per agent, which waits on
//! [`Requests`] for that agent to be asked, opens a TCP connection and hands it to [`talk`].

#[cfg(test)]
mod fixtures;
mod frames;
mod handshake;
mod link;
mod url;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use core::time::Duration;

use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embedded_io_async::{Read, Write};
use llm::platform::timer::Timer;
use runner::Hub;
use runner::peer::Deadline;
use runner::platform::link::Link;
use runner::tools::ask_agent::Peer;

use crate::platform::entropy::Entropy;

pub use link::{PeerLink, SOCKETS as LINK_SOCKETS};
pub use url::PeerUrl;

const UPGRADE_SECONDS: u64 = 10;

pub struct Ports<'a> {
    pub timer: &'a dyn Timer,
    pub entropy: &'a dyn Entropy,
}

pub async fn talk<R: Read, W: Write>(
    hub: &Hub,
    peer: &Peer,
    url: &PeerUrl,
    (mut reader, mut writer): (R, W),
    ports: Ports<'_>,
) {
    let key = websocket_key(ports.entropy);
    let upgraded = handshake::upgrade(&mut reader, &mut writer, url, key);
    let reason = match select(upgraded, ports.timer.sleep(upgrade_time())).await {
        Either::First(Ok(())) => return relay(hub, peer, (reader, writer), ports).await,
        Either::First(Err(error)) => format!("{error:#}"),
        Either::Second(()) => "it did not take the WebSocket upgrade in time".into(),
    };
    hub.peer_unreachable(&peer.name, &reason).await;
}

async fn relay<R: Read, W: Write>(
    hub: &Hub,
    peer: &Peer,
    (reader, writer): (R, W),
    ports: Ports<'_>,
) {
    let deadline = Deadline {
        timer: ports.timer,
        after: Duration::from_secs(peer.deadline_seconds),
    };
    let sink = frames::sink(writer, ports.entropy);
    runner::peer::relay(hub, &peer.name, sink, frames::stream(reader), deadline).await;
}

fn upgrade_time() -> Duration {
    Duration::from_secs(UPGRADE_SECONDS)
}

fn websocket_key(entropy: &dyn Entropy) -> [u8; 16] {
    let mut key = [0; 16];
    key.chunks_mut(4)
        .for_each(|chunk| chunk.copy_from_slice(&entropy.random().to_be_bytes()));
    key
}

/// The [`Link`] of the chip: asking an agent wakes the task that talks to it.
pub struct Requests {
    asked: BTreeMap<String, Signal<CriticalSectionRawMutex, ()>>,
}

impl Requests {
    pub fn new(peers: &[Peer]) -> Self {
        let asked = peers.iter().map(|peer| (peer.name.clone(), Signal::new()));
        Self {
            asked: asked.collect(),
        }
    }

    pub async fn next(&self, peer: &str) {
        match self.asked.get(peer) {
            Some(asked) => asked.wait().await,
            None => core::future::pending().await,
        }
    }
}

impl Link for &'static Requests {
    fn start(&self, peer: &Peer) {
        if let Some(asked) = self.asked.get(&peer.name) {
            asked.signal(());
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;
    use core::cell::Cell;

    use ui_protocol::Incoming;

    use super::fixtures::{answering, asked, peer, queued};
    use super::*;

    struct Counting(Cell<u32>);

    impl Entropy for Counting {
        fn random(&self) -> u32 {
            self.0.set(self.0.get() + 1);
            self.0.get()
        }
    }

    struct NeverDue;

    #[async_trait::async_trait(?Send)]
    impl Timer for NeverDue {
        async fn sleep(&self, _: Duration) {
            core::future::pending::<()>().await;
        }
    }

    struct DueAtOnce;

    #[async_trait::async_trait(?Send)]
    impl Timer for DueAtOnce {
        async fn sleep(&self, _: Duration) {}
    }

    struct Hangs;

    impl embedded_io_async::ErrorType for Hangs {
        type Error = core::convert::Infallible;
    }

    impl Read for Hangs {
        async fn read(&mut self, _: &mut [u8]) -> Result<usize, Self::Error> {
            core::future::pending().await
        }
    }

    async fn talk_with(hub: &Hub, incoming: &[u8], timer: &dyn Timer) -> Vec<u8> {
        let mut sent = Vec::new();
        let entropy = Counting(Cell::new(0));
        let ports = Ports {
            timer,
            entropy: &entropy,
        };
        let url = PeerUrl::parse(&peer("a").url).unwrap();
        talk(hub, &peer("a"), &url, (incoming, &mut sent), ports).await;
        sent
    }

    #[tokio::test]
    async fn the_request_is_relayed_over_the_websocket_and_the_reply_queued() {
        let (hub, mut events) = asked().await;
        let sent = talk_with(hub, &answering(), &NeverDue).await;
        let upgrade = String::from_utf8_lossy(&sent);
        assert!(upgrade.starts_with("GET /ws HTTP/1.1\r\nHost: pi:7800\r\n"));
        assert!(upgrade.contains("Sec-WebSocket-Key: AAAAAQAAAAIAAAADAAAABA==\r\n"));
        let replies = queued(&mut events);
        assert_eq!(replies, [Incoming::from_peer("a", "done")]);
    }

    #[tokio::test]
    async fn a_refused_upgrade_fails_the_request_as_unreachable() {
        let (hub, mut events) = asked().await;
        talk_with(hub, b"HTTP/1.1 404 Not Found\r\n\r\n", &NeverDue).await;
        let reply = &queued(&mut events)[0];
        assert_eq!(
            reply.text,
            "[Your request failed: it could not be reached: it answered the WebSocket upgrade with HTTP 404.]"
        );
    }

    #[tokio::test]
    async fn an_upgrade_left_unanswered_fails_in_time() {
        let (hub, mut events) = asked().await;
        let entropy = Counting(Cell::new(0));
        let ports = Ports {
            timer: &DueAtOnce,
            entropy: &entropy,
        };
        let url = PeerUrl::parse(&peer("a").url).unwrap();
        talk(hub, &peer("a"), &url, (Hangs, Vec::new()), ports).await;
        assert!(
            queued(&mut events)[0]
                .text
                .contains("it did not take the WebSocket upgrade in time")
        );
    }

    #[tokio::test]
    async fn asking_an_agent_wakes_only_its_task() {
        let requests: &'static Requests = runner::leak(Requests::new(&[peer("a"), peer("b")]));
        requests.start(&peer("b"));
        requests.next("b").await;
        assert!(!requests.asked["a"].signaled());
    }

    #[tokio::test]
    async fn an_agent_with_no_task_is_ignored() {
        let requests: &'static Requests = runner::leak(Requests::new(&[peer("a")]));
        requests.start(&peer("z"));
        assert!(!requests.asked["a"].signaled());
        let waited = select(requests.next("z"), core::future::ready(())).await;
        assert!(matches!(waited, Either::Second(())));
    }
}
