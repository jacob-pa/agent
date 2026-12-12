use alloc::format;
use alloc::vec::Vec;
use core::fmt::Debug;
use core::pin::pin;

use anyhow::anyhow;
use embassy_futures::select::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use ui_protocol::{ClientMsgRef, ServerMsg};

use crate::broadcast::{Lagged, Receiver};
use crate::hub::{Connected, Hub};

#[derive(Debug, PartialEq)]
enum Flow {
    Continue,
    Resync,
    Stop,
}

pub async fn serve<S, I>(hub: &Hub, sink: S, incoming: I)
where
    S: Sink<Vec<u8>, Error: Debug>,
    I: Stream<Item = Vec<u8>>,
{
    let connected = hub.lock().await.connect_client();
    log::info!("client connected");
    let mut connection = Connection {
        hub,
        sink: pin!(sink),
    };
    if let Err(error) = connection.relay(connected, pin!(incoming)).await {
        log::warn!("client connection failed: {error:#}");
    }
    let _ = connection.sink.close().await;
    log::info!("client disconnected");
}

struct Connection<'a, S> {
    hub: &'a Hub,
    sink: S,
}

impl<S: Sink<Vec<u8>, Error: Debug> + Unpin> Connection<'_, S> {
    async fn relay<I: Stream<Item = Vec<u8>> + Unpin>(
        &mut self,
        connected: Connected,
        mut incoming: I,
    ) -> anyhow::Result<()> {
        let Connected {
            history,
            mut events,
            client_id,
        } = connected;
        self.send(history).await?;
        loop {
            let flow = match select(events.recv(), incoming.next()).await {
                Either::First(event) => self.on_event(event).await?,
                Either::Second(frame) => self.on_frame(frame).await?,
            };
            let flow = match flow {
                Flow::Resync => self.resync(&mut events, client_id).await?,
                flow => flow,
            };
            if flow == Flow::Stop {
                return Ok(());
            }
        }
    }

    async fn on_event(&mut self, event: Result<ServerMsg, Lagged>) -> anyhow::Result<Flow> {
        match event {
            Ok(ServerMsg::Replaced) => self.on_replaced().await,
            Ok(message) => self.send(message).await.map(|()| Flow::Continue),
            Err(Lagged) => {
                log::warn!("client fell behind; resending history");
                Ok(Flow::Resync)
            }
        }
    }

    async fn on_replaced(&mut self) -> anyhow::Result<Flow> {
        self.send(ServerMsg::Replaced).await?;
        Ok(Flow::Stop)
    }

    async fn resync(
        &mut self,
        events: &mut Receiver<'static, ServerMsg>,
        client_id: u64,
    ) -> anyhow::Result<Flow> {
        let resynced = self.hub.lock().await.resync(client_id);
        let Some(fresh) = resynced else {
            return self.on_replaced().await;
        };
        *events = fresh.events;
        self.send(fresh.history).await?;
        Ok(Flow::Continue)
    }

    async fn on_frame(&mut self, frame: Option<Vec<u8>>) -> anyhow::Result<Flow> {
        match frame {
            Some(bytes) => self.on_client_message(&bytes).await,
            None => Ok(Flow::Stop),
        }
    }

    async fn on_client_message(&mut self, bytes: &[u8]) -> anyhow::Result<Flow> {
        match ClientMsgRef::decode(bytes) {
            Ok(ClientMsgRef::UserMessage { text }) => self.submit(text).await,
            Ok(ClientMsgRef::Detach) => self.detach().await,
            Ok(ClientMsgRef::Reset) => self.reset().await,
            Err(error) => {
                log::warn!("bad client message: {error}");
                Ok(Flow::Continue)
            }
        }
    }

    async fn submit(&mut self, text: &str) -> anyhow::Result<Flow> {
        if let Err(error) = self.hub.submit(text).await {
            let message = format!("{error:#}");
            self.send(ServerMsg::Refused { message }).await?;
        }
        Ok(Flow::Continue)
    }

    // A reset that goes ahead is answered by the empty history it broadcasts, and one that waits by `Queued`.
    async fn reset(&mut self) -> anyhow::Result<Flow> {
        if let Err(error) = self.hub.reset().await {
            let message = format!("{error:#}");
            self.send(ServerMsg::Refused { message }).await?;
        }
        Ok(Flow::Continue)
    }

    async fn detach(&mut self) -> anyhow::Result<Flow> {
        log::info!("client detached; the runner stops once the agent is idle");
        self.hub.detach().await;
        Ok(Flow::Stop)
    }

    async fn send(&mut self, message: ServerMsg) -> anyhow::Result<()> {
        self.sink
            .send(message.encode())
            .await
            .map_err(|error| anyhow!("sending to the client: {error:?}"))
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use ui_protocol::{ClientMsg, Pending};

    use super::*;
    use crate::hub::{EVENT_BACKLOG, test_hub};
    use crate::platform::store::StoreSpy;

    fn user_message(text: &str) -> Vec<u8> {
        ClientMsg::UserMessage { text: text.into() }.encode()
    }

    fn detach() -> Vec<u8> {
        ClientMsg::Detach.encode()
    }

    fn malformed() -> Vec<u8> {
        vec![0xff]
    }

    fn sent(messages: Vec<Vec<u8>>) -> Vec<ServerMsg> {
        messages
            .iter()
            .map(|message| ServerMsg::decode(message).unwrap())
            .collect()
    }

    async fn serve_with(hub: &Hub, incoming: Vec<Vec<u8>>) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        serve(hub, &mut out, futures_util::stream::iter(incoming)).await;
        sent(out)
    }

    fn recording_sink() -> (
        impl Sink<Vec<u8>, Error = Infallible>,
        tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let sink = futures_util::sink::unfold(sender, |sender, message| async move {
            let _ = sender.send(message);
            Ok::<_, Infallible>(sender)
        });
        (sink, receiver)
    }

    fn saving_ok(store: &StoreSpy) {
        store.append.returns.set_fn(|_| Ok(()));
    }

    #[tokio::test]
    async fn sends_history_first() {
        let (hub, _) = test_hub(vec![]);
        assert_eq!(
            serve_with(hub, vec![]).await,
            [ServerMsg::History {
                entries: vec![],
                busy: false,
                queued: vec![],
            }]
        );
    }

    #[tokio::test]
    async fn user_message_starts_turn() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let sent = serve_with(hub, vec![user_message("hi")]).await;
        assert_eq!(sent[1], ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(hub.lock().await.messages().len(), 1);
    }

    #[tokio::test]
    async fn message_while_busy_is_queued() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let sent = serve_with(hub, vec![user_message("one"), user_message("two")]).await;
        assert_eq!(sent[2], ServerMsg::Queued(Pending::user("two")));
    }

    #[tokio::test]
    async fn refused_message_is_answered_with_the_reason() {
        let (hub, _) = test_hub(vec![]);
        hub.detach().await;
        let sent = serve_with(hub, vec![user_message("late")]).await;
        assert_eq!(
            sent[1],
            ServerMsg::Refused {
                message: "The runner is finishing its last turn and will then stop.".into()
            }
        );
    }

    fn reset() -> Vec<u8> {
        ClientMsg::Reset.encode()
    }

    #[tokio::test]
    async fn reset_clears_the_conversation_and_sends_the_empty_history() {
        let (hub, store) = test_hub(vec![llm::conversation::Message::user_text("old")]);
        store.clear.returns.set([Ok(())]);
        let sent = serve_with(hub, vec![reset()]).await;
        assert_eq!(
            sent[1],
            ServerMsg::History {
                entries: vec![],
                busy: false,
                queued: vec![],
            }
        );
        assert!(hub.lock().await.messages().is_empty());
    }

    #[tokio::test]
    async fn reset_while_busy_is_queued() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let sent = serve_with(hub, vec![user_message("hi"), reset()]).await;
        assert_eq!(sent[2], ServerMsg::Queued(Pending::Reset));
    }

    #[tokio::test]
    async fn reset_once_detached_is_refused_with_the_reason() {
        let (hub, _) = test_hub(vec![]);
        hub.detach().await;
        let sent = serve_with(hub, vec![reset()]).await;
        assert_eq!(
            sent[1],
            ServerMsg::Refused {
                message: "The runner is finishing its last turn and will then stop.".into()
            }
        );
    }

    #[tokio::test]
    async fn reset_that_cannot_clear_the_session_is_refused() {
        let (hub, store) = test_hub(vec![]);
        store.clear.returns.set([Err(anyhow!("read-only"))]);
        let sent = serve_with(hub, vec![reset()]).await;
        assert_eq!(
            sent[1],
            ServerMsg::Refused {
                message: "clearing session: read-only".into()
            }
        );
    }

    #[tokio::test]
    async fn malformed_messages_are_ignored() {
        let (hub, _) = test_hub(vec![]);
        let incoming = vec![malformed()];
        assert_eq!(serve_with(hub, incoming).await.len(), 1);
    }

    #[tokio::test]
    async fn broadcast_events_are_relayed() {
        let (hub, _) = test_hub(vec![]);
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(serve(hub, sink, futures_util::stream::pending()));
        received.recv().await.unwrap();
        hub.lock().await.notice("hello".into());
        assert_eq!(
            sent(vec![received.recv().await.unwrap()]),
            [ServerMsg::Notice {
                text: "hello".into()
            }]
        );
        task.abort();
    }

    #[tokio::test]
    async fn replaced_connection_is_told_and_closed() {
        let (hub, _) = test_hub(vec![]);
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(serve(hub, sink, futures_util::stream::pending()));
        received.recv().await.unwrap();
        let _second = hub.lock().await.connect_client();
        task.await.unwrap();
        assert_eq!(
            sent(vec![received.recv().await.unwrap()]),
            [ServerMsg::Replaced]
        );
    }

    async fn relay_after_lagging(hub: &'static Hub, connected: Connected) -> Vec<ServerMsg> {
        for _ in 0..=EVENT_BACKLOG {
            hub.lock().await.notice("n".into());
        }
        let mut out = Vec::new();
        let mut connection = Connection {
            hub,
            sink: &mut out,
        };
        connection
            .relay(connected, futures_util::stream::iter(Vec::new()))
            .await
            .unwrap();
        sent(out)
    }

    #[tokio::test]
    async fn lagging_client_is_sent_fresh_history() {
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        let idle_history = ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        };
        assert_eq!(
            relay_after_lagging(hub, connected).await,
            [idle_history.clone(), idle_history]
        );
    }

    #[tokio::test]
    async fn lagging_client_replaced_meanwhile_is_told_so() {
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        let _second = hub.lock().await.connect_client();
        let sent = relay_after_lagging(hub, connected).await;
        assert_eq!(sent.last(), Some(&ServerMsg::Replaced));
    }

    #[tokio::test]
    async fn detach_stops_reading_and_detaches_the_hub() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        serve_with(hub, vec![detach(), user_message("ignored")]).await;
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(
            hub.next_work().await,
            crate::hub::Work::Stop(crate::shutdown::Ending::Detached)
        );
    }

    #[tokio::test]
    async fn message_then_detach_runs_the_turn_before_stopping() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        serve_with(hub, vec![user_message("hi"), detach()]).await;
        assert_eq!(hub.lock().await.messages().len(), 1);
        assert_eq!(hub.next_work().await, crate::hub::Work::Turn);
    }

    fn sink_failing_after(successes: usize) -> impl Sink<Vec<u8>, Error = &'static str> + Unpin {
        Box::pin(futures_util::sink::unfold(
            successes,
            |left, _: Vec<u8>| async move {
                match left {
                    0 => Err("gone"),
                    left => Ok(left - 1),
                }
            },
        ))
    }

    async fn relay_into(
        sink: impl Sink<Vec<u8>, Error = &'static str> + Unpin,
        hub: &'static Hub,
        connected: Connected,
        incoming: Vec<Vec<u8>>,
    ) -> anyhow::Result<()> {
        let mut connection = Connection { hub, sink };
        connection
            .relay(connected, futures_util::stream::iter(incoming))
            .await
    }

    #[tokio::test]
    async fn connection_is_logged() {
        crate::test_log::capture();
        let (hub, _) = test_hub(vec![]);
        serve_with(hub, vec![malformed()]).await;
        let records = crate::test_log::records();
        assert_eq!(records[0], "INFO client connected");
        assert!(records[1].starts_with("WARN bad client message: "));
        assert_eq!(records[2], "INFO client disconnected");
    }

    #[tokio::test]
    async fn detach_is_logged() {
        crate::test_log::capture();
        let (hub, _) = test_hub(vec![]);
        serve_with(hub, vec![detach()]).await;
        assert!(crate::test_log::logged(
            "INFO client detached; the runner stops once the agent is idle"
        ));
    }

    #[tokio::test]
    async fn lagging_is_logged() {
        crate::test_log::capture();
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        relay_after_lagging(hub, connected).await;
        assert!(crate::test_log::logged(
            "WARN client fell behind; resending history"
        ));
    }

    #[tokio::test]
    async fn failing_sink_is_logged() {
        crate::test_log::capture();
        let (hub, _) = test_hub(vec![]);
        serve(hub, sink_failing_after(0), futures_util::stream::pending()).await;
        assert!(crate::test_log::logged(
            "WARN client connection failed: sending to the client: \"gone\""
        ));
    }

    #[tokio::test]
    async fn failing_to_relay_an_event_ends_the_relay() {
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        hub.lock().await.notice("n".into());
        assert!(
            relay_into(sink_failing_after(1), hub, connected, vec![])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn failing_to_report_a_refusal_ends_the_relay() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let connected = hub.lock().await.connect_client();
        let incoming = vec![user_message("one"), user_message("two")];
        assert!(
            relay_into(sink_failing_after(1), hub, connected, incoming)
                .await
                .is_err()
        );
    }

    async fn lag(hub: &'static Hub) {
        for _ in 0..=EVENT_BACKLOG {
            hub.lock().await.notice("n".into());
        }
    }

    #[tokio::test]
    async fn failing_to_resend_history_ends_the_relay() {
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        lag(hub).await;
        assert!(
            relay_into(sink_failing_after(1), hub, connected, vec![])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn failing_to_say_the_client_was_replaced_ends_the_relay() {
        let (hub, _) = test_hub(vec![]);
        let connected = hub.lock().await.connect_client();
        let _second = hub.lock().await.connect_client();
        assert!(
            relay_into(sink_failing_after(1), hub, connected, vec![])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn failing_sink_ends_the_connection() {
        let (hub, _) = test_hub(vec![]);
        let failing =
            futures_util::sink::unfold((), |(), _: Vec<u8>| async { Err::<(), _>("gone") });
        serve(hub, failing, futures_util::stream::pending()).await;
    }
}
