use alloc::vec::Vec;

use serde_json::{Map, Value, json};

use crate::config::LlmConfig;
use crate::conversation::{Message, ToolSpec};

pub fn body(config: &LlmConfig, messages: &[Message], tools: &[ToolSpec]) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model));
    body.insert("max_tokens".into(), json!(config.max_tokens));
    body.insert("stream".into(), json!(true));
    body.insert("system".into(), json!(config.system_prompt));
    body.insert("messages".into(), json!(super::content::to_api(messages)));
    body.insert(
        "thinking".into(),
        json!({ "type": "adaptive", "display": config.thinking_display }),
    );
    if let Some(effort) = &config.effort {
        body.insert("output_config".into(), json!({ "effort": effort }));
    }
    body.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    if !tools.is_empty() {
        body.insert("tools".into(), json!(tool_definitions(tools)));
    }
    if config.fallbacks {
        body.insert("fallbacks".into(), json!("default"));
    }
    Value::Object(body)
}

fn tool_definitions(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.input_schema,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ThinkingDisplay, test_llm_config};

    fn echo_tool() -> ToolSpec {
        ToolSpec {
            name: "echo".into(),
            description: "Echoes".into(),
            input_schema: json!({"type": "object"}),
        }
    }

    #[test]
    fn body_carries_config() {
        let body = body(&test_llm_config(), &[], &[]);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_tokens"], 100);
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"], "be brief");
        assert_eq!(
            body["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
        assert_eq!(body["output_config"], json!({"effort": "low"}));
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn omitted_thinking_is_sent_by_name() {
        let config = LlmConfig {
            thinking_display: ThinkingDisplay::Omitted,
            ..test_llm_config()
        };
        assert_eq!(body(&config, &[], &[])["thinking"]["display"], "omitted");
    }

    #[test]
    fn body_omits_effort_when_unset() {
        let config = LlmConfig {
            effort: None,
            ..test_llm_config()
        };
        assert!(body(&config, &[], &[]).get("output_config").is_none());
    }

    #[test]
    fn body_includes_messages() {
        assert_eq!(
            body(&test_llm_config(), &[Message::user_text("hi")], &[])["messages"],
            json!([{"role": "user", "content": "hi"}])
        );
    }

    #[test]
    fn body_omits_empty_tools() {
        assert!(body(&test_llm_config(), &[], &[]).get("tools").is_none());
    }

    #[test]
    fn body_includes_tools_with_input_schema() {
        assert_eq!(
            body(&test_llm_config(), &[], &[echo_tool()])["tools"],
            json!([{"name": "echo", "description": "Echoes", "input_schema": {"type": "object"}}])
        );
    }

    #[test]
    fn body_omits_fallbacks_when_disabled() {
        assert!(
            body(&test_llm_config(), &[], &[])
                .get("fallbacks")
                .is_none()
        );
    }

    #[test]
    fn body_requests_default_fallbacks_when_enabled() {
        let config = LlmConfig {
            fallbacks: true,
            ..test_llm_config()
        };
        assert_eq!(body(&config, &[], &[])["fallbacks"], "default");
    }
}
