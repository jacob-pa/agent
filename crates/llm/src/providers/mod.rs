pub mod anthropic;
mod api_model;
pub(crate) mod decoding;
pub mod gemini;
pub mod openai;
mod profile;

use alloc::boxed::Box;

use serde::{Deserialize, Serialize};

use crate::config::LlmConfig;
use crate::model::Model;
use crate::transport::Transport;
pub use profile::{CredentialSources, Profile};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "gemini")]
    Gemini,
}

impl Provider {
    pub fn profile(self) -> &'static Profile {
        match self {
            Provider::Anthropic => &anthropic::PROFILE,
            Provider::OpenAi => &openai::PROFILE,
            Provider::Gemini => &gemini::PROFILE,
        }
    }
}

pub fn build_model(config: LlmConfig, transport: Transport) -> Box<dyn Model> {
    (config.provider.profile().build_model)(config, transport)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::test_llm_config;
    use crate::conversation::Message;
    use crate::transport::testing::{RecordingSink, Scripted, ScriptedHttp, transport};

    async fn url_called_for(provider: Provider) -> alloc::string::String {
        let http = ScriptedHttp::replying([Scripted::Failed(400)]);
        let config = LlmConfig {
            provider,
            ..test_llm_config()
        };
        let _ = build_model(config, transport(&http))
            .stream(&[Message::user_text("hi")], &[], &RecordingSink::default())
            .await;
        http.requests().remove(0).url
    }

    #[tokio::test]
    async fn the_configured_provider_is_called() {
        assert!(
            url_called_for(Provider::Anthropic)
                .await
                .ends_with("/v1/messages")
        );
        assert!(
            url_called_for(Provider::OpenAi)
                .await
                .ends_with("/chat/completions")
        );
        assert!(
            url_called_for(Provider::Gemini)
                .await
                .ends_with(":streamGenerateContent?alt=sse")
        );
    }

    #[test]
    fn provider_names_in_config_and_records() {
        assert_eq!(json!(Provider::Anthropic), "anthropic");
        assert_eq!(json!(Provider::OpenAi), "openai");
        assert_eq!(json!(Provider::Gemini), "gemini");
    }

    #[test]
    fn provider_defaults_to_anthropic() {
        assert_eq!(Provider::default(), Provider::Anthropic);
    }

    #[test]
    fn each_provider_defaults_to_its_own_api() {
        assert_eq!(
            Provider::Anthropic.profile().default_api_base,
            "https://api.anthropic.com"
        );
        assert_eq!(
            Provider::OpenAi.profile().default_api_base,
            "https://api.openai.com/v1"
        );
        assert_eq!(
            Provider::Gemini.profile().default_api_base,
            "https://generativelanguage.googleapis.com/v1beta"
        );
    }

    #[test]
    fn only_anthropic_takes_a_bearer_token() {
        assert_eq!(
            Provider::Anthropic
                .profile()
                .credentials
                .bearer_token_variable,
            Some("ANTHROPIC_AUTH_TOKEN")
        );
        for provider in [Provider::OpenAi, Provider::Gemini] {
            assert_eq!(provider.profile().credentials.bearer_token_variable, None);
        }
    }

    #[test]
    fn gemini_prefers_its_own_key_over_googles() {
        assert_eq!(
            Provider::Gemini.profile().credentials.api_key_variables,
            ["GEMINI_API_KEY", "GOOGLE_API_KEY"]
        );
    }
}
