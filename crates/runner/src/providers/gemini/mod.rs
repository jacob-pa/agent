mod accumulator;
mod request;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::config::AgentConfig;
use crate::conversation::{Message, ToolSpec};
use crate::credentials::AuthHeader;
use crate::model::{EventSink, Model, Response, StreamEvent};
use crate::transport::{Request, StreamDecoder, Transport};
use accumulator::Accumulator;

pub struct Gemini {
    transport: Transport,
    config: AgentConfig,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Model for Gemini {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let request = Request {
            url: self.url(),
            headers: Vec::new(),
            auth: auth_header,
            body: request::body(&self.config, messages, tools),
        };
        self.transport.stream::<Decoder>(&request, events).await
    }
}

impl Gemini {
    pub fn new(transport: Transport, config: AgentConfig) -> Self {
        Self { transport, config }
    }

    fn url(&self) -> String {
        format!(
            "{}/models/{}:streamGenerateContent?alt=sse",
            self.config.api_base().trim_end_matches('/'),
            self.config.model
        )
    }
}

fn auth_header(header: AuthHeader) -> (String, String) {
    match header {
        AuthHeader::ApiKey(key) => ("x-goog-api-key".into(), key),
        AuthHeader::Bearer(token) => ("authorization".into(), format!("Bearer {token}")),
    }
}

// The stream has no end marker: it ends when the server closes it.
#[derive(Default)]
struct Decoder(Accumulator);

impl StreamDecoder for Decoder {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        self.0.handle(payload)
    }

    fn is_done(&self) -> bool {
        false
    }

    fn finish(self) -> anyhow::Result<Response> {
        self.0.finish()
    }
}

#[cfg(test)]
mod tests {
    use protocol::BlockKind;
    use serde_json::json;

    use super::*;
    use crate::config::test_agent_config;
    use crate::conversation::{Content, Provider};
    use crate::model::StopReason;
    use crate::transport::testing::{RecordingSink, ScriptedHttp, sse, streaming, transport};

    fn config() -> AgentConfig {
        AgentConfig {
            provider: Provider::Gemini,
            api_base: Some("https://api.test/v1beta/".into()),
            ..test_agent_config()
        }
    }

    fn hello_stream() -> String {
        sse(&[
            json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "Hel"}]}}]}),
            json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "lo"}]}, "finishReason": "STOP"}]}),
            json!({"usageMetadata": {"totalTokenCount": 3}}),
        ])
    }

    #[tokio::test]
    async fn streams_a_reply_until_the_server_closes_it() {
        let http = ScriptedHttp::replying([streaming(&hello_stream())]);
        let model = Gemini::new(transport(&http), config());
        let sink = RecordingSink::default();
        let response = model
            .stream(&[Message::user_text("hi")], &[], &sink)
            .await
            .unwrap();
        assert_eq!(response.content, [Content::text("Hello")]);
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
        assert_eq!(sink.events()[0], StreamEvent::BlockStart(BlockKind::Text));
    }

    #[tokio::test]
    async fn posts_to_stream_generate_content_with_an_api_key_header() {
        let http = ScriptedHttp::replying([streaming(&hello_stream())]);
        let model = Gemini::new(transport(&http), config());
        model
            .stream(&[Message::user_text("hi")], &[], &RecordingSink::default())
            .await
            .unwrap();
        let request = http.requests().remove(0);
        assert_eq!(
            request.url,
            "https://api.test/v1beta/models/test-model:streamGenerateContent?alt=sse"
        );
        assert_eq!(request.headers, [("x-goog-api-key".into(), "key".into())]);
        assert_eq!(
            request.body["contents"],
            json!([{"role": "user", "parts": [{"text": "hi"}]}])
        );
    }

    #[test]
    fn bearer_token_uses_the_authorization_header() {
        assert_eq!(
            auth_header(AuthHeader::Bearer("t".into())),
            ("authorization".into(), "Bearer t".into())
        );
    }
}
