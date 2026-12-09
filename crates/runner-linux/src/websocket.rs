use std::future::ready;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use runner::connection::{self, Frame};
use runner::state::App;

pub async fn serve(app: &'static App, socket: WebSocket) {
    let (sink, incoming) = socket.split();
    connection::serve(app, text_sink(sink), frames(incoming)).await;
}

fn text_sink<S: Sink<Message>>(sink: S) -> impl Sink<String, Error = S::Error> {
    sink.with(|text: String| ready(Ok(Message::Text(text.into()))))
}

fn frames<E>(incoming: impl Stream<Item = Result<Message, E>>) -> impl Stream<Item = Frame> {
    incoming
        .take_while(|message| ready(is_open(message)))
        .map(|message| to_frame(message.ok()))
}

fn is_open<E>(message: &Result<Message, E>) -> bool {
    !matches!(message, Err(_) | Ok(Message::Close(_)))
}

fn to_frame(message: Option<Message>) -> Frame {
    match message {
        Some(Message::Text(text)) => Frame::Text(text.to_string()),
        _ => Frame::Other,
    }
}

#[cfg(test)]
mod tests {
    use futures_util::stream;

    use super::*;

    async fn frames_of(messages: Vec<Result<Message, &'static str>>) -> Vec<Frame> {
        frames(stream::iter(messages)).collect().await
    }

    #[tokio::test]
    async fn text_messages_become_text_frames() {
        assert_eq!(
            frames_of(vec![Ok(Message::Text("hi".into()))]).await,
            [Frame::Text("hi".into())]
        );
    }

    #[tokio::test]
    async fn other_messages_become_other_frames() {
        assert_eq!(
            frames_of(vec![Ok(Message::Ping(vec![].into()))]).await,
            [Frame::Other]
        );
    }

    #[tokio::test]
    async fn close_frame_ends_the_stream() {
        let messages = vec![Ok(Message::Close(None)), Ok(Message::Text("late".into()))];
        assert!(frames_of(messages).await.is_empty());
    }

    #[tokio::test]
    async fn read_error_ends_the_stream() {
        let messages = vec![Err("broken"), Ok(Message::Text("late".into()))];
        assert!(frames_of(messages).await.is_empty());
    }

    #[tokio::test]
    async fn sent_text_becomes_a_text_message() {
        let mut sent: Vec<Message> = Vec::new();
        text_sink(&mut sent).send("hello".into()).await.unwrap();
        assert_eq!(sent, [Message::Text("hello".into())]);
    }
}
