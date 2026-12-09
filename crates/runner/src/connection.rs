use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio::sync::broadcast;

use crate::state::{App, Connected};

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

pub async fn serve(app: Arc<App>, socket: WebSocket) {
    let (sink, incoming) = socket.split();
    run(app, sink, incoming).await;
}

async fn run<S, I, E>(app: Arc<App>, sink: S, mut incoming: I)
where
    S: Sink<Message> + Unpin,
    I: Stream<Item = Result<Message, E>> + Unpin,
{
    let connected = app.lock().connect_client();
    tracing::info!("client connected");
    let mut connection = Connection { app, sink };
    connection.relay(connected, &mut incoming).await;
    let _ = connection.sink.close().await;
    tracing::info!("client disconnected");
}

struct Connection<S> {
    app: Arc<App>,
    sink: S,
}

impl<S: Sink<Message> + Unpin> Connection<S> {
    async fn relay<I, E>(&mut self, connected: Connected, incoming: &mut I)
    where
        I: Stream<Item = Result<Message, E>> + Unpin,
    {
        let Connected {
            history,
            mut events,
            mut replaced,
        } = connected;
        let mut flow = self.send(&history).await;
        while flow != Flow::Stop {
            flow = tokio::select! {
                biased;
                _ = &mut replaced => self.on_replaced().await,
                event = events.recv() => self.on_event(event).await,
                message = incoming.next() => self.on_incoming(parse_incoming(message)).await,
            };
            if flow == Flow::Resync {
                flow = self.resync(&mut events).await;
            }
        }
    }

    async fn on_replaced(&mut self) -> Flow {
        self.send(&ServerMsg::Replaced).await;
        Flow::Stop
    }

    async fn on_event(&mut self, event: Result<ServerMsg, broadcast::error::RecvError>) -> Flow {
        match event {
            Ok(message) => self.send(&message).await,
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "client fell behind; resending history");
                Flow::Resync
            }
            Err(broadcast::error::RecvError::Closed) => Flow::Stop,
        }
    }

    async fn resync(&mut self, events: &mut broadcast::Receiver<ServerMsg>) -> Flow {
        let (history, fresh) = self.app.lock().resync();
        *events = fresh;
        self.send(&history).await
    }

    async fn on_incoming(&mut self, incoming: Incoming) -> Flow {
        match incoming {
            Incoming::UserMessage(text) => self.submit(&text).await,
            Incoming::Ignored => Flow::Continue,
            Incoming::Closed => Flow::Stop,
        }
    }

    async fn submit(&mut self, text: &str) -> Flow {
        match self.app.submit(text) {
            Ok(()) => Flow::Continue,
            Err(message) => self.send(&ServerMsg::Error { message }).await,
        }
    }

    async fn send(&mut self, message: &ServerMsg) -> Flow {
        let json = serde_json::to_string(message).expect("ServerMsg serializes");
        match self.sink.send(Message::Text(json.into())).await {
            Ok(()) => Flow::Continue,
            Err(_) => Flow::Stop,
        }
    }
}

fn parse_incoming<E>(message: Option<Result<Message, E>>) -> Incoming {
    match message {
        Some(Ok(Message::Text(text))) => parse_client_message(&text),
        Some(Ok(Message::Close(_)) | Err(_)) | None => Incoming::Closed,
        Some(Ok(_)) => Incoming::Ignored,
    }
}

