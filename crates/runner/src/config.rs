use alloc::string::String;

use serde::Deserialize;

use crate::providers::Provider;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentConfig {
    #[serde(default)]
    pub provider: Provider,
    pub model: String,
    pub max_tokens: u32,
    #[serde(default)]
    pub effort: Option<String>,
    pub thinking_display: String,
    pub system_prompt: String,
    #[serde(default)]
    pub fallbacks: bool,
    #[serde(default)]
    pub api_base: Option<String>,
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
}

impl AgentConfig {
    pub fn api_base(&self) -> &str {
        self.api_base
            .as_deref()
            .unwrap_or(self.provider.profile().default_api_base)
    }
}

fn default_max_steps_per_turn() -> u32 {
    100
}

#[cfg(test)]
pub fn test_agent_config() -> AgentConfig {
    AgentConfig {
        provider: Provider::Anthropic,
        model: "test-model".into(),
        max_tokens: 100,
        effort: Some("low".into()),
        thinking_display: "summarized".into(),
        system_prompt: "be brief".into(),
        fallbacks: false,
        api_base: Some("https://api.test/".into()),
        max_steps_per_turn: 100,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn required_fields() -> serde_json::Value {
        json!({
            "model": "m", "max_tokens": 1, "thinking_display": "omitted", "system_prompt": "s"
        })
    }

    fn parsed(extra: serde_json::Value) -> AgentConfig {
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
    fn effort_and_fallbacks_are_optional() {
        let config = parsed(json!({}));
        assert_eq!(config.effort, None);
        assert!(!config.fallbacks);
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

    #[test]
    fn max_steps_per_turn_defaults_to_a_hundred() {
        assert_eq!(parsed(json!({})).max_steps_per_turn, 100);
    }
}
