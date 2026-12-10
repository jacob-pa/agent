use anyhow::{Context, bail};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use ui_protocol::{ClientMsg, ServerMsg};

pub fn non_blank(text: &str) -> anyhow::Result<&str> {
    let text = text.trim();
    if text.is_empty() {
        bail!("the message is empty");
    }
    Ok(text)
}

pub async fn send_and_wait_until_accepted<S, I>(
    outbox: &mut S,
    inbox: &mut I,
    text: &str,
) -> anyhow::Result<()>
where
    S: Sink<ClientMsg> + Unpin,
    S::Error: Into<anyhow::Error>,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    send(outbox, ClientMsg::UserMessage { text: text.into() }).await?;
    wait_until_accepted(inbox).await
}

pub async fn send<S>(outbox: &mut S, message: ClientMsg) -> anyhow::Result<()>
where
    S: Sink<ClientMsg> + Unpin,
    S::Error: Into<anyhow::Error>,
{
    outbox
        .send(message)
        .await
        .map_err(Into::into)
        .context("sending to the runner")
}

async fn wait_until_accepted<I>(inbox: &mut I) -> anyhow::Result<()>
where
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    while let Some(message) = next_message(inbox).await? {
        match message {
            ServerMsg::TurnStarted { .. } => return Ok(()),
            ServerMsg::Error { message } => bail!("the runner refused the message: {message}"),
            ServerMsg::Replaced => bail!("another client took over the session"),
            _ => {}
        }
    }
    bail!("the runner closed the connection before accepting the message")
}

pub async fn next_message<I>(inbox: &mut I) -> anyhow::Result<Option<ServerMsg>>
where
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    inbox.next().await.transpose()
}

#[cfg(test)]
pub mod fixtures {
    use ui_protocol::ServerMsg;

    pub type Inbox = futures_util::stream::Iter<std::vec::IntoIter<anyhow::Result<ServerMsg>>>;

    pub fn history() -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy: false,
        }
    }

    pub fn turn_started() -> ServerMsg {
        ServerMsg::TurnStarted { text: "hi".into() }
    }

    pub fn error(message: &str) -> ServerMsg {
        ServerMsg::Error {
            message: message.into(),
        }
    }

    pub fn inbox(messages: Vec<ServerMsg>) -> Inbox {
        futures_util::stream::iter(messages.into_iter().map(Ok).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{error, history, inbox, turn_started};
    use super::*;

    async fn accepted_after(replies: Vec<ServerMsg>) -> (anyhow::Result<()>, Vec<ClientMsg>) {
        let mut sent = Vec::new();
        let result = send_and_wait_until_accepted(&mut sent, &mut inbox(replies), "hi").await;
        (result, sent)
    }

    #[tokio::test]
    async fn sends_the_message_and_returns_once_the_turn_starts() {
        let (result, sent) = accepted_after(vec![history(), turn_started()]).await;
        result.unwrap();
        assert_eq!(sent, [ClientMsg::UserMessage { text: "hi".into() }]);
    }

    #[tokio::test]
    async fn does_not_read_past_the_turn_start() {
        let mut replies =
            futures_util::stream::iter([Ok(turn_started())]).chain(futures_util::stream::pending());
        send_and_wait_until_accepted(&mut Vec::new(), &mut replies, "hi")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn refusal_is_reported() {
        let (result, _) = accepted_after(vec![history(), error("busy")]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "the runner refused the message: busy"
        );
    }

    #[tokio::test]
    async fn replacement_is_a_refusal() {
        let (result, _) = accepted_after(vec![ServerMsg::Replaced]).await;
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
    async fn read_error_is_reported() {
        let mut replies = futures_util::stream::iter([Err(anyhow::anyhow!("broken"))]);
        let error = next_message(&mut replies).await.unwrap_err();
        assert_eq!(error.to_string(), "broken");
    }

    #[tokio::test]
    async fn end_of_stream_is_none() {
        assert!(next_message(&mut inbox(vec![])).await.unwrap().is_none());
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
