use alloc::string::String;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentConfig {
    pub model: String,
    pub max_tokens: u32,
    pub effort: String,
    pub thinking_display: String,
    pub system_prompt: String,
    pub fallbacks: bool,
    #[serde(default = "default_api_base")]
    pub api_base: String,
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
}

fn default_api_base() -> String {
    "https://api.anthropic.com".into()
}

fn default_max_steps_per_turn() -> u32 {
    100
}

#[cfg(test)]
pub fn test_agent_config() -> AgentConfig {
    AgentConfig {
        model: "test-model".into(),
        max_tokens: 100,
        effort: "low".into(),
        thinking_display: "summarized".into(),
        system_prompt: "be brief".into(),
        fallbacks: false,
        api_base: "https://api.test/".into(),
        max_steps_per_turn: 100,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn required_fields() -> serde_json::Value {
        json!({
            "model": "m", "max_tokens": 1, "effort": "low",
            "thinking_display": "omitted", "system_prompt": "s", "fallbacks": false
        })
    }

    #[test]
    fn api_base_defaults_to_anthropic() {
        let config: AgentConfig = serde_json::from_value(required_fields()).unwrap();
        assert_eq!(config.api_base, "https://api.anthropic.com");
    }

    #[test]
    fn max_steps_per_turn_defaults_to_a_hundred() {
        let config: AgentConfig = serde_json::from_value(required_fields()).unwrap();
        assert_eq!(config.max_steps_per_turn, 100);
    }
}
