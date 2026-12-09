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

// Speaks the Chat Completions API, which OpenAI and most compatible servers (vLLM, Ollama,
// OpenRouter, LiteLLM) all offer.
pub struct OpenAi {
    transport: Transport,
    config: AgentConfig,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Model for OpenAi {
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

impl OpenAi {
    pub fn new(transport: Transport, config: AgentConfig) -> Self {
        Self { transport, config }
    }

    fn url(&self) -> String {
        format!(
            "{}/chat/completions",
            self.config.api_base().trim_end_matches('/')
        )
    }
}

fn auth_header(header: AuthHeader) -> (String, String) {
    let (AuthHeader::ApiKey(secret) | AuthHeader::Bearer(secret)) = header;
    ("authorization".into(), format!("Bearer {secret}"))
}

#[derive(Default)]
struct Decoder(Accumulator);

impl StreamDecoder for Decoder {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        self.0.handle(payload)
    }

    fn is_done(&self) -> bool {
        self.0.is_done()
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
            provider: Provider::OpenAi,
            api_base: Some("https://api.test/v1/".into()),
            ..test_agent_config()
        }
    }

    fn hello_stream() -> String {
        let mut stream = sse(&[
            json!({"choices": [{"index": 0, "delta": {"content": "Hel"}, "finish_reason": null}]}),
            json!({"choices": [{"index": 0, "delta": {"content": "lo"}, "finish_reason": "stop"}]}),
        ]);
        stream.push_str("data: [DONE]\n\n");
        stream
    }

    #[tokio::test]
    async fn streams_a_reply_from_chat_completions() {
        let http = ScriptedHttp::replying([streaming(&hello_stream())]);
        let model = OpenAi::new(transport(&http), config());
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
    async fn posts_to_chat_completions_with_a_bearer_key() {
        let http = ScriptedHttp::replying([streaming(&hello_stream())]);
        let model = OpenAi::new(transport(&http), config());
        model
            .stream(&[Message::user_text("hi")], &[], &RecordingSink::default())
            .await
            .unwrap();
        let request = http.requests().remove(0);
        assert_eq!(request.url, "https://api.test/v1/chat/completions");
        assert_eq!(
            request.headers,
            [("authorization".into(), "Bearer key".into())]
        );
        assert_eq!(
            request.body["messages"][1],
            json!({"role": "user", "content": "hi"})
        );
    }

    #[test]
    fn bearer_token_is_sent_the_same_way() {
        assert_eq!(
            auth_header(AuthHeader::Bearer("t".into())),
            ("authorization".into(), "Bearer t".into())
        );
    }
}
