use anyhow::bail;

pub fn non_blank(text: &str) -> anyhow::Result<&str> {
    let text = text.trim();
    if text.is_empty() {
        bail!("the message is empty");
    }
    Ok(text)
}

#[cfg(test)]
pub mod fixtures {
    use std::convert::Infallible;

    use crate::async_client::AsyncClient;
    use futures_util::SinkExt;
    use futures_util::sink::SinkMapErr;
    use ui_protocol::{ClientMsg, ServerMsg};

    pub type Inbox = futures_util::stream::Iter<std::vec::IntoIter<anyhow::Result<ServerMsg>>>;
    pub type Outbox<'a> = SinkMapErr<&'a mut Vec<ClientMsg>, fn(Infallible) -> anyhow::Error>;

    pub fn client(
        sent: &mut Vec<ClientMsg>,
        replies: Vec<ServerMsg>,
    ) -> AsyncClient<Outbox<'_>, Inbox> {
        AsyncClient::new(outbox(sent), inbox(replies))
    }

    pub fn outbox(sent: &mut Vec<ClientMsg>) -> Outbox<'_> {
        sent.sink_map_err(anyhow::Error::from as fn(Infallible) -> anyhow::Error)
    }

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
    use super::*;

    #[test]
    fn message_is_trimmed() {
        assert_eq!(non_blank("  hi \n").unwrap(), "hi");
    }

    #[test]
    fn blank_message_is_refused_before_connecting() {
        assert!(non_blank(" \n").is_err());
    }
}
