mod accumulator;
mod content;
mod request;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::Context;
use serde_json::Value;

use crate::config::AgentConfig;
use crate::conversation::{Message, ToolSpec};
use crate::credentials::AuthHeader;
use crate::model::{EventSink, Model, Response, StopReason, StreamEvent};
use crate::transport::{Request, StreamDecoder, Transport};
use accumulator::{Accumulator, Reply};

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub struct Anthropic {
    transport: Transport,
    config: AgentConfig,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Model for Anthropic {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let request = self.request(messages, tools);
        self.transport.stream::<Decoder>(&request, events).await
    }
}

impl Anthropic {
    pub fn new(transport: Transport, config: AgentConfig) -> Self {
        Self { transport, config }
    }

    fn request(&self, messages: &[Message], tools: &[ToolSpec]) -> Request {
        Request {
            url: self.url(),
            headers: self.headers(),
            auth: auth_header,
            body: request::body(&self.config, messages, tools),
        }
    }

    fn url(&self) -> String {
        format!(
            "{}/v1/messages",
            self.config.api_base().trim_end_matches('/')
        )
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![("anthropic-version".into(), API_VERSION.into())];
        if self.config.fallbacks {
            headers.push(("anthropic-beta".into(), FALLBACK_BETA.into()));
        }
        headers
    }
}

fn auth_header(header: AuthHeader) -> (String, String) {
    match header {
        AuthHeader::ApiKey(key) => ("x-api-key".into(), key),
        AuthHeader::Bearer(token) => ("authorization".into(), format!("Bearer {token}")),
    }
}

#[derive(Default)]
struct Decoder(Accumulator);

impl StreamDecoder for Decoder {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        let event: Value =
            serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
        Ok(self.0.handle(&event)?.into_iter().collect())
    }

    fn is_done(&self) -> bool {
        self.0.is_done()
    }

    fn finish(self) -> anyhow::Result<Response> {
        Ok(response(self.0.finish()?))
    }
}

fn response(reply: Reply) -> Response {
    Response {
        stop_reason: reply
            .stop_reason
            .map(|reason| stop_reason(reason, reply.stop_details.as_ref())),
        content: content::from_api(reply.blocks),
    }
}

fn stop_reason(reason: String, details: Option<&Value>) -> StopReason {
    match reason.as_str() {
        "end_turn" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "pause_turn" => StopReason::PauseTurn,
        "refusal" => StopReason::Refusal {
            category: refusal_category(details),
        },
        _ => StopReason::Other(reason),
    }
}

fn refusal_category(details: Option<&Value>) -> Option<String> {
    details?["category"].as_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use protocol::BlockKind;
    use serde_json::json;

    use super::*;
    use crate::config::test_agent_config;
    use crate::conversation::Content;
    use crate::transport::testing::{RecordingSink, ScriptedHttp, streaming, transport};

    const HELLO_STREAM: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"m\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    fn anthropic(http: &ScriptedHttp, config: AgentConfig) -> Anthropic {
        Anthropic::new(transport(http), config)
    }

    async fn stream_with(model: &Anthropic) -> (anyhow::Result<Response>, Vec<StreamEvent>) {
        let sink = RecordingSink::default();
        let result = model.stream(&[Message::user_text("hi")], &[], &sink).await;
        (result, sink.events())
    }

    #[tokio::test]
    async fn streams_response_and_events() {
        let http = ScriptedHttp::replying([streaming(HELLO_STREAM)]);
        let (result, events) = stream_with(&anthropic(&http, test_agent_config())).await;
        let response = result.unwrap();
        assert_eq!(response.content, [Content::text("Hello")]);
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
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
        let http = ScriptedHttp::replying([streaming(HELLO_STREAM)]);
        stream_with(&anthropic(&http, test_agent_config()))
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
        let http = ScriptedHttp::replying([streaming(HELLO_STREAM)]);
        let config = AgentConfig {
            fallbacks: true,
            ..test_agent_config()
        };
        stream_with(&anthropic(&http, config)).await.0.unwrap();
        let headers = http.requests().remove(0).headers;
        assert!(headers.contains(&("anthropic-beta".into(), FALLBACK_BETA.into())));
    }

    #[tokio::test]
    async fn bad_payload_is_an_error() {
        let http = ScriptedHttp::replying([streaming("data: not json\n\n")]);
        let error = stream_with(&anthropic(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert!(error.to_string().starts_with("bad SSE payload"));
    }

    #[tokio::test]
    async fn stream_ending_early_is_an_error() {
        let http = ScriptedHttp::replying([streaming("data: {\"type\":\"ping\"}\n\n")]);
        let error = stream_with(&anthropic(&http, test_agent_config()))
            .await
            .0
            .unwrap_err();
        assert_eq!(error.to_string(), "stream ended before message_stop");
    }

    #[test]
    fn url_trims_trailing_slash() {
        let config = AgentConfig {
            api_base: Some("http://h//".into()),
            ..test_agent_config()
        };
        assert_eq!(
            anthropic(&ScriptedHttp::default(), config).url(),
            "http://h/v1/messages"
        );
    }

    #[test]
    fn api_key_header() {
        assert_eq!(
            auth_header(AuthHeader::ApiKey("k".into())),
            ("x-api-key".into(), "k".into())
        );
    }

    #[test]
    fn bearer_header() {
        assert_eq!(
            auth_header(AuthHeader::Bearer("t".into())),
            ("authorization".into(), "Bearer t".into())
        );
    }

    #[test]
    fn stop_reasons_are_mapped() {
        let mapped: Vec<StopReason> = ["end_turn", "tool_use", "max_tokens", "pause_turn", "other"]
            .into_iter()
            .map(|reason| stop_reason(reason.into(), None))
            .collect();
        assert_eq!(
            mapped,
            [
                StopReason::EndTurn,
                StopReason::ToolUse,
                StopReason::MaxTokens,
                StopReason::PauseTurn,
                StopReason::Other("other".into())
            ]
        );
    }

    #[test]
    fn refusal_carries_its_category() {
        assert_eq!(
            stop_reason("refusal".into(), Some(&json!({"category": "cyber"}))),
            StopReason::Refusal {
                category: Some("cyber".into())
            }
        );
    }

    #[test]
    fn refusal_without_details_has_no_category() {
        assert_eq!(
            stop_reason("refusal".into(), None),
            StopReason::Refusal { category: None }
        );
    }

    #[test]
    fn missing_stop_reason_stays_missing() {
        let reply = Reply::default();
        assert_eq!(response(reply).stop_reason, None);
    }
}
