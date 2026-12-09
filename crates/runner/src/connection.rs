use alloc::format;
use alloc::string::String;
use core::fmt::Debug;
use core::pin::pin;

use anyhow::{Context, anyhow};
use embassy_futures::select::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};

use crate::broadcast::{Lagged, Receiver};
use crate::state::{App, Connected, Event};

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
    Ignored,
    Closed,
}

pub async fn serve<S, I>(app: &App, sink: S, incoming: I)
where
    S: Sink<String, Error: Debug>,
    I: Stream<Item = Frame>,
{
    let connected = app.lock().await.connect_client();
    log::info!("client connected");
    let mut connection = Connection {
        app,
        sink: pin!(sink),
    };
    if let Err(error) = connection.relay(connected, pin!(incoming)).await {
        log::warn!("client connection failed: {error:#}");
    }
    let _ = connection.sink.close().await;
    log::info!("client disconnected");
}

struct Connection<'a, S> {
    app: &'a App,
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
            client,
        } = connected;
        self.send(&history).await?;
        loop {
            let flow = match select(events.recv(), incoming.next()).await {
                Either::First(event) => self.on_event(event).await?,
                Either::Second(frame) => self.on_incoming(parse_incoming(frame)).await?,
            };
            let flow = match flow {
                Flow::Resync => self.resync(&mut events, client).await?,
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
        client: u64,
    ) -> anyhow::Result<Flow> {
        let resynced = self.app.lock().await.resync(client);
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
            Incoming::Ignored => Ok(Flow::Continue),
            Incoming::Closed => Ok(Flow::Stop),
        }
    }

    async fn submit(&mut self, text: &str) -> anyhow::Result<Flow> {
        if let Err(error) = self.app.submit(text).await {
            let message = format!("{error:#}");
            self.send(&ServerMsg::Error { message }).await?;
        }
        Ok(Flow::Continue)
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
        Err(error) => {
            log::warn!("bad client message: {error}");
            Incoming::Ignored
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::{sink, stream};
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::session::StoreSpy;
    use crate::state::{EVENT_BACKLOG, test_app};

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

    async fn serve_with(app: &App, incoming: Vec<Frame>) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        serve(app, &mut out, stream::iter(incoming)).await;
        sent(out)
    }

    fn recording_sink() -> (
        impl Sink<String, Error = Infallible>,
        mpsc::UnboundedReceiver<String>,
    ) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let sink = sink::unfold(sender, |sender, message| async move {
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
        let (app, _) = test_app(vec![]);
        assert_eq!(
            serve_with(app, vec![]).await,
            [ServerMsg::History {
                entries: vec![],
                busy: false
            }]
        );
    }

    #[tokio::test]
    async fn user_message_starts_turn() {
        let (app, store) = test_app(vec![]);
        saving_ok(&store);
        let sent = serve_with(app, vec![user_message("hi")]).await;
        assert_eq!(sent[1], ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(app.lock().await.messages().len(), 1);
    }

    #[tokio::test]
    async fn rejected_message_reports_error() {
        let (app, store) = test_app(vec![]);
        saving_ok(&store);
        let sent = serve_with(app, vec![user_message("one"), user_message("two")]).await;
        assert_eq!(
            sent[2],
            ServerMsg::Error {
                message: "The agent is still working on the previous message.".into()
            }
        );
    }

    #[tokio::test]
    async fn malformed_and_non_text_frames_are_ignored() {
        let (app, _) = test_app(vec![]);
        let incoming = vec![text(json!({"type": "nope"})), Frame::Other];
        assert_eq!(serve_with(app, incoming).await.len(), 1);
    }

    #[tokio::test]
    async fn broadcast_events_are_relayed() {
        let (app, _) = test_app(vec![]);
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(serve(app, sink, stream::pending()));
        received.recv().await.unwrap();
        app.lock().await.notice("hello".into());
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
        let (app, _) = test_app(vec![]);
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(serve(app, sink, stream::pending()));
        received.recv().await.unwrap();
        let _second = app.lock().await.connect_client();
        task.await.unwrap();
        assert_eq!(
            sent(vec![received.recv().await.unwrap()]),
            [ServerMsg::Replaced]
        );
    }

    async fn relay_after_lagging(app: &'static App, connected: Connected) -> Vec<ServerMsg> {
        for _ in 0..=EVENT_BACKLOG {
            app.lock().await.notice("n".into());
        }
        let mut out = Vec::new();
        let mut connection = Connection {
            app,
            sink: &mut out,
        };
        connection
            .relay(connected, stream::iter(Vec::new()))
            .await
            .unwrap();
        sent(out)
    }

    #[tokio::test]
    async fn lagging_client_is_sent_fresh_history() {
        let (app, _) = test_app(vec![]);
        let connected = app.lock().await.connect_client();
        let idle_history = ServerMsg::History {
            entries: vec![],
            busy: false,
        };
        assert_eq!(
            relay_after_lagging(app, connected).await,
            [idle_history.clone(), idle_history]
        );
    }

    #[tokio::test]
    async fn lagging_client_replaced_meanwhile_is_told_so() {
        let (app, _) = test_app(vec![]);
        let connected = app.lock().await.connect_client();
        let _second = app.lock().await.connect_client();
        let sent = relay_after_lagging(app, connected).await;
        assert_eq!(sent.last(), Some(&ServerMsg::Replaced));
    }

    #[test]
    fn end_of_stream_closes() {
        assert_eq!(parse_incoming(None), Incoming::Closed);
    }

    #[test]
    fn non_text_frame_is_ignored() {
        assert_eq!(parse_incoming(Some(Frame::Other)), Incoming::Ignored);
    }

    #[tokio::test]
    async fn failing_sink_ends_the_connection() {
        let (app, _) = test_app(vec![]);
        let failing = sink::unfold((), |(), _: String| async { Err::<(), _>("gone") });
        serve(app, failing, stream::pending()).await;
    }
}
