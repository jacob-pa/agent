use anyhow::{Context, bail};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type BoxedError = Box<dyn std::error::Error + Send + Sync>;

pub async fn connect(
    runner_url: &str,
) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let (socket, _) = tokio_tungstenite::connect_async(runner_url)
        .await
        .with_context(|| format!("connecting to the runner at {runner_url}"))?;
    Ok(socket)
}

pub fn non_blank(text: &str) -> anyhow::Result<&str> {
    let text = text.trim();
    if text.is_empty() {
        bail!("the message is empty");
    }
    Ok(text)
}

pub async fn send_and_wait_until_accepted<S, F, E>(
    sink: &mut S,
    frames: &mut F,
    text: &str,
) -> anyhow::Result<()>
where
    S: Sink<Message> + Unpin,
    S::Error: Into<BoxedError>,
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    send(sink, &ClientMsg::UserMessage { text: text.into() }).await?;
    wait_until_accepted(frames).await
}

pub async fn send<S>(sink: &mut S, message: &ClientMsg) -> anyhow::Result<()>
where
    S: Sink<Message> + Unpin,
    S::Error: Into<BoxedError>,
{
    let json = serde_json::to_string(message)?;
    sink.send(Message::text(json))
        .await
        .map_err(into_anyhow)
        .context("sending to the runner")
}

async fn wait_until_accepted<F, E>(frames: &mut F) -> anyhow::Result<()>
where
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    while let Some(message) = next_message(frames).await? {
        match message {
            ServerMsg::TurnStarted { .. } => return Ok(()),
            ServerMsg::Error { message } => bail!("the runner refused the message: {message}"),
            ServerMsg::Replaced => bail!("another client took over the session"),
            _ => {}
        }
    }
    bail!("the runner closed the connection before accepting the message")
}

pub async fn next_message<F, E>(frames: &mut F) -> anyhow::Result<Option<ServerMsg>>
where
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    while let Some(frame) = frames.next().await {
        let frame = frame
            .map_err(into_anyhow)
            .context("reading from the runner")?;
        if let Message::Text(text) = frame {
            return Ok(Some(
                serde_json::from_str(&text).context("bad message from the runner")?,
            ));
        }
    }
    Ok(None)
}

pub fn into_anyhow(error: impl Into<BoxedError>) -> anyhow::Error {
    anyhow::anyhow!(error.into())
}

#[cfg(test)]
pub mod fixtures {
    use std::convert::Infallible;

    use protocol::ClientMsg;
    use serde_json::json;
    use tokio_tungstenite::tungstenite::Message;

    pub type Frames = futures_util::stream::Iter<std::vec::IntoIter<Result<Message, Infallible>>>;

    pub fn server(message: serde_json::Value) -> Message {
        Message::text(message.to_string())
    }

    pub fn history() -> Message {
        server(json!({"type": "history", "entries": [], "busy": false}))
    }

    pub fn turn_started() -> Message {
        server(json!({"type": "turn_started", "text": "hi"}))
    }

    pub fn client(message: &ClientMsg) -> Message {
        Message::text(serde_json::to_string(message).unwrap())
    }

    pub struct BrokenOutput;

    impl std::io::Write for BrokenOutput {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    pub fn closed_sink() -> impl futures_util::Sink<Message, Error = &'static str> + Unpin {
        Box::pin(futures_util::sink::unfold((), |_, _: Message| async {
            Err::<(), _>("closed")
        }))
    }

    pub fn frames(messages: Vec<Message>) -> Frames {
        futures_util::stream::iter(messages.into_iter().map(Ok).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::fixtures::{client, frames, history, server, turn_started};
    use super::*;

    async fn accepted_after(replies: Vec<Message>) -> (anyhow::Result<()>, Vec<Message>) {
        let mut sent = Vec::new();
        let result = send_and_wait_until_accepted(&mut sent, &mut frames(replies), "hi").await;
        (result, sent)
    }

    #[tokio::test]
    async fn sends_the_message_and_returns_once_the_turn_starts() {
        let (result, sent) = accepted_after(vec![history(), turn_started()]).await;
        result.unwrap();
        assert_eq!(
            sent,
            [client(&ClientMsg::UserMessage { text: "hi".into() })]
        );
    }

    #[tokio::test]
    async fn does_not_read_past_the_turn_start() {
        let mut replies =
            futures_util::stream::iter([Ok::<_, std::convert::Infallible>(turn_started())])
                .chain(futures_util::stream::pending());
        send_and_wait_until_accepted(&mut Vec::new(), &mut replies, "hi")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn refusal_is_reported() {
        let busy = server(json!({"type": "error", "message": "busy"}));
        let (result, _) = accepted_after(vec![history(), busy]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "the runner refused the message: busy"
        );
    }

    #[tokio::test]
    async fn replacement_is_a_refusal() {
        let (result, _) = accepted_after(vec![server(json!({"type": "replaced"}))]).await;
        assert!(result.unwrap_err().to_string().contains("took over"));
    }

    #[tokio::test]
    async fn closed_connection_before_acceptance_is_an_error() {
        let (result, _) = accepted_after(vec![history()]).await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("closed the connection")
        );
    }

    #[tokio::test]
    async fn closed_runner_connection_is_a_send_error() {
        let result = send_and_wait_until_accepted(
            &mut super::fixtures::closed_sink(),
            &mut frames(vec![turn_started()]),
            "hi",
        )
        .await;
        assert_eq!(
            format!("{:#}", result.unwrap_err()),
            "sending to the runner: closed"
        );
    }

    #[tokio::test]
    async fn refusal_after_other_messages_is_still_seen() {
        let notice = server(json!({"type": "notice", "text": "x"}));
        let refused = server(json!({"type": "error", "message": "no"}));
        let (result, _) = accepted_after(vec![notice, refused]).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn read_error_is_reported() {
        let mut replies = futures_util::stream::iter([Err::<Message, _>("broken")]);
        let error = next_message(&mut replies).await.unwrap_err();
        assert_eq!(format!("{error:#}"), "reading from the runner: broken");
    }

    #[tokio::test]
    async fn non_text_frames_are_skipped() {
        let mut replies = frames(vec![Message::Ping(vec![].into()), history()]);
        assert!(matches!(
            next_message(&mut replies).await.unwrap(),
            Some(ServerMsg::History { .. })
        ));
    }

    #[tokio::test]
    async fn end_of_stream_is_none() {
        assert!(next_message(&mut frames(vec![])).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn malformed_message_is_an_error() {
        assert!(
            next_message(&mut frames(vec![Message::text("nope")]))
                .await
                .is_err()
        );
    }

    #[test]
    fn message_is_trimmed() {
        assert_eq!(non_blank("  hi \n").unwrap(), "hi");
    }

    #[test]
    fn blank_message_is_refused_before_connecting() {
        assert!(non_blank(" \n").is_err());
    }
}
