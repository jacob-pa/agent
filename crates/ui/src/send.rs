use futures_util::{Sink, SinkExt, Stream};
use ui_protocol::{ClientMsg, ServerMsg};

pub async fn send_and_detach<S, I>(mut outbox: S, inbox: &mut I, text: &str) -> anyhow::Result<()>
where
    S: Sink<ClientMsg> + Unpin,
    S::Error: Into<anyhow::Error>,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    crate::request::send_and_wait_until_accepted(&mut outbox, inbox, text).await?;
    crate::request::send(&mut outbox, ClientMsg::Detach).await?;
    outbox.close().await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;
    use crate::request::fixtures::{error, history, inbox, turn_started};

    async fn sent_after(replies: Vec<ServerMsg>) -> (anyhow::Result<()>, Vec<ClientMsg>) {
        let mut sent = Vec::new();
        let result = send_and_detach(&mut sent, &mut inbox(replies), "hi").await;
        (result, sent)
    }

    #[tokio::test]
    async fn sends_the_message_then_detaches_once_accepted() {
        let (result, sent) = sent_after(vec![history(), turn_started()]).await;
        result.unwrap();
        assert_eq!(
            sent,
            [
                ClientMsg::UserMessage { text: "hi".into() },
                ClientMsg::Detach
            ]
        );
    }

    #[tokio::test]
    async fn does_not_wait_for_the_reply() {
        let mut replies =
            futures_util::stream::iter([Ok(turn_started())]).chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        send_and_detach(&mut sent, &mut replies, "hi")
            .await
            .unwrap();
        assert_eq!(sent.len(), 2);
    }

    #[tokio::test]
    async fn refusal_is_reported_and_does_not_detach() {
        let (result, sent) = sent_after(vec![history(), error("busy")]).await;
        assert!(result.is_err());
        assert_eq!(sent.len(), 1);
    }
}
