use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::ClientMsg;
use tokio_tungstenite::tungstenite::Message;

use crate::request::BoxedError;

pub async fn run(runner_url: &str, text: &str) -> anyhow::Result<()> {
    let text = crate::request::non_blank(text)?;
    let (sink, mut frames) = crate::request::connect(runner_url).await?.split();
    send_and_detach(sink, &mut frames, text).await
}

async fn send_and_detach<S, F, E>(mut sink: S, frames: &mut F, text: &str) -> anyhow::Result<()>
where
    S: Sink<Message> + Unpin,
    S::Error: Into<BoxedError>,
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
{
    crate::request::send_and_wait_until_accepted(&mut sink, frames, text).await?;
    crate::request::send(&mut sink, &ClientMsg::Detach).await?;
    sink.close().await.map_err(crate::request::into_anyhow)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::request::fixtures::{client, frames, history, server, turn_started};

    async fn sent_after(replies: Vec<Message>) -> (anyhow::Result<()>, Vec<Message>) {
        let mut sent = Vec::new();
        let result = send_and_detach(&mut sent, &mut frames(replies), "hi").await;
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
        let mut replies =
            futures_util::stream::iter([Ok::<_, std::convert::Infallible>(turn_started())])
                .chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        send_and_detach(&mut sent, &mut replies, "hi")
            .await
            .unwrap();
        assert_eq!(sent.len(), 2);
    }

    #[tokio::test]
    async fn blank_message_is_refused_before_connecting() {
        let error = run("ws://127.0.0.1:1/ws", "").await.unwrap_err();
        assert_eq!(error.to_string(), "the message is empty");
    }

    #[tokio::test]
    async fn unreachable_runner_is_an_error() {
        let error = run("ws://127.0.0.1:1/ws", "hi").await.unwrap_err();
        assert!(error.to_string().starts_with("connecting to the runner"));
    }

    #[tokio::test]
    async fn closed_connection_after_acceptance_is_an_error() {
        let mut sink = crate::request::fixtures::closed_sink();
        let result = send_and_detach(&mut sink, &mut frames(vec![turn_started()]), "hi").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn refusal_is_reported_and_does_not_detach() {
        let busy = server(json!({"type": "error", "message": "busy"}));
        let (result, sent) = sent_after(vec![history(), busy]).await;
        assert!(result.is_err());
        assert_eq!(sent.len(), 1);
    }
}
