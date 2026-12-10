use alloc::string::String;
use alloc::vec::Vec;

use serde_json::{Map, Value, json};

use crate::conversation::{
    Content, Message, ProviderFields, Role, ToolCall, ToolResult, merge_extra,
};

use crate::providers::Provider;

const ANTHROPIC: Provider = Provider::Anthropic;

pub fn to_api(messages: &[Message]) -> Vec<Value> {
    messages.iter().filter_map(message_to_api).collect()
}

pub fn from_api(blocks: Vec<Value>) -> Vec<Content> {
    let last_fallback = blocks.iter().rposition(is_fallback);
    blocks
        .into_iter()
        .enumerate()
        .filter_map(|(index, block)| match last_fallback {
            Some(fallback) if index < fallback => declined_from_api(block),
            _ => Some(block_from_api(block)),
        })
        .collect()
}

// Messages whose blocks all belong to other providers are left out, as the API rejects empty ones.
fn message_to_api(message: &Message) -> Option<Value> {
    let blocks: Vec<Value> = message.content.iter().filter_map(block_to_api).collect();
    if blocks.is_empty() {
        return None;
    }
    Some(json!({ "role": role_name(message.role), "content": compact(message.role, blocks) }))
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

fn compact(role: Role, blocks: Vec<Value>) -> Value {
    match blocks.as_slice() {
        [only] if role == Role::User && is_plain_text(only) => only["text"].clone(),
        _ => Value::Array(blocks),
    }
}

fn is_plain_text(block: &Value) -> bool {
    block.as_object().is_some_and(|fields| fields.len() == 2) && block["type"] == "text"
}

fn block_to_api(content: &Content) -> Option<Value> {
    match content {
        Content::Text { text, extra } => Some(with_extra(
            json!({"type": "text", "text": text}),
            extra.as_ref(),
        )),
        Content::Thinking { text, extra } => thinking_to_api(text, extra.as_ref()),
        Content::ToolCall(call) => Some(tool_call_to_api(call)),
        Content::ToolResult(result) => Some(tool_result_to_api(result)),
        Content::Opaque { provider, data } => (*provider == ANTHROPIC).then(|| data.clone()),
    }
}

// The API only accepts thinking it signed itself, so thinking from elsewhere stays local.
fn thinking_to_api(text: &str, extra: Option<&ProviderFields>) -> Option<Value> {
    ProviderFields::fields_for(extra, ANTHROPIC)?;
    Some(with_extra(
        json!({"type": "thinking", "thinking": text}),
        extra,
    ))
}

fn tool_call_to_api(call: &ToolCall) -> Value {
    with_extra(
        json!({"type": "tool_use", "id": call.id, "name": call.name, "input": call.input}),
        call.extra.as_ref(),
    )
}

fn tool_result_to_api(result: &ToolResult) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": result.call_id,
        "content": result.output,
        "is_error": result.is_error,
    })
}

fn with_extra(mut block: Value, extra: Option<&ProviderFields>) -> Value {
    if let Some(fields) = block.as_object_mut() {
        merge_extra(fields, extra, ANTHROPIC);
    }
    block
}

fn block_from_api(block: Value) -> Content {
    let Some(fields) = block.as_object() else {
        return opaque(block);
    };
    match block["type"].as_str() {
        Some("text") => text_from_api(fields),
        Some("thinking") => thinking_from_api(fields),
        Some("tool_use") => Content::ToolCall(tool_call_from_api(fields)),
        _ => opaque(block),
    }
}

// Blocks before a fallback came from the model that declined. Its thinking can still be shown,
// but is no longer valid to send back, and its tool calls must never run.
fn declined_from_api(block: Value) -> Option<Content> {
    match block["type"].as_str() {
        Some("thinking") => Some(Content::thinking(string_field(&block, "thinking"))),
        Some("redacted_thinking" | "tool_use") => None,
        _ => Some(block_from_api(block)),
    }
}

fn text_from_api(fields: &Map<String, Value>) -> Content {
    Content::Text {
        text: string_field_of(fields, "text"),
        extra: ProviderFields::from_unknown_fields(ANTHROPIC, fields, &["type", "text"]),
    }
}

