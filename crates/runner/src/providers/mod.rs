pub mod anthropic;
pub mod gemini;
pub mod openai;

use alloc::boxed::Box;

use serde::{Deserialize, Serialize};

use crate::config::AgentConfig;
use crate::model::Model;
use crate::transport::Transport;
use anthropic::Anthropic;
use gemini::Gemini;
use openai::OpenAi;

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

pub fn build_model(config: AgentConfig, transport: Transport) -> Box<dyn Model> {
    match config.provider {
        Provider::Anthropic => Box::new(Anthropic::new(transport, config)),
        Provider::OpenAi => Box::new(OpenAi::new(transport, config)),
        Provider::Gemini => Box::new(Gemini::new(transport, config)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_agent_config;
    use crate::conversation::Message;
    use crate::transport::testing::{RecordingSink, Scripted, ScriptedHttp, transport};

    async fn url_called_for(provider: Provider) -> alloc::string::String {
        let http = ScriptedHttp::replying([Scripted::Failed(400)]);
        let config = crate::config::AgentConfig {
            provider,
            ..test_agent_config()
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
}
