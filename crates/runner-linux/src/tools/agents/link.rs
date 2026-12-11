use std::future::ready;
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use runner::hub::Hub;
use runner::peer::Deadline;
use runner::platform::link::Link;
use runner::tools::ask_agent::Peer;
use tokio_tungstenite::tungstenite::Message;

use crate::platform::timer::TokioTimer;

pub struct TokioLink(pub &'static Hub);

impl Link for TokioLink {
    fn start(&self, peer: &Peer) {
        tokio::spawn(talk(self.0, peer.clone()));
    }
}

async fn talk(hub: &'static Hub, peer: Peer) {
    match tokio_tungstenite::connect_async(peer.url.as_str()).await {
        Ok((socket, _)) => {
            let (sink, incoming) = socket.split();
            let deadline = Deadline {
                timer: &TokioTimer,
                after: Duration::from_secs(peer.deadline_seconds),
            };
            runner::peer::relay(
                hub,
                &peer.name,
                binary_sink(sink),
                frames(incoming),
                deadline,
            )
            .await;
        }
        Err(error) => hub.peer_unreachable(&peer.name, &error.to_string()).await,
    }
}

fn binary_sink<S: Sink<Message>>(sink: S) -> impl Sink<Vec<u8>, Error = S::Error> {
    sink.with(|bytes: Vec<u8>| ready(Ok(Message::binary(bytes))))
}

fn frames<E>(incoming: impl Stream<Item = Result<Message, E>>) -> impl Stream<Item = Vec<u8>> {
    incoming
        .take_while(|message| ready(matches!(message, Ok(message) if !message.is_close())))
        .filter_map(|message| ready(binary(message.ok())))
}

fn binary(message: Option<Message>) -> Option<Vec<u8>> {
    match message {
        Some(Message::Binary(bytes)) => Some(bytes.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use runner::broadcast::Receiver;
    use runner::hub::EVENT_BACKLOG;
    use runner::platform::store::MemoryStore;
    use runner::session::Session;
    use tokio::net::TcpListener;
    use ui_protocol::{ClientMsg, ClientMsgRef, Incoming, Pending, ServerMsg};

    use super::*;

    async fn hub() -> &'static Hub {
        let store = Box::new(MemoryStore::default());
        Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG)
    }

    fn peer(name: &str, url: &str) -> Peer {
        Peer {
            name: name.into(),
            url: url.into(),
            description: format!("{name} does things"),
            deadline_seconds: 5,
        }
    }

    async fn next_queued(events: &mut Receiver<'static, ServerMsg>) -> Incoming {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("no reply came")
                .unwrap();
            if let ServerMsg::Queued(Pending::Message(incoming)) = event {
                return incoming;
            }
        }
    }

    async fn unused_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}/ws", listener.local_addr().unwrap())
    }

    type PeerSocket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    async fn send(socket: &mut PeerSocket, message: ServerMsg) {
        socket
            .send(Message::binary(message.encode()))
            .await
            .unwrap();
    }

    async fn receive(socket: &mut PeerSocket) -> ClientMsg {
        loop {
            if let Message::Binary(bytes) = socket.next().await.unwrap().unwrap() {
                return match ClientMsgRef::decode(&bytes).unwrap() {
                    ClientMsgRef::UserMessage { text } => {
                        ClientMsg::UserMessage { text: text.into() }
                    }
                    ClientMsgRef::Detach => ClientMsg::Detach,
                    ClientMsgRef::Reset => ClientMsg::Reset,
                };
            }
        }
    }

    fn empty_history() -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        }
    }

    // Plays a runner that answers one request, as the real one would.
    async fn answer_one_request(listener: TcpListener) -> Vec<ClientMsg> {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        send(&mut socket, empty_history()).await;
        let reset = receive(&mut socket).await;
        socket.send(Message::text("ignored")).await.unwrap();
        send(&mut socket, empty_history()).await;
        let request = receive(&mut socket).await;
        let ClientMsg::UserMessage { text } = request.clone() else {
            panic!("expected the request, got {request:?}");
        };
        send(&mut socket, ServerMsg::TurnStarted { text }).await;
        send(
            &mut socket,
            ServerMsg::Delta {
                text: "done".into(),
            },
        )
        .await;
        send(&mut socket, ServerMsg::TurnDone).await;
        vec![reset, request]
    }

    async fn listening() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        (listener, url)
    }

    #[tokio::test]
    async fn a_request_reaches_the_peer_and_its_reply_comes_back() {
        let (listener, url) = listening().await;
        let peer_side = tokio::spawn(answer_one_request(listener));
        let hub = hub().await;
        let mut events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate("a", "do it").unwrap();
        talk(hub, peer("a", &url)).await;
        assert_eq!(
            peer_side.await.unwrap(),
            [
                ClientMsg::Reset,
                ClientMsg::UserMessage {
                    text: "do it".into()
                }
            ]
        );
        let reply = next_queued(&mut events).await;
        assert_eq!((reply.from.as_str(), reply.text.as_str()), ("a", "done"));
    }

    #[tokio::test]
    async fn a_peer_that_closes_the_connection_fails_the_request() {
        let (listener, url) = listening().await;
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.close(None).await.unwrap();
        });
        let hub = hub().await;
        let mut events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate("a", "do it").unwrap();
        talk(hub, peer("a", &url)).await;
        assert!(
            next_queued(&mut events)
                .await
                .text
                .contains("lost before it answered")
        );
    }

    #[tokio::test]
    async fn starting_the_link_returns_at_once_and_the_reply_arrives_later() {
        let hub = hub().await;
        let mut events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate("a", "do it").unwrap();
        TokioLink(hub).start(&peer("a", &unused_url().await));
        let reply = next_queued(&mut events).await;
        assert_eq!(reply.from, "a");
        assert!(reply.text.contains("could not be reached"));
    }

    #[tokio::test]
    async fn a_peer_that_cannot_be_reached_fails_the_request() {
        let hub = hub().await;
        let mut events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate("a", "do it").unwrap();
        talk(hub, peer("a", &unused_url().await)).await;
        assert!(
            next_queued(&mut events)
                .await
                .text
                .contains("could not be reached")
        );
    }
}