fn parse_client_message(text: &str) -> Incoming {
    match serde_json::from_str::<ClientMsg>(text) {
        Ok(ClientMsg::UserMessage { text }) => Incoming::UserMessage(text),
        Err(error) => {
            tracing::warn!("bad client message: {error}");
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
    use crate::session::{StoreSpy, test_session};
    use crate::state::EVENT_BACKLOG;

    fn app() -> (Arc<App>, StoreSpy) {
        let (session, store) = test_session(vec![]);
        let (wake, _) = mpsc::channel(1);
        (Arc::new(App::new(session, wake)), store)
    }

    fn text(value: serde_json::Value) -> Result<Message, Infallible> {
        Ok(Message::Text(value.to_string().into()))
    }

    fn user_message(text: &str) -> Result<Message, Infallible> {
        self::text(json!({"type": "user_message", "text": text}))
    }

    fn sent(messages: Vec<Message>) -> Vec<ServerMsg> {
        messages
            .into_iter()
            .map(|message| match message {
                Message::Text(text) => serde_json::from_str(&text).unwrap(),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    async fn run_with(app: Arc<App>, incoming: Vec<Result<Message, Infallible>>) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        run(app, &mut out, stream::iter(incoming)).await;
        sent(out)
    }

    fn recording_sink() -> (
        impl Sink<Message, Error = Infallible> + Unpin,
        mpsc::UnboundedReceiver<Message>,
    ) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let sink = sink::unfold(sender, |sender, message| async move {
            let _ = sender.send(message);
            Ok::<_, Infallible>(sender)
        });
        (Box::pin(sink), receiver)
    }

    #[tokio::test]
    async fn sends_history_first() {
        let (app, _) = app();
        assert_eq!(
            run_with(app, vec![]).await,
            [ServerMsg::History {
                entries: vec![],
                busy: false
            }]
        );
    }

    #[tokio::test]
    async fn user_message_starts_turn() {
        let (app, store) = app();
        store.save.returns.set([Ok(())]);
        let sent = run_with(app.clone(), vec![user_message("hi")]).await;
        assert_eq!(sent[1], ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(app.lock().messages().len(), 1);
    }

    #[tokio::test]
    async fn rejected_message_reports_error() {
        let (app, store) = app();
        store.save.returns.set([Ok(())]);
        let sent = run_with(app, vec![user_message("one"), user_message("two")]).await;
        assert_eq!(
            sent[2],
            ServerMsg::Error {
                message: "The agent is still working on the previous message.".into()
            }
        );
    }

    #[tokio::test]
    async fn malformed_and_binary_messages_are_ignored() {
        let (app, _) = app();
        let incoming = vec![
            text(json!({"type": "nope"})),
            Ok(Message::Binary(vec![1].into())),
        ];
        assert_eq!(run_with(app, incoming).await.len(), 1);
    }

    #[tokio::test]
    async fn close_frame_ends_connection() {
        let (app, _) = app();
        let incoming = vec![Ok(Message::Close(None)), user_message("ignored")];
        assert_eq!(run_with(app.clone(), incoming).await.len(), 1);
        assert!(app.lock().messages().is_empty());
    }

    #[tokio::test]
    async fn broadcast_events_are_relayed() {
        let (app, _) = app();
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(run(
            app.clone(),
            sink,
            stream::pending::<Result<Message, Infallible>>(),
        ));
        received.recv().await.unwrap();
        app.lock().notice("hello".into());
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
        let (app, _) = app();
        let (sink, mut received) = recording_sink();
        let task = tokio::spawn(run(
            app.clone(),
            sink,
            stream::pending::<Result<Message, Infallible>>(),
        ));
        received.recv().await.unwrap();
        let _second = app.lock().connect_client();
        task.await.unwrap();
        assert_eq!(
            sent(vec![received.recv().await.unwrap()]),
            [ServerMsg::Replaced]
        );
    }

    #[tokio::test]
    async fn lagging_client_is_sent_fresh_history() {
        let (app, _) = app();
        let connected = app.lock().connect_client();
        for _ in 0..=EVENT_BACKLOG {
            app.lock().notice("n".into());
        }
        let mut out = Vec::new();
        let mut connection = Connection {
            app: app.clone(),
            sink: &mut out,
        };
        connection
            .relay(
                connected,
                &mut stream::iter(Vec::<Result<Message, Infallible>>::new()),
            )
            .await;
        let idle_history = ServerMsg::History {
            entries: vec![],
            busy: false,
        };
        assert_eq!(sent(out), [idle_history.clone(), idle_history]);
    }

    #[test]
    fn stream_error_closes() {
        assert_eq!(
            parse_incoming(Some(Err::<Message, _>("broken"))),
            Incoming::Closed
        );
    }

    #[test]
    fn end_of_stream_closes() {
        assert_eq!(parse_incoming::<Infallible>(None), Incoming::Closed);
    }

    #[test]
    fn ping_is_ignored() {
        assert_eq!(
            parse_incoming(Some(Ok::<_, Infallible>(Message::Ping(vec![].into())))),
            Incoming::Ignored
        );
    }
}
