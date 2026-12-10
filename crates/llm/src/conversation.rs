use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
pub use ui_protocol::Role;

use crate::providers::Provider;

const INVALID_INPUT_KEY: &str = "__invalid_json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<ProviderFields>,
    },
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<ProviderFields>,
    },
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    Opaque {
        provider: Provider,
        data: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<ProviderFields>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub call_id: String,
    pub name: String,
    pub output: String,
    pub is_error: bool,
}

// Echoed back only to the provider that attached them, and dropped for every other provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderFields {
    pub provider: Provider,
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self::user(vec![Content::text(text)])
    }

    pub fn user(content: Vec<Content>) -> Self {
        Self {
            role: Role::User,
            content,
            from: None,
        }
    }

    pub fn from_peer(peer: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            from: Some(peer.into()),
            ..Self::user_text(text)
        }
    }

    pub fn assistant(content: Vec<Content>) -> Self {
        Self {
            role: Role::Assistant,
            content,
            from: None,
        }
    }
}

pub fn as_sent(messages: &[Message]) -> Vec<Message> {
    let shown: Vec<Message> = messages.iter().map(with_origin_shown).collect();
    with_user_messages_joined(&shown)
}

// The APIs know only the user and the assistant, so a reply from another agent says in its text who sent it.
fn with_origin_shown(message: &Message) -> Message {
    let Some(peer) = &message.from else {
        return message.clone();
    };
    let header = alloc::format!("[Reply from agent \"{peer}\"]\n");
    let content = message.content.iter().map(|content| match content {
        Content::Text { text, extra } => Content::Text {
            text: alloc::format!("{header}{text}"),
            extra: extra.clone(),
        },
        other => other.clone(),
    });
    Message {
        content: content.collect(),
        ..message.clone()
    }
}

// A message read mid-turn lands right after the tool results, so two user messages can follow each
// other. Some APIs reject that, so each request sees them as one; the session keeps them apart.
fn with_user_messages_joined(messages: &[Message]) -> Vec<Message> {
    let mut joined: Vec<Message> = Vec::with_capacity(messages.len());
    for message in messages {
        match joined.last_mut() {
            Some(last) if last.role == Role::User && message.role == Role::User => {
                last.content.extend(message.content.iter().cloned())
            }
            _ => joined.push(message.clone()),
        }
    }
    joined
}

impl Content {
    pub fn text(text: impl Into<String>) -> Self {
        Content::Text {
            text: text.into(),
            extra: None,
        }
    }

    pub fn thinking(text: impl Into<String>) -> Self {
        Content::Thinking {
            text: text.into(),
            extra: None,
        }
    }
}

impl ToolCall {
    pub fn has_valid_input(&self) -> bool {
        self.input.get(INVALID_INPUT_KEY).is_none()
    }
}

