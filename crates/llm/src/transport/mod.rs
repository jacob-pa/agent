mod retry;
mod sse;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::ControlFlow;

use anyhow::anyhow;
use serde_json::Value;

use crate::model::{EventSink, Response, StreamEvent};
use crate::platform::credentials::{Credential, Credentials};
use crate::platform::http::{BodySink, Http, HttpRequest, PostError};
use crate::platform::timer::Timer;
use retry::Decision;
use sse::SseParser;

pub struct Transport {
    http: Box<dyn Http>,
    credentials: Box<dyn Credentials>,
    timer: Box<dyn Timer>,
}

pub struct ApiRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub auth_header: fn(Credential) -> (String, String),
    pub body: Value,
}

// Turns one provider's server-sent events into stream events and, at the end, a response.
pub trait StreamDecoder: Default + crate::MaybeSend {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>>;
    fn is_done(&self) -> bool;
    fn finish(self) -> anyhow::Result<Response>;
}

impl Transport {
    pub fn new(
        http: Box<dyn Http>,
        credentials: Box<dyn Credentials>,
        timer: Box<dyn Timer>,
    ) -> Self {
        Self {
            http,
            credentials,
            timer,
        }
    }

    pub async fn stream<D: StreamDecoder>(
        &self,
        request: &ApiRequest,
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let mut attempt: u32 = 0;
        loop {
            attempt = attempt.saturating_add(1);
            let http_request = self.http_request(request).await?;
            let mut body = SseBody::<D>::new(events);
            let decision = match self.http.post(&http_request, &mut body).await {
                Ok(()) => return body.finish(),
                Err(PostError::Body(error)) => return Err(error),
                Err(PostError::Status(failure)) => retry::after_failure(&failure, attempt),
                Err(PostError::Unsent(error)) => retry::after_send_error(&error, attempt),
            };
            match decision {
                Decision::RetryAfter(wait) => self.timer.sleep(wait).await,
                Decision::GiveUp(message) => return Err(anyhow!(message)),
            }
        }
    }

    // Credentials are fetched for every attempt, because a short-lived token may expire between them.
    async fn http_request(&self, request: &ApiRequest) -> anyhow::Result<HttpRequest> {
        let mut headers = request.headers.clone();
        headers.push((request.auth_header)(self.credentials.credential().await?));
        Ok(HttpRequest {
            url: request.url.clone(),
            headers,
            body: request.body.clone(),
        })
    }
}

struct SseBody<'a, D> {
    sse: SseParser,
    decoder: D,
    events: &'a dyn EventSink,
}

impl<'a, D: StreamDecoder> SseBody<'a, D> {
    fn new(events: &'a dyn EventSink) -> Self {
        Self {
            sse: SseParser::default(),
            decoder: D::default(),
            events,
        }
    }

    async fn handle_payload(&mut self, payload: &str) -> anyhow::Result<()> {
        for event in self.decoder.decode(payload)? {
            self.events.emit(event).await;
        }
        Ok(())
    }

    fn finish(self) -> anyhow::Result<Response> {
        self.decoder.finish()
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<D: StreamDecoder> BodySink for SseBody<'_, D> {
    async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<ControlFlow<()>> {
        for payload in self.sse.push(bytes)? {
            self.handle_payload(&payload).await?;
        }
        Ok(match self.decoder.is_done() {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        })
    }
}

#[cfg(test)]
pub mod testing {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::platform::credentials::CredentialsSpy;
    use crate::platform::http::{HttpFailure, SendError, deliver};
    use crate::platform::timer::TimerSpy;

    pub enum Scripted {
        Body(Vec<std::io::Result<Vec<u8>>>),
        Failed(u16),
        Unsent(SendError),
    }

    pub fn chunked(raw: &str, size: usize) -> Scripted {
        Scripted::Body(
            raw.as_bytes()
                .chunks(size)
                .map(|c| Ok(c.to_vec()))
                .collect(),
        )
    }

    pub fn streaming(raw: &str) -> Scripted {
        chunked(raw, 7)
    }

    pub fn sse(payloads: &[Value]) -> String {
        payloads
            .iter()
            .map(|payload| alloc::format!("data: {payload}\n\n"))
            .collect()
    }

