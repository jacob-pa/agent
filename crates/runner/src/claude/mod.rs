mod accumulator;
pub mod http;
mod request;
mod retry;
mod sse;

use anyhow::{Context, anyhow};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::auth::Auth;
use crate::config::AgentConfig;
use crate::model::{Model, Response, StreamEvent};
use accumulator::Accumulator;
use http::{ByteStream, Http, HttpReply, HttpRequest};
use retry::Decision;
use sse::SseParser;

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub struct Client {
    http: Box<dyn Http>,
    auth: Auth,
    config: AgentConfig,
}

#[async_trait]
impl Model for Client {
    async fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        events: UnboundedSender<StreamEvent>,
    ) -> anyhow::Result<Response> {
        let body = request::body(&self.config, messages, tools);
        let bytes = self.send_with_retry(body).await?;
        decode_stream(bytes, &events).await
    }
}

impl Client {
    pub fn new(http: Box<dyn Http>, auth: Auth, config: AgentConfig) -> Self {
        Self { http, auth, config }
    }

    async fn send_with_retry(&self, body: Value) -> anyhow::Result<ByteStream> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let decision = match self.http.post(self.request(body.clone()).await?).await {
                Ok(HttpReply::Streaming(bytes)) => return Ok(bytes),
                Ok(HttpReply::Failed(failure)) => retry::after_failure(&failure, attempt),
                Err(error) => retry::after_send_error(&error, attempt),
            };
            match decision {
                Decision::RetryAfter(wait) => tokio::time::sleep(wait).await,
                Decision::GiveUp(message) => return Err(anyhow!(message)),
            }
        }
    }

    async fn request(&self, body: Value) -> anyhow::Result<HttpRequest> {
        Ok(HttpRequest {
            url: self.url(),
            headers: self.headers().await?,
            body,
        })
    }

    fn url(&self) -> String {
        format!("{}/v1/messages", self.config.api_base.trim_end_matches('/'))
    }

    async fn headers(&self) -> anyhow::Result<Vec<(String, String)>> {
        let mut headers = vec![("anthropic-version".to_owned(), API_VERSION.to_owned())];
        if self.config.fallbacks {
            headers.push(("anthropic-beta".into(), FALLBACK_BETA.into()));
        }
        headers.push(self.auth.header().await?.into_pair());
        Ok(headers)
    }
}

async fn decode_stream(
    mut bytes: ByteStream,
    events: &UnboundedSender<StreamEvent>,
) -> anyhow::Result<Response> {
    let mut decoder = Decoder::default();
    while let Some(chunk) = bytes.next().await {
        let chunk = chunk.context("reading response stream")?;
        for event in decoder.push(&chunk)? {
            let _ = events.send(event);
        }
        if decoder.accumulator.is_done() {
            break;
        }
    }
    decoder.accumulator.finish()
}

#[derive(Default)]
struct Decoder {
    sse: SseParser,
    accumulator: Accumulator,
}

