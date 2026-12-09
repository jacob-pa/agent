use alloc::vec::Vec;

use serde_json::{Map, Value, json};

use crate::config::AgentConfig;

pub fn body(config: &AgentConfig, messages: &[Value], tools: &[Value]) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model));
    body.insert("max_tokens".into(), json!(config.max_tokens));
    body.insert("stream".into(), json!(true));
    body.insert("system".into(), json!(config.system_prompt));
    body.insert("messages".into(), json!(sanitize_for_echo(messages)));
    body.insert(
        "thinking".into(),
        json!({ "type": "adaptive", "display": config.thinking_display }),
    );
    body.insert("output_config".into(), json!({ "effort": config.effort }));
    body.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    if !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools.to_vec()));
    }
    if config.fallbacks {
        body.insert("fallbacks".into(), json!("default"));
    }
    Value::Object(body)
}

fn sanitize_for_echo(messages: &[Value]) -> Vec<Value> {
    messages.iter().map(sanitize_message).collect()
}

fn sanitize_message(message: &Value) -> Value {
    let Some(fields) = message.as_object() else {
        return message.clone();
    };
    let Some(content) = fields.get("content").and_then(Value::as_array) else {
        return message.clone();
    };
    let Some(last_fallback) = content
        .iter()
        .rposition(|block| block["type"] == "fallback")
    else {
        return message.clone();
    };
    let mut sanitized = fields.clone();
    let kept = blocks_kept_after_fallback(content, last_fallback);
    sanitized.insert("content".into(), Value::Array(kept));
    Value::Object(sanitized)
}

fn blocks_kept_after_fallback(content: &[Value], last_fallback: usize) -> Vec<Value> {
    content
        .iter()
        .enumerate()
        .filter(|(index, block)| *index >= last_fallback || !is_unechoable_before_fallback(block))
        .map(|(_, block)| block.clone())
        .collect()
}

fn is_unechoable_before_fallback(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking" | "tool_use")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_agent_config;

    fn content_types(message: &Value) -> Vec<String> {
        message["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["type"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn body_carries_config() {
        let body = body(&test_agent_config(), &[], &[]);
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
    fn body_includes_messages() {
        let messages = [json!({"role": "user", "content": "hi"})];
        assert_eq!(
            body(&test_agent_config(), &messages, &[])["messages"],
            json!(messages)
        );
    }

    #[test]
    fn body_omits_empty_tools() {
        assert!(body(&test_agent_config(), &[], &[]).get("tools").is_none());
    }

    #[test]
    fn body_includes_tools() {
        let tools = [json!({"name": "t"})];
        assert_eq!(
            body(&test_agent_config(), &[], &tools)["tools"],
            json!(tools)
        );
    }

    #[test]
    fn body_omits_fallbacks_when_disabled() {
        assert!(
            body(&test_agent_config(), &[], &[])
                .get("fallbacks")
                .is_none()
        );
    }

    #[test]
    fn body_requests_default_fallbacks_when_enabled() {
        let config = AgentConfig {
            fallbacks: true,
            ..test_agent_config()
        };
        assert_eq!(body(&config, &[], &[])["fallbacks"], "default");
    }

    #[test]
    fn drops_unechoable_blocks_before_last_fallback() {
        let message = json!({"role": "assistant", "content": [
            {"type": "thinking"},
            {"type": "redacted_thinking"},
            {"type": "tool_use"},
            {"type": "text"},
            {"type": "fallback"},
            {"type": "thinking"},
            {"type": "text"}
        ]});
        assert_eq!(
            content_types(&sanitize_message(&message)),
            ["text", "fallback", "thinking", "text"]
        );
    }

    #[test]
    fn only_the_last_fallback_counts() {
        let message = json!({"role": "assistant", "content": [
            {"type": "fallback"},
            {"type": "thinking"},
            {"type": "fallback"},
            {"type": "tool_use"}
        ]});
        assert_eq!(
            content_types(&sanitize_message(&message)),
            ["fallback", "fallback", "tool_use"]
        );
    }

    #[test]
    fn message_without_fallback_is_unchanged() {
        let message =
            json!({"role": "assistant", "content": [{"type": "thinking"}, {"type": "text"}]});
        assert_eq!(sanitize_message(&message), message);
    }

    #[test]
    fn string_content_is_unchanged() {
        let message = json!({"role": "user", "content": "hi"});
        assert_eq!(sanitize_message(&message), message);
    }
}
