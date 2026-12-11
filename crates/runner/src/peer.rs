use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Debug;
use core::pin::pin;
use core::time::Duration;

use anyhow::anyhow;
use embassy_futures::select::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use ui_protocol::ServerMsg;
use ui_protocol::delegations::Answer;

use crate::hub::Hub;
use llm::platform::timer::Timer;

pub struct Deadline<'a> {
    pub timer: &'a dyn Timer,
    pub after: Duration,
}

// Relays one request to a peer: whatever happens, the agent ends up with a reply, if only a failure.
pub async fn relay<S, I>(hub: &Hub, peer: &str, sink: S, incoming: I, deadline: Deadline<'_>)
where
    S: Sink<Vec<u8>, Error: Debug>,
    I: Stream<Item = Vec<u8>>,
{
    let mut sink = pin!(sink);
    let incoming = pin!(incoming);
    let exchanged = exchange(hub, peer, &mut sink, incoming);
    match select(exchanged, deadline.timer.sleep(deadline.after)).await {
        Either::First(Ok(())) => hub.peer_lost(peer).await,
        Either::First(Err(error)) => {
            log::warn!("talking to agent {peer} failed: {error:#}");
            hub.peer_lost(peer).await;
        }
        Either::Second(()) => hub.peer_expired(peer).await,
    }
    let _ = sink.close().await;
}

// Returns once the peer has answered, or has hung up without answering.
async fn exchange<S, I>(hub: &Hub, peer: &str, sink: &mut S, mut incoming: I) -> anyhow::Result<()>
where
    S: Sink<Vec<u8>, Error: Debug> + Unpin,
    I: Stream<Item = Vec<u8>> + Unpin,
{
    while let Some(frame) = incoming.next().await {
        let message = ServerMsg::decode(&frame)?;
        for answer in hub.peer_message(peer, &message).await {
            let sent = sink.send(answer.encode()).await;
            sent.map_err(|error| anyhow!("sending to agent {peer}: {error:?}"))?;
        }
        if !hub.lock().await.is_delegated(peer) {
            return Ok(());
        }
    }
    Ok(())
}

pub fn reply_text(answer: Answer) -> String {
    match answer {
        Answer::Replied { text, errors } => with_errors(text, &errors),
        Answer::Failed(reason) => format!("[Your request failed: {reason}.]"),
    }
}

fn with_errors(text: String, errors: &[String]) -> String {
    let text = if text.is_empty() {
        String::from("[It replied with no text.]")
    } else {
        text
    };
    errors.iter().fold(text, |text, error| {
        format!("{text}\n\n[An error was reported: {error}]")
    })
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use std::convert::Infallible;

    use ui_protocol::{ClientMsg, Incoming, Pending, Role};

    use super::*;
    use crate::broadcast::Receiver;
    use crate::hub::{drain, test_hub};
    use llm::conversation::Message;

    const PEER: &str = "helper";

    fn frames(messages: Vec<ServerMsg>) -> Vec<Vec<u8>> {
        messages.into_iter().map(ServerMsg::encode).collect()
    }

    fn history(entries: Vec<ui_protocol::Entry>) -> ServerMsg {
        ServerMsg::History {
            entries,
            busy: false,
            queued: vec![],
        }
    }

    fn answering_peer() -> Vec<ServerMsg> {
        vec![
            history(vec![ui_protocol::Entry {
                role: Role::User,
                blocks: vec![ui_protocol::Block::text("old")],
                from: String::new(),
            }]),
            history(vec![]),
            ServerMsg::TurnStarted {
                text: "do it".into(),
            },
            ServerMsg::Delta {
                text: "done".into(),
            },
            ServerMsg::TurnDone,
            ServerMsg::Notice {
                text: "never read".into(),
            },
        ]
    }

    fn sent(frames: &[Vec<u8>]) -> Vec<ClientMsg> {
        frames
            .iter()
            .map(
                |frame| match ui_protocol::ClientMsgRef::decode(frame).unwrap() {
                    ui_protocol::ClientMsgRef::UserMessage { text } => {
                        ClientMsg::UserMessage { text: text.into() }
                    }
                    ui_protocol::ClientMsgRef::Detach => ClientMsg::Detach,
                    ui_protocol::ClientMsgRef::Reset => ClientMsg::Reset,
                },
            )
            .collect()
    }

    struct NeverDue;

    #[async_trait::async_trait]
    impl Timer for NeverDue {
        async fn sleep(&self, _: Duration) {
            core::future::pending::<()>().await;
        }
    }

    #[derive(Default)]
    struct DueAtOnce {
        asked_for: std::sync::Mutex<Vec<Duration>>,
    }

    #[async_trait::async_trait]
    impl Timer for DueAtOnce {
        async fn sleep(&self, duration: Duration) {
            self.asked_for.lock().unwrap().push(duration);
        }
    }

    async fn relay_with(hub: &'static Hub, incoming: Vec<ServerMsg>) -> Vec<ClientMsg> {
        let mut out = Vec::new();
        let sink = (&mut out).sink_map_err(|never: Infallible| match never {});
        let incoming = futures_util::stream::iter(frames(incoming));
        relay(hub, PEER, sink, incoming, never_due()).await;
        sent(&out)
    }

    fn never_due() -> Deadline<'static> {
        Deadline {
            timer: &NeverDue,
            after: Duration::from_secs(60),
        }
    }

    async fn delegated() -> (&'static Hub, Receiver<'static, ServerMsg>) {
        let (hub, store) = test_hub(vec![]);
        store.append.returns.set_fn(|_| Ok(()));
        let events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate(PEER, "do it").unwrap();
        (hub, events)
    }

    fn queued_reply(text: &str) -> ServerMsg {
        ServerMsg::Queued(Pending::Message(Incoming::from_peer(PEER, text)))
    }

    #[tokio::test]
    async fn a_request_is_relayed_and_its_reply_queued_for_the_agent() {
        let (hub, mut events) = delegated().await;
        let sent = relay_with(hub, answering_peer()).await;
        assert_eq!(
            sent,
            [
                ClientMsg::Reset,
                ClientMsg::UserMessage {
                    text: "do it".into()
                }
            ]
        );
        assert_eq!(drain(&mut events), [queued_reply("done")]);
        assert!(!hub.lock().await.is_delegated(PEER));
    }

    #[tokio::test]
    async fn a_peer_that_hangs_up_before_answering_fails_the_request() {
        let (hub, mut events) = delegated().await;
        relay_with(hub, vec![history(vec![])]).await;
        assert_eq!(
            drain(&mut events),
            [queued_reply(
                "[Your request failed: the connection to it was lost before it answered.]"
            )]
        );
    }

    #[tokio::test]
    async fn a_peer_past_its_deadline_fails_the_request() {
        let (hub, mut events) = delegated().await;
        let incoming = futures_util::stream::pending::<Vec<u8>>();
        let timer = DueAtOnce::default();
        let deadline = Deadline {
            timer: &timer,
            after: Duration::from_secs(60),
        };
        relay(hub, PEER, futures_util::sink::drain(), incoming, deadline).await;
        assert_eq!(*timer.asked_for.lock().unwrap(), [Duration::from_secs(60)]);
        assert_eq!(
            drain(&mut events),
            [queued_reply(
                "[Your request failed: it did not answer in time.]"
            )]
        );
    }

    #[tokio::test]
    async fn a_malformed_message_from_the_peer_fails_the_request() {
        let (hub, mut events) = delegated().await;
        let incoming = futures_util::stream::iter([vec![0xff]]);
        relay(
            hub,
            PEER,
            futures_util::sink::drain(),
            incoming,
            never_due(),
        )
        .await;
        assert!(
            matches!(&drain(&mut events)[..], [ServerMsg::Queued(Pending::Message(reply))] if reply.text.contains("lost"))
        );
    }

    #[tokio::test]
    async fn a_peer_that_cannot_be_sent_to_fails_the_request() {
        let (hub, mut events) = delegated().await;
        let broken =
            futures_util::sink::unfold((), |(), _: Vec<u8>| async { Err::<(), &str>("closed") });
        let incoming = futures_util::stream::iter(frames(answering_peer()));
        relay(hub, PEER, broken, incoming, never_due()).await;
        assert!(
            matches!(&drain(&mut events)[..], [ServerMsg::Queued(Pending::Message(reply))] if reply.text.contains("lost"))
        );
    }

    #[tokio::test]
    async fn the_reply_joins_the_conversation_marked_with_its_sender() {
        let (hub, _) = delegated().await;
        relay_with(hub, answering_peer()).await;
        hub.lock().await.insert_queued().await.ok();
        assert_eq!(
            hub.lock().await.messages(),
            [Message::from_peer(PEER, "done")]
        );
    }

    #[test]
    fn a_reply_reads_as_its_text() {
        let answer = Answer::Replied {
            text: "done".into(),
            errors: vec![],
        };
        assert_eq!(reply_text(answer), "done");
    }

    #[test]
    fn a_reply_with_errors_lists_them_after_its_text() {
        let answer = Answer::Replied {
            text: "part".into(),
            errors: vec!["a".into(), "b".into()],
        };
        assert_eq!(
            reply_text(answer),
            "part\n\n[An error was reported: a]\n\n[An error was reported: b]"
        );
    }

    #[test]
    fn an_empty_reply_says_so() {
        let answer = Answer::Replied {
            text: String::new(),
            errors: vec![],
        };
        assert_eq!(reply_text(answer), "[It replied with no text.]");
    }

    #[test]
    fn a_failure_says_why() {
        let answer = Answer::Failed("it was busy".into());
        assert_eq!(reply_text(answer), "[Your request failed: it was busy.]");
    }
}
