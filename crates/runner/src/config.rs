use llm::config::LlmConfig;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentConfig {
    #[serde(flatten)]
    pub llm: LlmConfig,
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
    #[serde(default)]
    pub shutdown_tool: bool,
}

fn default_max_steps_per_turn() -> u32 {
    100
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parsed(extra: serde_json::Value) -> AgentConfig {
        let mut fields = json!({
            "model": "m", "max_tokens": 1, "thinking_display": "omitted", "system_prompt": "s"
        });
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(fields).unwrap()
    }

    #[test]
    fn model_settings_sit_beside_the_agents_own() {
        let config = parsed(json!({"max_steps_per_turn": 7}));
        assert_eq!(config.llm.model, "m");
        assert_eq!(config.llm.max_tokens, 1);
        assert_eq!(config.max_steps_per_turn, 7);
    }

    #[test]
    fn the_shutdown_tool_is_off_unless_turned_on() {
        assert!(!parsed(json!({})).shutdown_tool);
        assert!(parsed(json!({"shutdown_tool": true})).shutdown_tool);
    }

    #[test]
    fn max_steps_per_turn_defaults_to_a_hundred() {
        assert_eq!(parsed(json!({})).max_steps_per_turn, 100);
    }
}