fn thinking_from_api(fields: &Map<String, Value>) -> Content {
    Content::Thinking {
        text: string_field_of(fields, "thinking"),
        extra: ProviderFields::from_unknown_fields(ANTHROPIC, fields, &["type", "thinking"]),
    }
}

fn tool_call_from_api(fields: &Map<String, Value>) -> ToolCall {
    ToolCall {
        id: string_field_of(fields, "id"),
        name: string_field_of(fields, "name"),
        input: fields.get("input").cloned().unwrap_or_else(|| json!({})),
        extra: ProviderFields::from_unknown_fields(
            ANTHROPIC,
            fields,
            &["type", "id", "name", "input"],
        ),
    }
}

fn opaque(data: Value) -> Content {
    Content::Opaque {
        provider: ANTHROPIC,
        data,
    }
}

fn is_fallback(block: &Value) -> bool {
    block["type"] == "fallback"
}

fn string_field(block: &Value, name: &str) -> String {
    block[name].as_str().unwrap_or_default().into()
}

fn string_field_of(fields: &Map<String, Value>, name: &str) -> String {
    fields
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn signed_thinking(text: &str, provider: Provider) -> Content {
        Content::Thinking {
            text: text.into(),
            extra: Some(ProviderFields {
                provider,
                fields: json!({"signature": "sig"}).as_object().unwrap().clone(),
            }),
        }
    }

    #[test]
    fn extra_fields_are_only_merged_into_objects() {
        let extra = ProviderFields {
            provider: ANTHROPIC,
            fields: json!({"signature": "sig"}).as_object().unwrap().clone(),
        };
        assert_eq!(with_extra(json!("text"), Some(&extra)), json!("text"));
    }

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "echo".into(),
            input: json!({"x": 1}),
            extra: None,
        }
    }

    fn api_tool_use(id: &str) -> Value {
        json!({"type": "tool_use", "id": id, "name": "echo", "input": {"x": 1}})
    }

    fn types(content: &[Content]) -> Vec<&'static str> {
        content
            .iter()
            .map(|block| match block {
                Content::Text { .. } => "text",
                Content::Thinking { .. } => "thinking",
                Content::ToolCall(_) => "tool_call",
                Content::ToolResult(_) => "tool_result",
                Content::Opaque { .. } => "opaque",
            })
            .collect()
    }

    #[test]
    fn single_user_text_is_sent_as_a_string() {
        assert_eq!(
            to_api(&[Message::user_text("hi")]),
            [json!({"role": "user", "content": "hi"})]
        );
    }

    #[test]
    fn assistant_text_is_sent_as_blocks() {
        assert_eq!(
            to_api(&[Message::assistant(vec![Content::text("a")])]),
            [json!({"role": "assistant", "content": [{"type": "text", "text": "a"}]})]
        );
    }

    #[test]
    fn own_signed_thinking_is_sent_back_with_its_signature() {
        let message = Message::assistant(vec![signed_thinking("hm", ANTHROPIC)]);
        assert_eq!(
            to_api(&[message])[0]["content"],
            json!([{"type": "thinking", "thinking": "hm", "signature": "sig"}])
        );
    }

    #[test]
    fn thinking_signed_by_another_provider_is_not_sent() {
        let message = Message::assistant(vec![
            signed_thinking("hm", Provider::Gemini),
            Content::text("a"),
        ]);
        assert_eq!(
            to_api(&[message])[0]["content"],
            json!([{"type": "text", "text": "a"}])
        );
    }

    #[test]
    fn unsigned_thinking_is_not_sent() {
        let message = Message::assistant(vec![Content::thinking("hm")]);
        assert!(to_api(&[message]).is_empty());
    }

    #[test]
    fn tool_call_and_result_are_sent_as_tool_use_and_tool_result() {
        let messages = [
            Message::assistant(vec![Content::ToolCall(call("t1"))]),
            Message::user(vec![Content::ToolResult(ToolResult {
                call_id: "t1".into(),
                name: "echo".into(),
                output: "out".into(),
                is_error: true,
            })]),
        ];
        let sent = to_api(&messages);
        assert_eq!(sent[0]["content"], json!([api_tool_use("t1")]));
        assert_eq!(
            sent[1]["content"],
            json!([{"type": "tool_result", "tool_use_id": "t1", "content": "out", "is_error": true}])
        );
    }

    #[test]
    fn own_opaque_blocks_are_sent_unchanged() {
        let block = json!({"type": "redacted_thinking", "data": "x"});
        let message = Message::assistant(vec![opaque(block.clone())]);
        assert_eq!(to_api(&[message])[0]["content"], json!([block]));
    }

    #[test]
    fn opaque_blocks_of_other_providers_are_not_sent() {
        let message = Message::assistant(vec![Content::Opaque {
            provider: Provider::Gemini,
            data: json!({}),
        }]);
        assert!(to_api(&[message]).is_empty());
    }

    #[test]
    fn text_with_citations_keeps_them_both_ways() {
        let block = json!({"type": "text", "text": "a", "citations": [1]});
        let content = from_api(vec![block.clone()]);
        let message = Message::assistant(content);
        assert_eq!(to_api(&[message])[0]["content"], json!([block]));
    }

    #[test]
    fn user_text_with_extra_stays_a_block() {
        let block = json!({"type": "text", "text": "a", "citations": [1]});
        let message = Message::user(from_api(vec![block.clone()]));
        assert_eq!(to_api(&[message])[0]["content"], json!([block]));
    }

    #[test]
    fn blocks_are_read_into_neutral_content() {
        let content = from_api(vec![
            json!({"type": "thinking", "thinking": "hm", "signature": "sig"}),
            json!({"type": "text", "text": "a"}),
            api_tool_use("t1"),
        ]);
        assert_eq!(
            content,
            [
                signed_thinking("hm", ANTHROPIC),
                Content::text("a"),
                Content::ToolCall(call("t1"))
            ]
        );
    }

    #[test]
    fn unknown_blocks_are_kept_opaque() {
        let block = json!({"type": "server_tool_use", "id": "s"});
        assert_eq!(from_api(vec![block.clone()]), [opaque(block)]);
    }

    #[test]
    fn non_object_block_is_kept_opaque() {
        assert_eq!(from_api(vec![json!(1)]), [opaque(json!(1))]);
    }

    #[test]
    fn tool_use_without_input_gets_empty_input() {
        let content = from_api(vec![json!({"type": "tool_use", "id": "t", "name": "n"})]);
        let Content::ToolCall(call) = &content[0] else {
            panic!()
        };
        assert_eq!(call.input, json!({}));
    }

    #[test]
    fn declined_blocks_before_a_fallback_are_dropped_or_unsigned() {
        let content = from_api(vec![
            json!({"type": "thinking", "thinking": "hm", "signature": "sig"}),
            json!({"type": "redacted_thinking", "data": "x"}),
            api_tool_use("declined"),
            json!({"type": "text", "text": "a"}),
            json!({"type": "fallback"}),
            json!({"type": "thinking", "thinking": "ok", "signature": "sig"}),
            api_tool_use("live"),
        ]);
        assert_eq!(
            types(&content),
            ["thinking", "text", "opaque", "thinking", "tool_call"]
        );
        assert_eq!(content[0], Content::thinking("hm"));
        assert_eq!(content[3], signed_thinking("ok", ANTHROPIC));
        assert_eq!(content[4], Content::ToolCall(call("live")));
    }

    #[test]
    fn only_the_last_fallback_counts() {
        let content = from_api(vec![
            api_tool_use("a"),
            json!({"type": "fallback"}),
            api_tool_use("b"),
            json!({"type": "fallback"}),
            api_tool_use("c"),
        ]);
        assert_eq!(types(&content), ["opaque", "opaque", "tool_call"]);
        assert_eq!(content[2], Content::ToolCall(call("c")));
    }

    #[test]
    fn fallback_block_is_sent_back() {
        let content = from_api(vec![
            json!({"type": "fallback"}),
            json!({"type": "text", "text": "a"}),
        ]);
        assert_eq!(
            to_api(&[Message::assistant(content)])[0]["content"],
            json!([{"type": "fallback"}, {"type": "text", "text": "a"}])
        );
    }
}