    // The body sink is pushed into rather than returned, so a spy cannot script a reply.
    #[derive(Clone, Default)]
    pub struct ScriptedHttp {
        replies: Arc<Mutex<VecDeque<Scripted>>>,
        requests: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl ScriptedHttp {
        pub fn replying(replies: impl IntoIterator<Item = Scripted>) -> Self {
            let http = Self::default();
            http.replies.lock().unwrap().extend(replies);
            http
        }

        pub fn requests(&self) -> Vec<HttpRequest> {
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
        ) -> Result<(), PostError> {
            self.requests.lock().unwrap().push(request.clone());
            match self.next_reply() {
                Scripted::Body(chunks) => deliver(futures_util::stream::iter(chunks), body)
                    .await
                    .map_err(PostError::Body),
                Scripted::Failed(status) => Err(PostError::Status(HttpFailure {
                    status,
                    retry_after: None,
                    body: "nope".into(),
                })),
                Scripted::Unsent(error) => Err(PostError::Unsent(error)),
            }
        }
    }

    #[derive(Default)]
    pub struct RecordingSink(pub Mutex<Vec<StreamEvent>>);

    #[cfg_attr(feature = "send", async_trait::async_trait)]
    #[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
    impl EventSink for RecordingSink {
        async fn emit(&self, event: StreamEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    impl RecordingSink {
        pub fn events(self) -> Vec<StreamEvent> {
            self.0.into_inner().unwrap()
        }
    }

    pub fn credentials(credential: Credential) -> CredentialsSpy {
        let credentials = CredentialsSpy::default();
        credentials
            .credential
            .returns
            .set_fn(move |_| Ok(credential.clone()));
        credentials
    }

    pub fn instant_timer() -> TimerSpy {
        let timer = TimerSpy::default();
        timer.sleep.returns.set_fn(|_| ());
        timer
    }

    pub fn transport(http: &ScriptedHttp) -> Transport {
        Transport::new(
            Box::new(http.clone()),
            Box::new(credentials(Credential::ApiKey("key".into()))),
            Box::new(instant_timer()),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::retry::MAX_ATTEMPTS;
    use super::testing::*;
    use super::*;
    use crate::conversation::Content;
    use crate::platform::credentials::CredentialsSpy;
    use crate::platform::http::SendError;

    // Each payload is a line of text; "end" finishes the response.
    #[derive(Default)]
    struct LineDecoder {
        lines: Vec<String>,
        done: bool,
    }

    impl StreamDecoder for LineDecoder {
        fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
            anyhow::ensure!(payload != "bad", "bad payload");
            self.done = payload == "end";
            self.lines.push(payload.into());
            Ok(alloc::vec![StreamEvent::Delta(payload.into())])
        }

        fn is_done(&self) -> bool {
            self.done
        }

        fn finish(self) -> anyhow::Result<Response> {
            anyhow::ensure!(self.done, "stream ended early");
            Ok(Response {
                content: self.lines.into_iter().map(Content::text).collect(),
                stop_reason: None,
            })
        }
    }

    const HELLO: &str = "data: hel\n\ndata: lo\n\ndata: end\n\n";

    fn request() -> ApiRequest {
        ApiRequest {
            url: "https://api.test/x".into(),
            headers: alloc::vec![("version".into(), "1".into())],
            auth_header: |credential| match credential {
                Credential::ApiKey(key) => ("key".into(), key),
                Credential::Bearer(token) => ("token".into(), token),
            },
            body: json!({"a": 1}),
        }
    }

    async fn stream_with(transport: &Transport) -> (anyhow::Result<Response>, Vec<StreamEvent>) {
        let sink = RecordingSink::default();
        let result = transport.stream::<LineDecoder>(&request(), &sink).await;
        (result, sink.events())
    }

    #[tokio::test]
    async fn decodes_the_stream_and_forwards_events() {
        let http = ScriptedHttp::replying([streaming(HELLO)]);
        let (result, events) = stream_with(&transport(&http)).await;
        assert_eq!(
            result.unwrap().content,
            ["hel", "lo", "end"].map(Content::text)
        );
        assert_eq!(
            events,
            ["hel", "lo", "end"].map(|text| StreamEvent::Delta(text.into()))
        );
    }

    #[tokio::test]
    async fn posts_url_body_and_headers_with_auth_last() {
        let http = ScriptedHttp::replying([streaming(HELLO)]);
        stream_with(&transport(&http)).await.0.unwrap();
        let sent = http.requests().remove(0);
        assert_eq!(sent.url, "https://api.test/x");
        assert_eq!(sent.body, json!({"a": 1}));
        assert_eq!(
            sent.headers,
            [("version".into(), "1".into()), ("key".into(), "key".into())]
        );
    }

    #[tokio::test]
    async fn retries_overloaded_then_succeeds() {
        let http = ScriptedHttp::replying([Scripted::Failed(529), streaming(HELLO)]);
        assert!(stream_with(&transport(&http)).await.0.is_ok());
        assert_eq!(http.requests().len(), 2);
    }

    #[tokio::test]
    async fn retries_transient_send_errors() {
        let http = ScriptedHttp::replying([
            Scripted::Unsent(SendError::Transient("reset".into())),
            streaming(HELLO),
        ]);
        assert!(stream_with(&transport(&http)).await.0.is_ok());
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let http = ScriptedHttp::replying((0..MAX_ATTEMPTS).map(|_| Scripted::Failed(500)));
        let error = stream_with(&transport(&http)).await.0.unwrap_err();
        assert_eq!(error.to_string(), "API error 500: nope");
        assert_eq!(http.requests().len(), MAX_ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn does_not_retry_client_errors() {
        let http = ScriptedHttp::replying([Scripted::Failed(400)]);
        assert!(stream_with(&transport(&http)).await.0.is_err());
        assert_eq!(http.requests().len(), 1);
    }

    #[tokio::test]
    async fn waits_before_retrying() {
        let http = ScriptedHttp::replying([Scripted::Failed(529), streaming(HELLO)]);
        let timer = instant_timer();
        let transport = Transport::new(
            Box::new(http.clone()),
            Box::new(credentials(Credential::ApiKey("key".into()))),
            Box::new(timer.clone()),
        );
        stream_with(&transport).await.0.unwrap();
        assert_eq!(timer.sleep.arguments, [Duration::from_millis(500)]);
    }

    #[tokio::test]
    async fn refreshes_credentials_for_each_attempt() {
        let http = ScriptedHttp::replying([Scripted::Failed(529), streaming(HELLO)]);
        let credentials = CredentialsSpy::default();
        credentials.credential.returns.set([
            Ok(Credential::Bearer("one".into())),
            Ok(Credential::Bearer("two".into())),
        ]);
        let transport = Transport::new(
            Box::new(http.clone()),
            Box::new(credentials),
            Box::new(instant_timer()),
        );
        stream_with(&transport).await.0.unwrap();
        let tokens: Vec<_> = http
            .requests()
            .into_iter()
            .map(|r| r.headers[1].1.clone())
            .collect();
        assert_eq!(tokens, ["one", "two"]);
    }

    #[tokio::test]
    async fn credential_failure_is_an_error() {
        let credentials = CredentialsSpy::default();
        credentials
            .credential
            .returns
            .set([Err(anyhow!("signed out"))]);
        let transport = Transport::new(
            Box::new(ScriptedHttp::default()),
            Box::new(credentials),
            Box::new(instant_timer()),
        );
        assert!(stream_with(&transport).await.0.is_err());
    }

    #[tokio::test]
    async fn decoder_error_is_an_error() {
        let http = ScriptedHttp::replying([streaming("data: bad\n\n")]);
        let error = stream_with(&transport(&http)).await.0.unwrap_err();
        assert_eq!(error.to_string(), "bad payload");
    }

    #[tokio::test]
    async fn stream_ending_early_is_an_error() {
        let http = ScriptedHttp::replying([streaming("data: hel\n\n")]);
        let error = stream_with(&transport(&http)).await.0.unwrap_err();
        assert_eq!(error.to_string(), "stream ended early");
    }

    #[tokio::test]
    async fn read_error_is_an_error() {
        let http = ScriptedHttp::replying([Scripted::Body(alloc::vec![Err(
            std::io::Error::other("reset")
        )])]);
        let error = stream_with(&transport(&http)).await.0.unwrap_err();
        assert_eq!(error.to_string(), "reading response stream");
    }

    #[tokio::test]
    async fn stops_reading_once_the_decoder_is_done() {
        let trailing = alloc::format!("{HELLO}data: bad\n\n");
        let http = ScriptedHttp::replying([
            chunked(&trailing, trailing.len()),
            chunked(&trailing, HELLO.len()),
        ]);
        let transport = transport(&http);
        assert!(stream_with(&transport).await.0.is_err());
        assert!(stream_with(&transport).await.0.is_ok());
    }
}