impl ProviderFields {
    pub fn from_unknown_fields(
        provider: Provider,
        object: &Map<String, Value>,
        known: &[&str],
    ) -> Option<Self> {
        let fields: Map<String, Value> = object
            .iter()
            .filter(|(key, _)| !known.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        (!fields.is_empty()).then_some(Self { provider, fields })
    }

    pub fn fields_for(
        extra: Option<&ProviderFields>,
        provider: Provider,
    ) -> Option<&Map<String, Value>> {
        extra
            .filter(|extra| extra.provider == provider)
            .map(|extra| &extra.fields)
    }
}

pub fn merge_extra(
    object: &mut Map<String, Value>,
    extra: Option<&ProviderFields>,
    provider: Provider,
) {
    if let Some(fields) = ProviderFields::fields_for(extra, provider) {
        object.extend(fields.clone());
    }
}

// Unparsable input is kept so the model can be told what was wrong, but marked so it is never run.
pub fn parse_tool_input(json: &str) -> Value {
    if json.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(json).unwrap_or_else(|_| json!({ INVALID_INPUT_KEY: json }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_user_messages_are_joined_in_order() {
        let result = Content::ToolResult(ToolResult {
            call_id: "c".into(),
            name: "t".into(),
            is_error: false,
            output: "out".into(),
        });
        let messages = [
            Message::assistant(vec![Content::text("calling")]),
            Message::user(vec![result.clone()]),
            Message::user_text("also"),
            Message::user_text("and"),
        ];
        assert_eq!(
            as_sent(&messages),
            [
                Message::assistant(vec![Content::text("calling")]),
                Message::user(vec![result, Content::text("also"), Content::text("and")]),
            ]
        );
    }

    #[test]
    fn consecutive_assistant_messages_stay_apart() {
        let messages = [
            Message::assistant(vec![Content::text("a")]),
            Message::assistant(vec![Content::text("b")]),
        ];
        assert_eq!(as_sent(&messages), messages);
    }

    #[test]
    fn a_reply_from_another_agent_says_who_sent_it() {
        let reply = Message {
            content: vec![Content::text("done"), Content::thinking("hm")],
            ..Message::from_peer("helper", "")
        };
        let sent = as_sent(&[reply]);
        assert_eq!(
            sent[0].content,
            [
                Content::text("[Reply from agent \"helper\"]\ndone"),
                Content::thinking("hm")
            ]
        );
    }

    #[test]
    fn the_origin_is_stored_only_when_there_is_one() {
        let stored = serde_json::to_value(Message::user_text("hi")).unwrap();
        assert_eq!(stored.get("from"), None);
        let reply = Message::from_peer("helper", "done");
        let stored = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&stored).unwrap(), reply);
        assert_eq!(reply.from.as_deref(), Some("helper"));
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn signed(provider: Provider) -> ProviderFields {
        ProviderFields {
            provider,
            fields: object(json!({"signature": "s"})),
        }
    }

    #[test]
    fn message_round_trips_through_json() {
        let message = Message::assistant(vec![
            Content::Thinking {
                text: "hm".into(),
                extra: Some(signed(Provider::Anthropic)),
            },
            Content::text("hi"),
            Content::ToolCall(ToolCall {
                id: "t".into(),
                name: "echo".into(),
                input: json!({"x": 1}),
                extra: None,
            }),
            Content::Opaque {
                provider: Provider::Gemini,
                data: json!({"executableCode": {}}),
            },
        ]);
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(serde_json::from_value::<Message>(json).unwrap(), message);
    }

    #[test]
    fn plain_blocks_are_stored_without_extra() {
        assert_eq!(
            serde_json::to_value(Message::user_text("hi")).unwrap(),
            json!({"role": "user", "content": [{"type": "text", "text": "hi"}]})
        );
    }

    #[test]
    fn tool_result_is_stored_flat() {
        let result = Content::ToolResult(ToolResult {
            call_id: "t".into(),
            name: "echo".into(),
            output: "out".into(),
            is_error: false,
        });
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"type": "tool_result", "call_id": "t", "name": "echo", "output": "out", "is_error": false})
        );
    }

    #[test]
    fn unknown_fields_become_extra() {
        let block = object(json!({"type": "thinking", "thinking": "hm", "signature": "s"}));
        assert_eq!(
            ProviderFields::from_unknown_fields(Provider::Anthropic, &block, &["type", "thinking"]),
            Some(signed(Provider::Anthropic))
        );
    }

    #[test]
    fn no_unknown_fields_means_no_extra() {
        let block = object(json!({"type": "text", "text": "a"}));
        assert_eq!(
            ProviderFields::from_unknown_fields(Provider::Anthropic, &block, &["type", "text"]),
            None
        );
    }

    #[test]
    fn extra_is_merged_for_its_own_provider() {
        let mut block = object(json!({"type": "thinking"}));
        merge_extra(
            &mut block,
            Some(&signed(Provider::Anthropic)),
            Provider::Anthropic,
        );
        assert_eq!(block["signature"], "s");
    }

    #[test]
    fn extra_of_another_provider_is_not_merged() {
        let mut block = object(json!({"type": "thinking"}));
        merge_extra(
            &mut block,
            Some(&signed(Provider::Gemini)),
            Provider::Anthropic,
        );
        assert!(block.get("signature").is_none());
    }

    #[test]
    fn tool_input_is_parsed() {
        assert_eq!(parse_tool_input("{\"a\":1}"), json!({"a": 1}));
    }

    #[test]
    fn empty_tool_input_is_an_empty_object() {
        assert_eq!(parse_tool_input(" "), json!({}));
    }

    #[test]
    fn unparsable_tool_input_is_marked_and_not_valid() {
        let call = ToolCall {
            id: "t".into(),
            name: "echo".into(),
            input: parse_tool_input("{\"a\""),
            extra: None,
        };
        assert_eq!(call.input, json!({"__invalid_json": "{\"a\""}));
        assert!(!call.has_valid_input());
    }

    #[test]
    fn parsed_tool_input_is_valid() {
        let call = ToolCall {
            id: "t".into(),
            name: "echo".into(),
            input: json!({}),
            extra: None,
        };
        assert!(call.has_valid_input());
    }
}
