use std::future::ready;

use anyhow::Context;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio_tungstenite::tungstenite::Message;

pub async fn connect(
    runner_url: &str,
) -> anyhow::Result<(
    impl Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    impl Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
)> {
    let (socket, _) = tokio_tungstenite::connect_async(runner_url)
        .await
        .with_context(|| format!("connecting to the runner at {runner_url}"))?;
    let (frames_out, frames_in) = socket.split();
    Ok((outbox(frames_out), inbox(frames_in)))
}

fn outbox<S>(frames: S) -> impl Sink<ClientMsg, Error = anyhow::Error> + Unpin
where
    S: Sink<Message> + Unpin,
    anyhow::Error: From<S::Error>,
{
    frames.with(|message: ClientMsg| ready(encode(&message)))
}

fn encode(message: &ClientMsg) -> anyhow::Result<Message> {
    Ok(Message::text(serde_json::to_string(message)?))
}

fn inbox<F, E>(frames: F) -> impl Stream<Item = anyhow::Result<ServerMsg>> + Unpin
where
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<anyhow::Error>,
{
    frames
        .take_while(|frame| ready(!is_close(frame)))
        .filter_map(|frame| ready(decode(frame)))
}

fn is_close<E>(frame: &Result<Message, E>) -> bool {
    matches!(frame, Ok(Message::Close(_)))
}

fn decode<E: Into<anyhow::Error>>(frame: Result<Message, E>) -> Option<anyhow::Result<ServerMsg>> {
    match frame {
        Ok(Message::Text(text)) => {
            Some(serde_json::from_str(&text).context("bad message from the runner"))
        }
        Ok(_) => None,
        Err(error) => Some(Err(error.into()).context("reading from the runner")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn received(frames: Vec<anyhow::Result<Message>>) -> Vec<anyhow::Result<ServerMsg>> {
        inbox(futures_util::stream::iter(frames)).collect().await
    }

    #[tokio::test]
    async fn messages_are_sent_as_json_text() {
        let mut sent: Vec<Message> = Vec::new();
        outbox(&mut sent).send(ClientMsg::Detach).await.unwrap();
        assert_eq!(sent, [Message::text(r#"{"type":"detach"}"#)]);
    }

    #[tokio::test]
    async fn text_frames_become_messages() {
        let replies = received(vec![Ok(Message::text(r#"{"type":"replaced"}"#))]).await;
        assert_eq!(replies[0].as_ref().unwrap(), &ServerMsg::Replaced);
    }

    #[tokio::test]
    async fn other_frames_are_skipped() {
        assert!(
            received(vec![Ok(Message::Ping(vec![].into()))])
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn close_frame_ends_the_stream() {
        let frames = vec![
            Ok(Message::Close(None)),
            Ok(Message::text(r#"{"type":"replaced"}"#)),
        ];
        assert!(received(frames).await.is_empty());
    }

    #[tokio::test]
    async fn malformed_message_is_an_error() {
        let replies = received(vec![Ok(Message::text("nope"))]).await;
        let error = replies[0].as_ref().unwrap_err();
        assert_eq!(error.to_string(), "bad message from the runner");
    }

    #[tokio::test]
    async fn read_error_is_reported() {
        let replies = received(vec![Err(anyhow::anyhow!("broken"))]).await;
        let error = replies[0].as_ref().unwrap_err();
        assert_eq!(format!("{error:#}"), "reading from the runner: broken");
    }
}
