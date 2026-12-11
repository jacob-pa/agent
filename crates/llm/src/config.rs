use alloc::string::String;

use serde::{Deserialize, Serialize};

use crate::providers::Provider;

const DEFAULT_MAX_TOKENS: u32 = 32_000;
const DEFAULT_SYSTEM_PROMPT: &str = "You are a helpful assistant running as an agent. Answer the user's messages directly and concisely.";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LlmConfig {
    #[serde(default)]
    pub provider: Provider,
    pub model: String,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub thinking_display: ThinkingDisplay,
    #[serde(default = "default_system_prompt")]
    pub system_prompt: String,
    #[serde(default = "default_fallbacks")]
    pub fallbacks: bool,
    #[serde(default)]
    pub api_base: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingDisplay {
    #[default]
    Summarized,
    Omitted,
}

fn default_max_tokens() -> u32 {
    DEFAULT_MAX_TOKENS
}

fn default_system_prompt() -> String {
    DEFAULT_SYSTEM_PROMPT.into()
}

fn default_fallbacks() -> bool {
    true
}

impl LlmConfig {
    pub fn api_base(&self) -> &str {
        self.api_base
            .as_deref()
            .unwrap_or(self.provider.profile().default_api_base)
    }
}

#[cfg(test)]
pub fn test_llm_config() -> LlmConfig {
    LlmConfig {
        provider: Provider::Anthropic,
        model: "test-model".into(),
        max_tokens: 100,
        effort: Some("low".into()),
        thinking_display: ThinkingDisplay::Summarized,
        system_prompt: "be brief".into(),
        fallbacks: false,
        api_base: Some("https://api.test/".into()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn required_fields() -> serde_json::Value {
        json!({"model": "m"})
    }

    fn parsed(extra: serde_json::Value) -> LlmConfig {
        let mut fields = required_fields();
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(fields).unwrap()
    }

    #[test]
    fn provider_defaults_to_anthropic() {
        assert_eq!(parsed(json!({})).provider, Provider::Anthropic);
    }

    #[test]
    fn provider_is_read_by_name() {
        assert_eq!(
            parsed(json!({"provider": "openai"})).provider,
            Provider::OpenAi
        );
    }

    #[test]
    fn only_the_model_is_required() {
        let config = parsed(json!({}));
        assert_eq!(config.model, "m");
        assert_eq!(config.max_tokens, DEFAULT_MAX_TOKENS);
        assert_eq!(config.effort, None);
        assert_eq!(config.thinking_display, ThinkingDisplay::Summarized);
        assert_eq!(config.system_prompt, DEFAULT_SYSTEM_PROMPT);
        assert!(config.fallbacks);
        assert_eq!(config.api_base, None);
    }

    #[test]
    fn a_config_without_a_model_is_refused() {
        assert!(serde_json::from_value::<LlmConfig>(json!({})).is_err());
    }

    #[test]
    fn the_defaults_can_be_overridden() {
        let config = parsed(json!({
            "max_tokens": 7, "thinking_display": "omitted", "system_prompt": "s", "fallbacks": false
        }));
        assert_eq!(config.max_tokens, 7);
        assert_eq!(config.thinking_display, ThinkingDisplay::Omitted);
        assert_eq!(config.system_prompt, "s");
        assert!(!config.fallbacks);
    }

    #[test]
    fn an_unknown_thinking_display_is_refused() {
        let mut fields = required_fields();
        fields["thinking_display"] = json!("summarised");
        assert!(serde_json::from_value::<LlmConfig>(fields).is_err());
    }

    #[test]
    fn api_base_defaults_to_the_providers_own() {
        let config = parsed(json!({"provider": "gemini"}));
        assert_eq!(
            config.api_base(),
            Provider::Gemini.profile().default_api_base
        );
    }

    #[test]
    fn api_base_can_be_overridden() {
        let config = parsed(json!({"provider": "openai", "api_base": "http://local/v1"}));
        assert_eq!(config.api_base(), "http://local/v1");
    }
}
