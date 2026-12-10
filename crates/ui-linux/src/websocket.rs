use std::future::ready;

use anyhow::Context;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use ui_lib::async_client::AsyncClient;
use ui_protocol::{ClientMsg, ServerMsg};

pub async fn connect(
    runner_url: &str,
) -> anyhow::Result<
    AsyncClient<
        impl Sink<ClientMsg, Error = anyhow::Error> + Unpin,
        impl Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    >,
> {
    let (socket, _) = tokio_tungstenite::connect_async(runner_url)
        .await
        .with_context(|| format!("connecting to the runner at {runner_url}"))?;
    let (frames_out, frames_in) = socket.split();
    Ok(AsyncClient::new(outbox(frames_out), inbox(frames_in)))
}

fn outbox<S>(frames: S) -> impl Sink<ClientMsg, Error = anyhow::Error> + Unpin
where
    S: Sink<Message> + Unpin,
    anyhow::Error: From<S::Error>,
{
    frames
        .sink_map_err(|error| anyhow::Error::from(error).context("sending to the runner"))
        .with(|message: ClientMsg| ready(Ok(Message::binary(message.encode()))))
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
        Ok(Message::Binary(bytes)) => {
            Some(ServerMsg::decode(&bytes).context("bad message from the runner"))
        }
        Ok(_) => None,
        Err(error) => Some(Err(error.into()).context("reading from the runner")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_send_says_what_it_was_doing() {
        let broken = futures_util::sink::unfold((), |(), _: Message| {
            ready(Err::<(), _>(anyhow::anyhow!("broken pipe")))
        });
        let mut outbox = outbox(broken);
        let error = outbox.send(ClientMsg::Detach).await.unwrap_err();
        assert_eq!(format!("{error:#}"), "sending to the runner: broken pipe");
    }

    async fn received(frames: Vec<anyhow::Result<Message>>) -> Vec<anyhow::Result<ServerMsg>> {
        inbox(futures_util::stream::iter(frames)).collect().await
    }

    fn replaced() -> Message {
        Message::binary(ServerMsg::Replaced.encode())
    }

    #[tokio::test]
    async fn messages_are_sent_as_protobuf() {
        let mut sent: Vec<Message> = Vec::new();
        outbox(&mut sent).send(ClientMsg::Detach).await.unwrap();
        assert_eq!(sent, [Message::binary(ClientMsg::Detach.encode())]);
    }

    #[tokio::test]
    async fn binary_frames_become_messages() {
        let replies = received(vec![Ok(replaced())]).await;
        assert_eq!(replies[0].as_ref().unwrap(), &ServerMsg::Replaced);
    }

    #[tokio::test]
    async fn other_frames_are_skipped() {
        let frames = vec![Ok(Message::Ping(vec![].into())), Ok(Message::text("hi"))];
        assert!(received(frames).await.is_empty());
    }

    #[tokio::test]
    async fn close_frame_ends_the_stream() {
        let frames = vec![Ok(Message::Close(None)), Ok(replaced())];
        assert!(received(frames).await.is_empty());
    }

    #[tokio::test]
    async fn malformed_message_is_an_error() {
        let replies = received(vec![Ok(Message::binary(vec![0xff]))]).await;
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
