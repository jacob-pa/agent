mod accumulator;
mod request;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{CredentialSources, Profile};
use crate::config::AgentConfig;
use crate::conversation::{Message, ToolSpec};
use crate::model::{EventSink, Model, Response};
use crate::platform::credentials::Credential;
use crate::transport::{ApiRequest, Transport};
use accumulator::Accumulator;

pub const PROFILE: Profile = Profile {
    default_api_base: "https://api.openai.com/v1",
    credentials: CredentialSources {
        label: "OpenAI",
        api_key_variables: &["OPENAI_API_KEY"],
        bearer_token_variable: None,
    },
    ca_certificate_variable: "OPENAI_CA_CERT",
    build_model: |config, transport| Box::new(OpenAi::new(transport, config)),
};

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
        let request = ApiRequest {
            url: self.url(),
            headers: Vec::new(),
            auth_header,
            body: request::body(&self.config, messages, tools),
        };
        self.transport.stream::<Accumulator>(&request, events).await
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

fn auth_header(credential: Credential) -> (String, String) {
    let (Credential::ApiKey(secret) | Credential::Bearer(secret)) = credential;
    ("authorization".into(), format!("Bearer {secret}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use ui_protocol::BlockKind;

    use super::*;
    use crate::config::test_agent_config;
    use crate::conversation::Content;
    use crate::model::StopReason;
    use crate::model::StreamEvent;
    use crate::providers::Provider;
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
            auth_header(Credential::Bearer("t".into())),
            ("authorization".into(), "Bearer t".into())
        );
    }
}