impl Decoder {
    fn push(&mut self, chunk: &[u8]) -> anyhow::Result<Vec<StreamEvent>> {
        let mut events = Vec::new();
        for payload in self.sse.push(chunk) {
            let event: Value = serde_json::from_str(&payload)
                .with_context(|| format!("bad SSE payload: {payload}"))?;
            events.extend(self.accumulator.handle(&event)?);
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::stream;
    use protocol::BlockKind;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::http::{HttpFailure, HttpSpy, SendError};
    use super::*;
    use crate::auth::AntCliSpy;
    use crate::config::test_agent_config;

    const HELLO_STREAM: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    fn chunked(raw: &str, size: usize) -> ByteStream {
        let chunks: Vec<anyhow::Result<Vec<u8>>> = raw
            .as_bytes()
            .chunks(size)
            .map(|c| Ok(c.to_vec()))
            .collect();
        Box::pin(stream::iter(chunks))
    }

    fn streaming(raw: &str) -> Result<HttpReply, SendError> {
        Ok(HttpReply::Streaming(chunked(raw, 7)))
    }

    fn failed(status: u16) -> Result<HttpReply, SendError> {
        Ok(HttpReply::Failed(HttpFailure {
            status,
            retry_after: None,
            body: "nope".into(),
        }))
    }

    fn client(http: &HttpSpy, config: AgentConfig) -> Client {
        Client::new(Box::new(http.clone()), Auth::ApiKey("key".into()), config)
    }

    async fn stream_with(client: &Client) -> (anyhow::Result<Response>, Vec<StreamEvent>) {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let result = client
            .stream(&[json!({"role": "user", "content": "hi"})], &[], sender)
            .await;
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        (result, events)
    }

    #[tokio::test]
    async fn streams_response_and_events() {
        let http = HttpSpy::default();
        http.post.returns.set([streaming(HELLO_STREAM)]);
        let (result, events) = stream_with(&client(&http, test_agent_config())).await;
        let response = result.unwrap();
        assert_eq!(response.content, [json!({"type": "text", "text": "Hello"})]);
        assert_eq!(response.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("Hel".into()),
                StreamEvent::Delta("lo".into())
            ]
        );
    }

    #[tokio::test]
    async fn posts_to_messages_endpoint_with_headers_and_body() {
        let http = HttpSpy::default();
        http.post.returns.set([streaming(HELLO_STREAM)]);
        stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap();
        let request = http.post.arguments.take().remove(0);
        assert_eq!(request.url, "https://api.test/v1/messages");
        assert_eq!(
            request.headers,
            [
                ("anthropic-version".into(), API_VERSION.into()),
                ("x-api-key".into(), "key".into())
            ]
        );
        assert_eq!(
            request.body["messages"],
            json!([{"role": "user", "content": "hi"}])
        );
    }

    #[tokio::test]
    async fn fallbacks_add_beta_header() {
        let http = HttpSpy::default();
        http.post.returns.set([streaming(HELLO_STREAM)]);
        let config = AgentConfig {
            fallbacks: true,
            ..test_agent_config()
        };
        stream_with(&client(&http, config)).await.0.unwrap();
        let headers = http.post.arguments.take().remove(0).headers;
        assert!(headers.contains(&("anthropic-beta".into(), FALLBACK_BETA.into())));
    }

    #[tokio::test(start_paused = true)]
    async fn retries_overloaded_then_succeeds() {
        let http = HttpSpy::default();
        http.post
            .returns
            .set([failed(529), streaming(HELLO_STREAM)]);
        let (result, _) = stream_with(&client(&http, test_agent_config())).await;
        assert!(result.is_ok());
        assert_eq!(http.post.arguments.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_transient_send_errors() {
        let http = HttpSpy::default();
        http.post.returns.set([
            Err(SendError::Transient("reset".into())),
            streaming(HELLO_STREAM),
        ]);
        assert!(
            stream_with(&client(&http, test_agent_config()))
                .await
                .0
                .is_ok()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_after_max_attempts() {
        let http = HttpSpy::default();
        http.post
            .returns
            .set((0..retry::MAX_ATTEMPTS).map(|_| failed(500)));
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "API error 500: nope");
        assert_eq!(http.post.arguments.len(), retry::MAX_ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn does_not_retry_client_errors() {
        let http = HttpSpy::default();
        http.post.returns.set([failed(400)]);
        assert!(
            stream_with(&client(&http, test_agent_config()))
                .await
                .0
                .is_err()
        );
        assert_eq!(http.post.arguments.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn refreshes_credentials_for_each_attempt() {
        let http = HttpSpy::default();
        http.post
            .returns
            .set([failed(529), streaming(HELLO_STREAM)]);
        let ant = AntCliSpy::default();
        ant.access_token
            .returns
            .set([Ok("one".into()), Ok("two".into())]);
        let client = Client::new(
            Box::new(http.clone()),
            Auth::AntCli(Arc::new(ant)),
            test_agent_config(),
        );
        stream_with(&client).await.0.unwrap();
        let tokens: Vec<_> = http
            .post
            .arguments
            .take()
            .into_iter()
            .map(|r| r.headers[1].1.clone())
            .collect();
        assert_eq!(tokens, ["Bearer one", "Bearer two"]);
    }

    #[tokio::test]
    async fn credential_failure_is_an_error() {
        let ant = AntCliSpy::default();
        ant.access_token.returns.set([Err(anyhow!("signed out"))]);
        let client = Client::new(
            Box::new(HttpSpy::default()),
            Auth::AntCli(Arc::new(ant)),
            test_agent_config(),
        );
        assert!(stream_with(&client).await.0.is_err());
    }

    #[tokio::test]
    async fn stream_ending_early_is_an_error() {
        let http = HttpSpy::default();
        http.post
            .returns
            .set([streaming("data: {\"type\":\"ping\"}\n\n")]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "stream ended before message_stop");
    }

    #[tokio::test]
    async fn bad_payload_is_an_error() {
        let http = HttpSpy::default();
        http.post.returns.set([streaming("data: not json\n\n")]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert!(error.to_string().starts_with("bad SSE payload"));
    }

    #[tokio::test]
    async fn read_error_is_an_error() {
        let http = HttpSpy::default();
        let broken: ByteStream = Box::pin(stream::iter([Err(anyhow!("reset"))]));
        http.post.returns.set([Ok(HttpReply::Streaming(broken))]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "reading response stream");
    }

    #[tokio::test]
    async fn stops_reading_after_message_stop() {
        let (sender, _receiver) = mpsc::unbounded_channel();
        let trailing = format!("{HELLO_STREAM}data: not json\n\n");
        assert!(
            decode_stream(chunked(&trailing, trailing.len()), &sender)
                .await
                .is_err()
        );
        assert!(
            decode_stream(chunked(&trailing, HELLO_STREAM.len()), &sender)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn closed_event_receiver_does_not_fail_stream() {
        let (sender, receiver) = mpsc::unbounded_channel();
        drop(receiver);
        assert!(
            decode_stream(chunked(HELLO_STREAM, 7), &sender)
                .await
                .is_ok()
        );
    }

    #[test]
    fn url_trims_trailing_slash() {
        let config = AgentConfig {
            api_base: "http://h//".into(),
            ..test_agent_config()
        };
        assert_eq!(
            client(&HttpSpy::default(), config).url(),
            "http://h/v1/messages"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn waits_before_retrying() {
        let http = HttpSpy::default();
        http.post
            .returns
            .set([failed(529), streaming(HELLO_STREAM)]);
        let started = tokio::time::Instant::now();
        stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap();
        assert_eq!(started.elapsed(), Duration::from_millis(500));
    }
}
