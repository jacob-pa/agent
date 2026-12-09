use anyhow::{Context, bail};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio_tungstenite::tungstenite::Message;

type BoxedError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, PartialEq)]
enum Verdict {
    Accepted,
    Refused(String),
    Pending,
}

pub async fn run(runner_url: &str, text: &str) -> anyhow::Result<()> {
    let text = non_blank(text)?;
    let (socket, _) = tokio_tungstenite::connect_async(runner_url)
        .await
        .with_context(|| format!("connecting to the runner at {runner_url}"))?;
    let (sink, frames) = socket.split();
    send_and_detach(sink, frames, text).await
}

fn non_blank(text: &str) -> anyhow::Result<&str> {
    let text = text.trim();
    if text.is_empty() {
        bail!("the message is empty");
    }
    Ok(text)
}

async fn send_and_detach<S, F, E>(mut sink: S, frames: F, text: &str) -> anyhow::Result<()>
where
    S: Sink<Message> + Unpin,
    S::Error: Into<BoxedError>,
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    let message = ClientMsg::UserMessage { text: text.into() };
    send(&mut sink, &message).await?;
    wait_until_accepted(frames).await?;
    send(&mut sink, &ClientMsg::Detach).await?;
    sink.close().await.map_err(into_anyhow)
}

async fn send<S>(sink: &mut S, message: &ClientMsg) -> anyhow::Result<()>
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

async fn wait_until_accepted<F, E>(mut frames: F) -> anyhow::Result<()>
where
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    while let Some(frame) = frames.next().await {
        let frame = frame
            .map_err(into_anyhow)
            .context("reading from the runner")?;
        match verdict(frame)? {
            Verdict::Accepted => return Ok(()),
            Verdict::Refused(reason) => bail!("the runner refused the message: {reason}"),
            Verdict::Pending => {}
        }
    }
    bail!("the runner closed the connection before accepting the message")
}

fn verdict(frame: Message) -> anyhow::Result<Verdict> {
    let Message::Text(text) = frame else {
        return Ok(Verdict::Pending);
    };
    let message = serde_json::from_str(&text).context("bad message from the runner")?;
    Ok(match message {
        ServerMsg::TurnStarted { .. } => Verdict::Accepted,
        ServerMsg::Error { message } => Verdict::Refused(message),
        ServerMsg::Replaced => Verdict::Refused("another client took over the session".into()),
        _ => Verdict::Pending,
    })
}

fn into_anyhow(error: impl Into<BoxedError>) -> anyhow::Error {
    anyhow::anyhow!(error.into())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use serde_json::json;

    use super::*;

    fn server(message: serde_json::Value) -> Message {
        Message::text(message.to_string())
    }

    fn history() -> Message {
        server(json!({"type": "history", "entries": [], "busy": false}))
    }

    fn turn_started() -> Message {
        server(json!({"type": "turn_started", "text": "hi"}))
    }

    fn client(message: &ClientMsg) -> Message {
        Message::text(serde_json::to_string(message).unwrap())
    }

    fn frames(
        messages: Vec<Message>,
    ) -> futures_util::stream::Iter<std::vec::IntoIter<Result<Message, Infallible>>> {
        futures_util::stream::iter(messages.into_iter().map(Ok).collect::<Vec<_>>())
    }

    async fn sent_after(replies: Vec<Message>) -> (anyhow::Result<()>, Vec<Message>) {
        let mut sent = Vec::new();
        let result = send_and_detach(&mut sent, frames(replies), "hi").await;
        (result, sent)
    }

    #[tokio::test]
    async fn sends_the_message_then_detaches_once_accepted() {
        let (result, sent) = sent_after(vec![history(), turn_started()]).await;
        result.unwrap();
        assert_eq!(
            sent,
            [
                client(&ClientMsg::UserMessage { text: "hi".into() }),
                client(&ClientMsg::Detach)
            ]
        );
    }

    #[tokio::test]
    async fn does_not_wait_for_the_reply() {
        let replies = futures_util::stream::iter([Ok::<_, Infallible>(turn_started())])
            .chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        send_and_detach(&mut sent, replies, "hi").await.unwrap();
        assert_eq!(sent.len(), 2);
    }

    #[tokio::test]
    async fn refusal_is_reported_and_does_not_detach() {
        let busy = server(json!({"type": "error", "message": "busy"}));
        let (result, sent) = sent_after(vec![history(), busy]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "the runner refused the message: busy"
        );
        assert_eq!(sent.len(), 1);
    }

    #[tokio::test]
    async fn closed_connection_before_acceptance_is_an_error() {
        let (result, _) = sent_after(vec![history()]).await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("closed the connection")
        );
    }

    #[tokio::test]
    async fn read_error_is_reported() {
        let replies = futures_util::stream::iter([Err::<Message, _>("broken")]);
        let error = send_and_detach(Vec::new(), replies, "hi")
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "reading from the runner: broken");
    }

    #[test]
    fn replacement_is_a_refusal() {
        assert!(matches!(
            verdict(server(json!({"type": "replaced"}))).unwrap(),
            Verdict::Refused(_)
        ));
    }

    #[test]
    fn non_text_frames_and_other_messages_are_pending() {
        assert_eq!(
            verdict(Message::Ping(vec![].into())).unwrap(),
            Verdict::Pending
        );
        assert_eq!(verdict(history()).unwrap(), Verdict::Pending);
    }

    #[test]
    fn malformed_message_is_an_error() {
        assert!(verdict(Message::text("nope")).is_err());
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
