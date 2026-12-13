//! An agent asked to do something, and the bytes a peer sends back when it does.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use runner::platform::store::MemoryStore;
use runner::session::Session;
use runner::tools::ask_agent::Peer;
use runner::{EVENT_BACKLOG, Hub, Receiver};
use ui_protocol::{Incoming, Pending, ServerMsg};

use super::frames;

const ACCEPTED: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\n\r\n";

pub fn peer(name: &str) -> Peer {
    Peer {
        name: name.into(),
        url: "ws://pi:7800/ws".into(),
        description: "d".into(),
        deadline_seconds: 60,
    }
}

pub async fn asked() -> (&'static Hub, Receiver<'static, ServerMsg>) {
    let store = Box::new(MemoryStore::default());
    let hub = Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG);
    let events = hub.lock().await.connect_client().events;
    hub.lock().await.delegate("a", "do it").unwrap();
    (hub, events)
}

pub fn queued(events: &mut Receiver<'static, ServerMsg>) -> Vec<Incoming> {
    core::iter::from_fn(|| events.try_recv())
        .filter_map(|event| match event {
            Ok(ServerMsg::Queued(Pending::Message(incoming))) => Some(incoming),
            _ => None,
        })
        .collect()
}

fn from_peer(messages: Vec<ServerMsg>) -> Vec<u8> {
    let frames = messages.into_iter().map(|message| {
        let mut frame = frames::encode(&message.encode(), [0; 4]);
        frame[1] &= 0x7f;
        frame.drain(2..6);
        frame
    });
    [ACCEPTED.to_vec()]
        .into_iter()
        .chain(frames)
        .collect::<Vec<_>>()
        .concat()
}

pub fn answering() -> Vec<u8> {
    let history = ServerMsg::History {
        entries: vec![],
        busy: false,
        queued: vec![],
    };
    from_peer(vec![
        history.clone(),
        history,
        ServerMsg::TurnStarted {
            text: "do it".into(),
        },
        ServerMsg::Delta {
            text: "done".into(),
        },
        ServerMsg::TurnDone,
    ])
}

