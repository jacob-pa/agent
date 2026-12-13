use std::future::ready;

use axum::extract::ws::{Message, WebSocket};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use runner::Hub;
use runner::clients::ClientsConfig;
use runner::tools::Toolbox;

pub fn admit(clients: &ClientsConfig, headers: &HeaderMap) -> Result<(), StatusCode> {
    let origin = headers.get(ORIGIN).map(HeaderValue::as_bytes);
    if clients.admits(origin) {
        return Ok(());
    }
    tracing::warn!(origin = ?headers.get(ORIGIN), "refused a page from an origin not in [runner].allowed_origins");
    Err(StatusCode::FORBIDDEN)
}

pub async fn serve(hub: &'static Hub, socket: WebSocket) {
    let (sink, incoming) = socket.split();
    runner::connection::serve(hub, binary_sink(sink), frames(incoming)).await;
}

pub async fn serve_executor(toolbox: &'static Toolbox, socket: WebSocket) {
    let (sink, incoming) = socket.split();
    runner::executor::serve(toolbox, binary_sink(sink), frames(incoming)).await;
}

fn binary_sink<S: Sink<Message>>(sink: S) -> impl Sink<Vec<u8>, Error = S::Error> {
    sink.with(|bytes: Vec<u8>| ready(Ok(Message::Binary(bytes.into()))))
}

fn frames<E>(incoming: impl Stream<Item = Result<Message, E>>) -> impl Stream<Item = Vec<u8>> {
    incoming
        .take_while(|message| ready(is_open(message)))
        .filter_map(|message| ready(binary(message.ok())))
}

fn is_open<E>(message: &Result<Message, E>) -> bool {
    !matches!(message, Err(_) | Ok(Message::Close(_)))
}

fn binary(message: Option<Message>) -> Option<Vec<u8>> {
    match message {
        Some(Message::Binary(bytes)) => Some(bytes.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn clients() -> ClientsConfig {
        ClientsConfig {
            allowed_origins: vec!["http://127.0.0.1:7800".into()],
        }
    }

    fn with_origin(origin: &'static [u8]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(ORIGIN, HeaderValue::from_bytes(origin).unwrap());
        headers
    }

    #[test]
    fn a_client_without_an_origin_is_admitted() {
        assert_eq!(admit(&clients(), &HeaderMap::new()), Ok(()));
    }

    #[test]
    fn an_allowed_origin_is_admitted() {
        assert_eq!(
            admit(&clients(), &with_origin(b"http://127.0.0.1:7800")),
            Ok(())
        );
    }

    #[test]
    fn another_origin_is_forbidden() {
        assert_eq!(
            admit(&clients(), &with_origin(b"https://evil.example")),
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn an_origin_that_is_not_text_is_forbidden() {
        assert_eq!(
            admit(&clients(), &with_origin(b"http://\xff")),
            Err(StatusCode::FORBIDDEN)
        );
    }

    async fn frames_of(messages: Vec<Result<Message, &'static str>>) -> Vec<Vec<u8>> {
        frames(futures_util::stream::iter(messages)).collect().await
    }

    #[tokio::test]
    async fn binary_messages_are_passed_on() {
        assert_eq!(
            frames_of(vec![Ok(Message::Binary(vec![1, 2].into()))]).await,
            [vec![1, 2]]
        );
    }

    #[tokio::test]
    async fn other_messages_are_skipped() {
        let messages = vec![
            Ok(Message::Text("hi".into())),
            Ok(Message::Ping(vec![].into())),
            Ok(Message::Binary(vec![3].into())),
        ];
        assert_eq!(frames_of(messages).await, [vec![3]]);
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
    async fn sent_bytes_become_a_binary_message() {
        let mut sent: Vec<Message> = Vec::new();
        binary_sink(&mut sent).send(vec![7]).await.unwrap();
        assert_eq!(sent, [Message::Binary(vec![7].into())]);
    }
}
