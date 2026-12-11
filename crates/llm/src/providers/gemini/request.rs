use alloc::vec::Vec;

use serde_json::{Map, Value, json};

use super::accumulator::SYNTHETIC_ID_PREFIX;
use crate::config::{LlmConfig, ThinkingDisplay};
use crate::conversation::{
    Content, Message, ProviderFields, Role, ToolCall, ToolResult, ToolSpec, merge_extra,
};
use crate::providers::Provider;

const GEMINI: Provider = Provider::Gemini;

// Gemini wants a thought signature on every function call in the current turn. Calls made by
// another provider have none, and this documented placeholder tells the API to accept them.
const FOREIGN_SIGNATURE: &str = "skip_thought_signature_validator";

pub fn body(config: &LlmConfig, messages: &[Message], tools: &[ToolSpec]) -> Value {
    let mut body = Map::new();
    body.insert(
        "systemInstruction".into(),
        json!({"parts": [{"text": config.system_prompt}]}),
    );
    body.insert("contents".into(), json!(contents(messages)));
    body.insert("generationConfig".into(), generation_config(config));
    if !tools.is_empty() {
        body.insert(
            "tools".into(),
            json!([{"functionDeclarations": function_declarations(tools)}]),
        );
    }
    Value::Object(body)
}

fn generation_config(config: &LlmConfig) -> Value {
    let mut thinking =
        json!({"includeThoughts": config.thinking_display == ThinkingDisplay::Summarized});
    if let Some(effort) = &config.effort {
        thinking["thinkingLevel"] = json!(effort);
    }
    json!({"maxOutputTokens": config.max_tokens, "thinkingConfig": thinking})
}

fn contents(messages: &[Message]) -> Vec<Value> {
    messages.iter().filter_map(message_to_api).collect()
}

// Messages whose parts all belong to other providers are left out, as the API rejects empty ones.
fn message_to_api(message: &Message) -> Option<Value> {
    let parts: Vec<Value> = message.content.iter().filter_map(part_to_api).collect();
    if parts.is_empty() {
        return None;
    }
    Some(json!({"role": role_name(message.role), "parts": parts}))
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "model",
    }
}

fn part_to_api(content: &Content) -> Option<Value> {
    match content {
        Content::Text { text, extra } => Some(with_extra(json!({"text": text}), extra.as_ref())),
        Content::Thinking { text, extra } => thought_to_api(text, extra.as_ref()),
        Content::ToolCall(call) => Some(function_call_to_api(call)),
        Content::ToolResult(result) => Some(function_response_to_api(result)),
        Content::Opaque { provider, data } => (*provider == GEMINI).then(|| data.clone()),
    }
}

// Thoughts only matter to the API for their signature, so unsigned or foreign ones stay local.
fn thought_to_api(text: &str, extra: Option<&ProviderFields>) -> Option<Value> {
    ProviderFields::fields_for(extra, GEMINI)?;
    Some(with_extra(json!({"text": text, "thought": true}), extra))
}

fn function_call_to_api(call: &ToolCall) -> Value {
    let mut function_call = json!({"name": call.name, "args": call.input});
    if !call.id.starts_with(SYNTHETIC_ID_PREFIX) {
        function_call["id"] = json!(call.id);
    }
    let part = json!({"functionCall": function_call});
    match ProviderFields::fields_for(call.extra.as_ref(), GEMINI) {
        Some(_) => with_extra(part, call.extra.as_ref()),
        None => with_foreign_signature(part),
    }
}

fn with_foreign_signature(mut part: Value) -> Value {
    part["thoughtSignature"] = json!(FOREIGN_SIGNATURE);
    part
}

fn function_response_to_api(result: &ToolResult) -> Value {
    let key = match result.is_error {
        true => "error",
        false => "output",
    };
    let mut response = json!({"name": result.name, "response": {key: result.output}});
    if !result.call_id.starts_with(SYNTHETIC_ID_PREFIX) {
        response["id"] = json!(result.call_id);
    }
    json!({"functionResponse": response})
}

fn with_extra(mut part: Value, extra: Option<&ProviderFields>) -> Value {
    if let Some(fields) = part.as_object_mut() {
        merge_extra(fields, extra, GEMINI);
    }
    part
}

