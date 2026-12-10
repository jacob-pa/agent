use crate::async_client::AsyncClient;
use futures_util::{Sink, Stream};
use ui_protocol::{ClientMsg, ServerMsg};

pub async fn send_and_detach<S, I>(mut client: AsyncClient<S, I>, text: &str) -> anyhow::Result<()>
where
    S: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    client.request(text).await?;
    client.detach().await
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;
    use crate::request::fixtures::{client, error, history, outbox, turn_started};

    async fn sent_after(replies: Vec<ServerMsg>) -> (anyhow::Result<()>, Vec<ClientMsg>) {
        let mut sent = Vec::new();
        let result = send_and_detach(client(&mut sent, replies), "hi").await;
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
        let replies = futures_util::stream::iter([Ok(history()), Ok(turn_started())])
            .chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        send_and_detach(AsyncClient::new(outbox(&mut sent), replies), "hi")
            .await
            .unwrap();
        assert_eq!(sent.len(), 2);
    }

    #[tokio::test]
    async fn refusal_is_reported_and_does_not_detach() {
        let (result, sent) = sent_after(vec![history(), error("busy")]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "the runner refused the message: busy"
        );
        assert_eq!(sent.len(), 1);
    }
}
