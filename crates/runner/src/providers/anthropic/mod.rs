mod accumulator;
pub mod http;
mod request;
mod retry;
mod sse;

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{Context, anyhow};
use serde_json::Value;

use crate::config::AgentConfig;
use crate::credentials::Credentials;
use crate::model::{EventSink, Model, Response};
use crate::timer::Timer;
use accumulator::Accumulator;
use http::{BodySink, Http, HttpReply, HttpRequest, Reading};
use retry::Decision;
use sse::SseParser;

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub struct Client {
    http: Box<dyn Http>,
    credentials: Box<dyn Credentials>,
    timer: Box<dyn Timer>,
    config: AgentConfig,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Model for Client {
    async fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let mut request = HttpRequest {
            url: self.url(),
            headers: Vec::new(),
            body: request::body(&self.config, messages, tools),
        };
        self.send_with_retry(&mut request, events).await
    }
}

impl Client {
    pub fn new(
        http: Box<dyn Http>,
        credentials: Box<dyn Credentials>,
        timer: Box<dyn Timer>,
        config: AgentConfig,
    ) -> Self {
        Self {
            http,
            credentials,
            timer,
            config,
        }
    }

    async fn send_with_retry(
        &self,
        request: &mut HttpRequest,
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let mut attempt: u32 = 0;
        loop {
            attempt = attempt.saturating_add(1);
            request.headers = self.headers().await?;
            let mut decoder = Decoder::new(events);
            let decision = match self.http.post(request, &mut decoder).await {
                Ok(HttpReply::Delivered(delivered)) => {
                    return delivered.and_then(|()| decoder.finish());
                }
                Ok(HttpReply::Failed(failure)) => retry::after_failure(&failure, attempt),
                Err(error) => retry::after_send_error(&error, attempt),
            };
            match decision {
                Decision::RetryAfter(wait) => self.timer.sleep(wait).await,
                Decision::GiveUp(message) => return Err(anyhow!(message)),
            }
        }
    }

    fn url(&self) -> String {
        format!("{}/v1/messages", self.config.api_base.trim_end_matches('/'))
    }

    async fn headers(&self) -> anyhow::Result<Vec<(String, String)>> {
        let mut headers = vec![("anthropic-version".to_owned(), API_VERSION.to_owned())];
        if self.config.fallbacks {
            headers.push(("anthropic-beta".into(), FALLBACK_BETA.into()));
        }
        headers.push(self.credentials.header().await?.into_pair());
        Ok(headers)
    }
}

struct Decoder<'a> {
    sse: SseParser,
    accumulator: Accumulator,
    events: &'a dyn EventSink,
}

impl<'a> Decoder<'a> {
    fn new(events: &'a dyn EventSink) -> Self {
        Self {
            sse: SseParser::default(),
            accumulator: Accumulator::default(),
            events,
        }
    }

    async fn handle_payload(&mut self, payload: &str) -> anyhow::Result<()> {
        let event: Value =
            serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
        if let Some(stream_event) = self.accumulator.handle(&event)? {
            self.events.emit(stream_event).await;
        }
        Ok(())
    }