// `parametersJsonSchema` takes the tool's JSON Schema as it is, unlike the OpenAPI subset that
// `parameters` expects.
fn function_declarations(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parametersJsonSchema": tool.input_schema,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::config::test_llm_config;

    #[test]
    fn extra_fields_are_only_merged_into_objects() {
        assert_eq!(
            with_extra(json!("text"), signed(GEMINI).as_ref()),
            json!("text")
        );
    }

    fn signed(provider: Provider) -> Option<ProviderFields> {
        Some(ProviderFields {
            provider,
            fields: json!({"thoughtSignature": "sig"})
                .as_object()
                .unwrap()
                .clone(),
        })
    }

    fn call(id: &str, extra: Option<ProviderFields>) -> Content {
        Content::ToolCall(ToolCall {
            id: id.into(),
            name: "echo".into(),
            input: json!({"x": 1}),
            extra,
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

    fn sent(messages: &[Message]) -> Value {
        body(&test_llm_config(), messages, &[])["contents"].clone()
    }

    #[test]
    fn body_carries_config() {
        let body = body(&test_llm_config(), &[], &[]);
        assert_eq!(
            body["systemInstruction"],
            json!({"parts": [{"text": "be brief"}]})
        );
        assert_eq!(
            body["generationConfig"],
            json!({"maxOutputTokens": 100, "thinkingConfig": {"includeThoughts": true, "thinkingLevel": "low"}})
        );
    }

    #[test]
    fn omitted_thinking_display_and_effort_are_respected() {
        let config = LlmConfig {
            thinking_display: ThinkingDisplay::Omitted,
            effort: None,
            ..test_llm_config()
        };
        assert_eq!(
            body(&config, &[], &[])["generationConfig"]["thinkingConfig"],
            json!({"includeThoughts": false})
        );
    }

    #[test]
    fn tools_are_function_declarations_with_a_json_schema() {
        let tool = ToolSpec {
            name: "echo".into(),
            description: "Echoes".into(),
            input_schema: json!({"type": "object"}),
        };
        assert_eq!(
            body(&test_llm_config(), &[], &[tool])["tools"],
            json!([{"functionDeclarations": [
                {"name": "echo", "description": "Echoes", "parametersJsonSchema": {"type": "object"}}
            ]}])
        );
    }

    #[test]
    fn body_omits_empty_tools() {
        assert!(body(&test_llm_config(), &[], &[]).get("tools").is_none());
    }

    #[test]
    fn roles_are_user_and_model() {
        assert_eq!(
            sent(&[
                Message::user_text("q"),
                Message::assistant(vec![Content::text("a")])
            ]),
            json!([
                {"role": "user", "parts": [{"text": "q"}]},
                {"role": "model", "parts": [{"text": "a"}]}
            ])
        );
    }

    #[test]
    fn own_signed_thought_is_sent_back() {
        let thought = Content::Thinking {
            text: "hm".into(),
            extra: signed(GEMINI),
        };
        assert_eq!(
            sent(&[Message::assistant(vec![thought])])[0]["parts"],
            json!([{"text": "hm", "thought": true, "thoughtSignature": "sig"}])
        );
    }

    #[test]
    fn unsigned_and_foreign_thinking_is_not_sent() {
        let message = Message::assistant(vec![
            Content::thinking("a"),
            Content::Thinking {
                text: "b".into(),
                extra: signed(Provider::Anthropic),
            },
        ]);
        assert_eq!(sent(&[message]), json!([]));
    }

    #[test]
    fn own_function_call_keeps_its_id_and_signature() {
        let message = Message::assistant(vec![call("f1", signed(GEMINI))]);
        assert_eq!(
            sent(&[message])[0]["parts"],
            json!([{"functionCall": {"name": "echo", "args": {"x": 1}, "id": "f1"}, "thoughtSignature": "sig"}])
        );
    }

    #[test]
    fn foreign_function_call_gets_the_placeholder_signature() {
        let message = Message::assistant(vec![call("toolu_1", None)]);
        assert_eq!(
            sent(&[message])[0]["parts"][0]["thoughtSignature"],
            FOREIGN_SIGNATURE
        );
    }

    #[test]
    fn synthetic_ids_are_not_sent() {
        let messages = [
            Message::assistant(vec![call("gemini_call_0", signed(GEMINI))]),
            Message::user(vec![result("gemini_call_0", false)]),
        ];
        let sent = sent(&messages);
        assert!(sent[0]["parts"][0]["functionCall"].get("id").is_none());
        assert!(sent[1]["parts"][0]["functionResponse"].get("id").is_none());
    }

    #[test]
    fn tool_results_are_function_responses() {
        let message = Message::user(vec![result("f1", false), result("f2", true)]);
        assert_eq!(
            sent(&[message])[0]["parts"],
            json!([
                {"functionResponse": {"name": "echo", "id": "f1", "response": {"output": "out"}}},
                {"functionResponse": {"name": "echo", "id": "f2", "response": {"error": "out"}}}
            ])
        );
    }

    #[test]
    fn opaque_parts_are_sent_only_to_their_provider() {
        let message = Message::assistant(vec![
            Content::Opaque {
                provider: GEMINI,
                data: json!({"executableCode": {}}),
            },
            Content::Opaque {
                provider: Provider::Anthropic,
                data: json!({"type": "fallback"}),
            },
        ]);
        assert_eq!(
            sent(&[message])[0]["parts"],
            json!([{"executableCode": {}}])
        );
    }
}
