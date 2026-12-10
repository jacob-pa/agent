use alloc::format;
use alloc::string::String;
use core::fmt::Debug;
use core::pin::pin;

use anyhow::{Context, anyhow};
use embassy_futures::select::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};

use crate::broadcast::{Lagged, Receiver};
use crate::hub::{Connected, Event, Hub};

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Text(String),
    Other,
}

#[derive(Debug, PartialEq)]
enum Flow {
    Continue,
    Resync,
    Stop,
}

#[derive(Debug, PartialEq)]
enum Incoming {
    UserMessage(String),
    Detach,
    Ignored,
    Closed,
}

pub async fn serve<S, I>(hub: &Hub, sink: S, incoming: I)
where
    S: Sink<String, Error: Debug>,
    I: Stream<Item = Frame>,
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

impl<S: Sink<String, Error: Debug> + Unpin> Connection<'_, S> {
    async fn relay<I: Stream<Item = Frame> + Unpin>(
        &mut self,
        connected: Connected,
        mut incoming: I,
    ) -> anyhow::Result<()> {
        let Connected {
            history,
            mut events,
            client_id,
        } = connected;
        self.send(&history).await?;
        loop {
            let flow = match select(events.recv(), incoming.next()).await {
                Either::First(event) => self.on_event(event).await?,
                Either::Second(frame) => self.on_incoming(parse_incoming(frame)).await?,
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

    async fn on_event(&mut self, event: Result<Event, Lagged>) -> anyhow::Result<Flow> {
        match event {
            Ok(Event::Server(message)) => self.send(&message).await.map(|()| Flow::Continue),
            Ok(Event::ClientReplaced) => self.on_replaced().await,
            Err(Lagged) => {
                log::warn!("client fell behind; resending history");
                Ok(Flow::Resync)
            }
        }
    }

    async fn on_replaced(&mut self) -> anyhow::Result<Flow> {
        self.send(&ServerMsg::Replaced).await?;
        Ok(Flow::Stop)
    }

    async fn resync(
        &mut self,
        events: &mut Receiver<'static, Event>,
        client_id: u64,
    ) -> anyhow::Result<Flow> {
        let resynced = self.hub.lock().await.resync(client_id);
        let Ok((history, fresh)) = resynced else {
            return self.on_replaced().await;
        };
        *events = fresh;
        self.send(&history).await?;
        Ok(Flow::Continue)
    }

    async fn on_incoming(&mut self, incoming: Incoming) -> anyhow::Result<Flow> {
        match incoming {
            Incoming::UserMessage(text) => self.submit(&text).await,
            Incoming::Detach => self.detach().await,
            Incoming::Ignored => Ok(Flow::Continue),
            Incoming::Closed => Ok(Flow::Stop),
        }
    }

    async fn submit(&mut self, text: &str) -> anyhow::Result<Flow> {
        if let Err(error) = self.hub.submit(text).await {
            let message = format!("{error:#}");
            self.send(&ServerMsg::Error { message }).await?;
        }
        Ok(Flow::Continue)
    }

    async fn detach(&mut self) -> anyhow::Result<Flow> {
        log::info!("client detached; the runner stops once the agent is idle");
        self.hub.detach().await;
        Ok(Flow::Stop)
    }

    async fn send(&mut self, message: &ServerMsg) -> anyhow::Result<()> {
        let json = serde_json::to_string(message).context("encoding a message for the client")?;
        self.sink
            .send(json)
            .await
            .map_err(|error| anyhow!("sending to the client: {error:?}"))
    }
}

fn parse_incoming(frame: Option<Frame>) -> Incoming {
    match frame {
        Some(Frame::Text(text)) => parse_client_message(&text),
        Some(Frame::Other) => Incoming::Ignored,
        None => Incoming::Closed,
    }
}

fn parse_client_message(text: &str) -> Incoming {
    match serde_json::from_str::<ClientMsg>(text) {
        Ok(ClientMsg::UserMessage { text }) => Incoming::UserMessage(text),
        Ok(ClientMsg::Detach) => Incoming::Detach,
        Err(error) => {
            log::warn!("bad client message: {error}");
            Incoming::Ignored
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use serde_json::json;

    use super::*;
    use crate::hub::{EVENT_BACKLOG, test_hub};
    use crate::platform::store::StoreSpy;

    fn text(value: serde_json::Value) -> Frame {
        Frame::Text(value.to_string())
    }

    fn user_message(text: &str) -> Frame {
        self::text(json!({"type": "user_message", "text": text}))
    }

    fn sent(messages: Vec<String>) -> Vec<ServerMsg> {
        messages
            .iter()
            .map(|message| serde_json::from_str(message).unwrap())
            .collect()
    }

    async fn serve_with(hub: &Hub, incoming: Vec<Frame>) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        serve(hub, &mut out, futures_util::stream::iter(incoming)).await;
        sent(out)
    }

    fn recording_sink() -> (
        impl Sink<String, Error = Infallible>,
        tokio::sync::mpsc::UnboundedReceiver<String>,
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
                busy: false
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
    async fn rejected_message_reports_error() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let sent = serve_with(hub, vec![user_message("one"), user_message("two")]).await;
        assert_eq!(
            sent[2],
            ServerMsg::Error {
                message: "The agent is still working on the previous message.".into()
            }
        );
    }

    #[tokio::test]
    async fn malformed_and_non_text_frames_are_ignored() {
        let (hub, _) = test_hub(vec![]);
        let incoming = vec![text(json!({"type": "nope"})), Frame::Other];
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
        let detach = text(json!({"type": "detach"}));
        serve_with(hub, vec![detach, user_message("ignored")]).await;
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(hub.next_work().await, crate::hub::Work::Stop);
    }

    #[tokio::test]
    async fn message_then_detach_runs_the_turn_before_stopping() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let detach = text(json!({"type": "detach"}));
        serve_with(hub, vec![user_message("hi"), detach]).await;
        assert_eq!(hub.lock().await.messages().len(), 1);
        assert_eq!(hub.next_work().await, crate::hub::Work::Turn);
    }

    #[test]
    fn end_of_stream_closes() {
        assert_eq!(parse_incoming(None), Incoming::Closed);
    }

    #[test]
    fn non_text_frame_is_ignored() {
        assert_eq!(parse_incoming(Some(Frame::Other)), Incoming::Ignored);
    }

    fn sink_failing_after(successes: usize) -> impl Sink<String, Error = &'static str> + Unpin {
        Box::pin(futures_util::sink::unfold(
            successes,
            |left, _: String| async move {
                match left {
                    0 => Err("gone"),
                    left => Ok(left - 1),
                }
            },
        ))
    }

    async fn relay_into(
        sink: impl Sink<String, Error = &'static str> + Unpin,
        hub: &'static Hub,
        connected: Connected,
        incoming: Vec<Frame>,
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
        serve_with(hub, vec![text(json!({"type": "nope"}))]).await;
        let records = crate::test_log::records();
        assert_eq!(records[0], "INFO client connected");
        assert!(records[1].starts_with("WARN bad client message: "));
        assert_eq!(records[2], "INFO client disconnected");
    }

    #[tokio::test]
    async fn detach_is_logged() {
        crate::test_log::capture();
        let (hub, _) = test_hub(vec![]);
        serve_with(hub, vec![text(json!({"type": "detach"}))]).await;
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
            futures_util::sink::unfold((), |(), _: String| async { Err::<(), _>("gone") });
        serve(hub, failing, futures_util::stream::pending()).await;
    }
}