    fn finish(self) -> anyhow::Result<Response> {
        self.accumulator.finish()
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl BodySink for Decoder<'_> {
    async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<Reading> {
        for payload in self.sse.push(bytes)? {
            self.handle_payload(&payload).await?;
        }
        Ok(match self.accumulator.is_done() {
            true => Reading::Done,
            false => Reading::More,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use futures_util::stream;
    use protocol::BlockKind;
    use serde_json::json;

    use super::http::{HttpFailure, SendError, deliver};
    use super::*;
    use crate::config::test_agent_config;
    use crate::credentials::{AuthHeader, CredentialsSpy};
    use crate::model::StreamEvent;
    use crate::timer::TimerSpy;

    const HELLO_STREAM: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    enum Scripted {
        Body(Vec<io::Result<Vec<u8>>>),
        Failed(u16),
        Unsent(SendError),
    }

    // The body sink is pushed into rather than returned, so a spy cannot script a reply.
    #[derive(Clone, Default)]
    struct ScriptedHttp {
        replies: Arc<Mutex<VecDeque<Scripted>>>,
        requests: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl ScriptedHttp {
        fn script(&self, replies: impl IntoIterator<Item = Scripted>) {
            self.replies.lock().unwrap().extend(replies);
        }

        fn requests(&self) -> Vec<HttpRequest> {
            self.requests.lock().unwrap().clone()
        }

        fn next_reply(&self) -> Scripted {
            let next = self.replies.lock().unwrap().pop_front();
            next.expect("a scripted reply for every request")
        }
    }

    #[async_trait::async_trait]
    impl Http for ScriptedHttp {
        async fn post(
            &self,
            request: &HttpRequest,
            body: &mut dyn BodySink,
        ) -> Result<HttpReply, SendError> {
            self.requests.lock().unwrap().push(request.clone());
            match self.next_reply() {
                Scripted::Body(chunks) => Ok(HttpReply::Delivered(
                    deliver(stream::iter(chunks), body).await,
                )),
                Scripted::Failed(status) => Ok(HttpReply::Failed(HttpFailure {
                    status,
                    retry_after: None,
                    body: "nope".into(),
                })),
                Scripted::Unsent(error) => Err(error),
            }
        }
    }

    fn chunked(raw: &str, size: usize) -> Scripted {
        Scripted::Body(
            raw.as_bytes()
                .chunks(size)
                .map(|c| Ok(c.to_vec()))
                .collect(),
        )
    }

    fn streaming(raw: &str) -> Scripted {
        chunked(raw, 7)
    }

    fn failed(status: u16) -> Scripted {
        Scripted::Failed(status)
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<StreamEvent>>);

    #[cfg_attr(feature = "send", async_trait::async_trait)]
    #[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
    impl EventSink for RecordingSink {
        async fn emit(&self, event: StreamEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    fn api_key() -> CredentialsSpy {
        let credentials = CredentialsSpy::default();
        credentials
            .header
            .returns
            .set_fn(|_| Ok(AuthHeader::ApiKey("key".into())));
        credentials
    }

    fn instant_timer() -> TimerSpy {
        let timer = TimerSpy::default();
        timer.sleep.returns.set_fn(|_| ());
        timer
    }

    fn client_with(http: &ScriptedHttp, credentials: CredentialsSpy, timer: &TimerSpy) -> Client {
        Client::new(
            Box::new(http.clone()),
            Box::new(credentials),
            Box::new(timer.clone()),
            test_agent_config(),
        )
    }

    fn client(http: &ScriptedHttp, config: AgentConfig) -> Client {
        Client::new(
            Box::new(http.clone()),
            Box::new(api_key()),
            Box::new(instant_timer()),
            config,
        )
    }

    async fn stream_with(client: &Client) -> (anyhow::Result<Response>, Vec<StreamEvent>) {
        let sink = RecordingSink::default();
        let result = client
            .stream(&[json!({"role": "user", "content": "hi"})], &[], &sink)
            .await;
        (result, sink.0.into_inner().unwrap())
    }

    #[tokio::test]
    async fn streams_response_and_events() {
        let http = ScriptedHttp::default();
        http.script([streaming(HELLO_STREAM)]);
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
        let http = ScriptedHttp::default();
        http.script([streaming(HELLO_STREAM)]);
        stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap();
        let request = http.requests().remove(0);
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
        let http = ScriptedHttp::default();
        http.script([streaming(HELLO_STREAM)]);
        let config = AgentConfig {
            fallbacks: true,
            ..test_agent_config()
        };
        stream_with(&client(&http, config)).await.0.unwrap();
        let headers = http.requests().remove(0).headers;
        assert!(headers.contains(&("anthropic-beta".into(), FALLBACK_BETA.into())));
    }

    #[tokio::test]
    async fn retries_overloaded_then_succeeds() {
        let http = ScriptedHttp::default();
        http.script([failed(529), streaming(HELLO_STREAM)]);
        let (result, _) = stream_with(&client(&http, test_agent_config())).await;
        assert!(result.is_ok());
        assert_eq!(http.requests().len(), 2);
    }

    #[tokio::test]
    async fn retries_transient_send_errors() {
        let http = ScriptedHttp::default();
        http.script([
            Scripted::Unsent(SendError::Transient("reset".into())),
            streaming(HELLO_STREAM),
        ]);
        assert!(
            stream_with(&client(&http, test_agent_config()))
                .await
                .0
                .is_ok()
        );
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let http = ScriptedHttp::default();
        http.script((0..retry::MAX_ATTEMPTS).map(|_| failed(500)));
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "API error 500: nope");
        assert_eq!(http.requests().len(), retry::MAX_ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn does_not_retry_client_errors() {
        let http = ScriptedHttp::default();
        http.script([failed(400)]);
        assert!(
            stream_with(&client(&http, test_agent_config()))
                .await
                .0
                .is_err()
        );
        assert_eq!(http.requests().len(), 1);
    }

    #[tokio::test]
    async fn refreshes_credentials_for_each_attempt() {
        let http = ScriptedHttp::default();
        http.script([failed(529), streaming(HELLO_STREAM)]);
        let credentials = CredentialsSpy::default();
        credentials.header.returns.set([
            Ok(AuthHeader::Bearer("one".into())),
            Ok(AuthHeader::Bearer("two".into())),
        ]);
        stream_with(&client_with(&http, credentials, &instant_timer()))
            .await
            .0
            .unwrap();
        let tokens: Vec<_> = http
            .requests()
            .into_iter()
            .map(|r| r.headers[1].1.clone())
            .collect();
        assert_eq!(tokens, ["Bearer one", "Bearer two"]);
    }

    #[tokio::test]
    async fn credential_failure_is_an_error() {
        let credentials = CredentialsSpy::default();
        credentials.header.returns.set([Err(anyhow!("signed out"))]);
        let client = client_with(&ScriptedHttp::default(), credentials, &instant_timer());
        assert!(stream_with(&client).await.0.is_err());
    }

    #[tokio::test]
    async fn stream_ending_early_is_an_error() {
        let http = ScriptedHttp::default();
        http.script([streaming("data: {\"type\":\"ping\"}\n\n")]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "stream ended before message_stop");
    }

    #[tokio::test]
    async fn bad_payload_is_an_error() {
        let http = ScriptedHttp::default();
        http.script([streaming("data: not json\n\n")]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert!(error.to_string().starts_with("bad SSE payload"));
    }

    #[tokio::test]
    async fn read_error_is_an_error() {
        let http = ScriptedHttp::default();
        http.script([Scripted::Body(vec![Err(io::Error::other("reset"))])]);
        let error = stream_with(&client(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "reading response stream");
    }

    #[tokio::test]
    async fn stops_reading_after_message_stop() {
        let trailing = format!("{HELLO_STREAM}data: not json\n\n");
        let http = ScriptedHttp::default();
        http.script([
            chunked(&trailing, trailing.len()),
            chunked(&trailing, HELLO_STREAM.len()),
        ]);
        let client = client(&http, test_agent_config());
        assert!(stream_with(&client).await.0.is_err());
        assert!(stream_with(&client).await.0.is_ok());
    }

    #[test]
    fn url_trims_trailing_slash() {
        let config = AgentConfig {
            api_base: "http://h//".into(),
            ..test_agent_config()
        };
        assert_eq!(
            client(&ScriptedHttp::default(), config).url(),
            "http://h/v1/messages"
        );
    }

    #[tokio::test]
    async fn waits_before_retrying() {
        let http = ScriptedHttp::default();
        http.script([failed(529), streaming(HELLO_STREAM)]);
        let timer = instant_timer();
        stream_with(&client_with(&http, api_key(), &timer))
            .await
            .0
            .unwrap();
        assert_eq!(timer.sleep.arguments, [Duration::from_millis(500)]);
    }
}
