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
    default_api_base: "https://generativelanguage.googleapis.com/v1beta",
    credentials: CredentialSources {
        label: "Gemini",
        api_key_variables: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        bearer_token_variable: None,
    },
    ca_certificate_variable: "GEMINI_CA_CERT",
    build_model: |config, transport| Box::new(Gemini::new(transport, config)),
};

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
        let request = ApiRequest {
            url: self.url(),
            headers: Vec::new(),
            auth_header,
            body: request::body(&self.config, messages, tools),
        };
        self.transport.stream::<Accumulator>(&request, events).await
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

fn auth_header(credential: Credential) -> (String, String) {
    match credential {
        Credential::ApiKey(key) => ("x-goog-api-key".into(), key),
        Credential::Bearer(token) => ("authorization".into(), format!("Bearer {token}")),
    }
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
            auth_header(Credential::Bearer("t".into())),
            ("authorization".into(), "Bearer t".into())
        );
    }
}
