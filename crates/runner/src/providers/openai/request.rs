use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde_json::{Map, Value, json};

use crate::config::AgentConfig;
use crate::conversation::{Content, Message, Role, ToolCall, ToolResult, ToolSpec};

pub fn body(config: &AgentConfig, messages: &[Message], tools: &[ToolSpec]) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model));
    body.insert("max_completion_tokens".into(), json!(config.max_tokens));
    body.insert("stream".into(), json!(true));
    body.insert("messages".into(), json!(api_messages(config, messages)));
    if let Some(effort) = &config.effort {
        body.insert("reasoning_effort".into(), json!(effort));
    }
    if !tools.is_empty() {
        body.insert("tools".into(), json!(tool_definitions(tools)));
    }
    Value::Object(body)
}

fn api_messages(config: &AgentConfig, messages: &[Message]) -> Vec<Value> {
    let system = json!({"role": "system", "content": config.system_prompt});
    let conversation = messages.iter().flat_map(message_to_api);
    core::iter::once(system).chain(conversation).collect()
}

fn message_to_api(message: &Message) -> Vec<Value> {
    match message.role {
        Role::User => user_messages(&message.content),
        Role::Assistant => assistant_message(&message.content).into_iter().collect(),
    }
}

// Tool results must directly follow the assistant message that asked for them, so they come
// before any text the user sent alongside.
fn user_messages(content: &[Content]) -> Vec<Value> {
    let mut messages: Vec<Value> = tool_results(content).map(tool_message).collect();
    let text = joined_text(content);
    if !text.is_empty() {
        messages.push(json!({"role": "user", "content": text}));
    }
    messages
}

// Thinking and other providers' blocks have no place in this API, so only text and tool calls
// are sent back.
fn assistant_message(content: &[Content]) -> Option<Value> {
    let text = joined_text(content);
    let calls: Vec<Value> = tool_calls(content).map(tool_call_to_api).collect();
    if text.is_empty() && calls.is_empty() {
        return None;
    }
    let mut message = json!({"role": "assistant", "content": non_empty(text)});
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    Some(message)
}

fn joined_text(content: &[Content]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            Content::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn non_empty(text: String) -> Value {
    match text.is_empty() {
        true => Value::Null,
        false => Value::String(text),
    }
}

fn tool_calls(content: &[Content]) -> impl Iterator<Item = &ToolCall> {
    content.iter().filter_map(|block| match block {
        Content::ToolCall(call) => Some(call),
        _ => None,
    })
}

fn tool_results(content: &[Content]) -> impl Iterator<Item = &ToolResult> {
    content.iter().filter_map(|block| match block {
        Content::ToolResult(result) => Some(result),
        _ => None,
    })
}

fn tool_call_to_api(call: &ToolCall) -> Value {
    json!({
        "id": call.id,
        "type": "function",
        "function": {"name": call.name, "arguments": call.input.to_string()},
    })
}

// The API has no error flag on a tool result, so the output says so itself.
fn tool_message(result: &ToolResult) -> Value {
    let content = match result.is_error {
        true => format!("Error: {}", result.output),
        false => result.output.clone(),
    };
    json!({"role": "tool", "tool_call_id": result.call_id, "content": content})
}

fn tool_definitions(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::config::test_agent_config;
    use crate::conversation::ProviderFields;
    use crate::providers::Provider;

    fn call(id: &str) -> Content {
        Content::ToolCall(ToolCall {
            id: id.into(),
            name: "echo".into(),
            input: json!({"x": 1}),
            extra: None,
        })
    }

    fn result(id: &str, is_error: bool) -> Content {
        Content::ToolResult(ToolResult {
            call_id: id.into(),
            name: "echo".into(),
            output: "out".into(),
            is_error,
        })
    }

    fn sent(messages: &[Message]) -> Vec<Value> {
        body(&test_agent_config(), messages, &[])["messages"]
            .as_array()
            .unwrap()[1..]
            .to_vec()
    }

    #[test]
    fn body_carries_config() {
        let body = body(&test_agent_config(), &[], &[]);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_completion_tokens"], 100);
        assert_eq!(body["stream"], true);
        assert_eq!(body["reasoning_effort"], "low");
    }

    #[test]
    fn body_omits_effort_when_unset() {
        let config = AgentConfig {
            effort: None,
            ..test_agent_config()
        };
        assert!(body(&config, &[], &[]).get("reasoning_effort").is_none());
    }

    #[test]
    fn system_prompt_comes_first() {
        let body = body(&test_agent_config(), &[Message::user_text("hi")], &[]);
        assert_eq!(
            body["messages"],
            json!([
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"}
            ])
        );
    }

    #[test]
    fn tools_are_functions_with_parameters() {
        let tool = ToolSpec {
            name: "echo".into(),
            description: "Echoes".into(),
            input_schema: json!({"type": "object"}),
        };
        assert_eq!(
            body(&test_agent_config(), &[], &[tool])["tools"],
            json!([{"type": "function", "function": {
                "name": "echo", "description": "Echoes", "parameters": {"type": "object"}
            }}])
        );
    }

    #[test]
    fn body_omits_empty_tools() {
        assert!(body(&test_agent_config(), &[], &[]).get("tools").is_none());
    }

    #[test]
    fn assistant_text_blocks_are_joined() {
        let message = Message::assistant(vec![Content::text("a"), Content::text("b")]);
        assert_eq!(
            sent(&[message]),
            [json!({"role": "assistant", "content": "ab"})]
        );
    }

    #[test]
    fn assistant_tool_calls_carry_arguments_as_a_string() {
        let message = Message::assistant(vec![call("c1")]);
        assert_eq!(
            sent(&[message]),
            [json!({"role": "assistant", "content": null, "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "echo", "arguments": "{\"x\":1}"}}
            ]})]
        );
    }

    #[test]
    fn thinking_and_opaque_blocks_are_not_sent() {
        let message = Message::assistant(vec![
            Content::Thinking {
                text: "hm".into(),
                extra: Some(ProviderFields {
                    provider: Provider::Anthropic,
                    fields: Map::new(),
                }),
            },
            Content::Opaque {
                provider: Provider::OpenAi,
                data: json!({}),
            },
        ]);
        assert!(sent(&[message]).is_empty());
    }

    #[test]
    fn tool_results_alone_send_no_user_message() {
        let messages = sent(&[Message::user(vec![result("call_1", false)])]);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "tool");
    }

    #[test]
    fn tool_results_become_tool_messages_before_user_text() {
        let message = Message::user(vec![
            Content::text("also"),
            result("c1", false),
            result("c2", true),
        ]);
        assert_eq!(
            sent(&[message]),
            [
                json!({"role": "tool", "tool_call_id": "c1", "content": "out"}),
                json!({"role": "tool", "tool_call_id": "c2", "content": "Error: out"}),
                json!({"role": "user", "content": "also"}),
            ]
        );
    }
}
