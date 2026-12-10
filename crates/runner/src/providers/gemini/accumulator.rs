use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{Context, bail, ensure};
use serde_json::{Map, Value, json};
use ui_protocol::BlockKind;

use crate::conversation::{Content, ProviderFields, ToolCall};

use crate::model::{Response, StopReason, StreamEvent};
use crate::providers::Provider;
use crate::transport::StreamDecoder;

// Older models name no function calls, so calls get an id of our own that is never sent back.
pub const SYNTHETIC_ID_PREFIX: &str = "gemini_call_";

// A reply is a handful of parts. Far more means a corrupt stream, and keeping them all could
// exhaust the memory of a small device.
const MAX_PARTS: usize = 1024;
const GEMINI: Provider = Provider::Gemini;
const REFUSAL_REASONS: [&str; 7] = [
    "SAFETY",
    "RECITATION",
    "BLOCKLIST",
    "PROHIBITED_CONTENT",
    "SPII",
    "IMAGE_SAFETY",
    "OTHER_BLOCK",
];

#[derive(Default)]
pub struct Accumulator {
    content: Vec<Content>,
    open: Option<BlockKind>,
    calls: usize,
    finish_reason: Option<String>,
    block_reason: Option<String>,
}

impl StreamDecoder for Accumulator {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        let chunk: Value =
            serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
        if let Some(error) = chunk.get("error") {
            bail!(
                "stream error: {}",
                error["message"].as_str().unwrap_or("unknown")
            );
        }
        if let Some(reason) = chunk["promptFeedback"]["blockReason"].as_str() {
            self.block_reason = Some(reason.into());
        }
        self.handle_candidate(&chunk["candidates"][0])
    }

    fn finish(self) -> anyhow::Result<Response> {
        let stop_reason = match (self.block_reason, self.finish_reason) {
            (Some(blocked), _) => refusal(&blocked),
            (None, Some(finished)) => stop_reason(&finished, &self.content),
            (None, None) => bail!("stream ended before a finish reason"),
        };
        Ok(Response {
            content: self.content.into_iter().filter(is_worth_keeping).collect(),
            stop_reason: Some(stop_reason),
        })
    }
    // The stream has no end marker: it ends when the server closes it.
    fn is_done(&self) -> bool {
        false
    }
}

impl Accumulator {
    fn handle_candidate(&mut self, candidate: &Value) -> anyhow::Result<Vec<StreamEvent>> {
        let mut events = Vec::new();
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            events.extend(self.add_part(part)?);
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            self.finish_reason = Some(reason.into());
        }
        Ok(events)
    }

    fn add_part(&mut self, part: &Value) -> anyhow::Result<Vec<StreamEvent>> {
        ensure!(
            self.content.len() < MAX_PARTS,
            "the reply has more than {MAX_PARTS} parts"
        );
        let Some(fields) = part.as_object() else {
            return Ok(self.add_opaque(part));
        };
        if let Some(call) = fields.get("functionCall") {
            return Ok(self.add_call(call, fields));
        }
        match fields.get("text").and_then(Value::as_str) {
            Some(text) => Ok(self.add_text(part_kind(fields), text, fields)),
            None => Ok(self.add_opaque(part)),
        }
    }

    fn add_call(&mut self, call: &Value, part: &Map<String, Value>) -> Vec<StreamEvent> {
        let id = call["id"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("{SYNTHETIC_ID_PREFIX}{}", self.calls));
        self.calls += 1;
        self.open = None;
        self.content.push(Content::ToolCall(ToolCall {
            id,
            name: call["name"].as_str().unwrap_or_default().into(),
            input: call.get("args").cloned().unwrap_or_else(|| json!({})),
            extra: ProviderFields::from_unknown_fields(GEMINI, part, &["functionCall"]),
        }));
        Vec::new()
    }

    fn add_text(
        &mut self,
        kind: BlockKind,
        text: &str,
        part: &Map<String, Value>,
    ) -> Vec<StreamEvent> {
        let extra = ProviderFields::from_unknown_fields(GEMINI, part, &["text", "thought"]);
        match self
            .content
            .last_mut()
            .and_then(|block| text_of(block, kind))
        {
            Some((current, current_extra)) => {
                current.push_str(text);
                if extra.is_some() {
                    *current_extra = extra;
                }
            }
            None => self.content.push(text_block(kind, text, extra)),
        }
        self.stream(kind, text)
    }

    fn add_opaque(&mut self, part: &Value) -> Vec<StreamEvent> {
        self.open = None;
        self.content.push(Content::Opaque {
            provider: GEMINI,
            data: part.clone(),
        });
        Vec::new()
    }

    fn stream(&mut self, kind: BlockKind, text: &str) -> Vec<StreamEvent> {
        if text.is_empty() {
            return Vec::new();
        }
        let delta = StreamEvent::Delta(text.into());
        if self.open == Some(kind) {
            return vec![delta];
        }
        self.open = Some(kind);
        vec![StreamEvent::BlockStart(kind), delta]
    }
}

fn part_kind(part: &Map<String, Value>) -> BlockKind {
    match part.get("thought").and_then(Value::as_bool) {
        Some(true) => BlockKind::Thinking,
        _ => BlockKind::Text,
    }
}

fn text_of(
    block: &mut Content,
    kind: BlockKind,
) -> Option<(&mut String, &mut Option<ProviderFields>)> {
    match (block, kind) {
        (Content::Text { text, extra }, BlockKind::Text)
        | (Content::Thinking { text, extra }, BlockKind::Thinking) => Some((text, extra)),
        _ => None,
    }
}

fn text_block(kind: BlockKind, text: &str, extra: Option<ProviderFields>) -> Content {
    let text = text.into();
    match kind {
        BlockKind::Text => Content::Text { text, extra },
        BlockKind::Thinking => Content::Thinking { text, extra },
    }
}

// An empty part only matters if it carries a signature that has to be sent back.
fn is_worth_keeping(block: &Content) -> bool {
    match block {
        Content::Text { text, extra } | Content::Thinking { text, extra } => {
            !text.is_empty() || extra.is_some()
        }
        _ => true,
    }
}

// The API finishes with STOP whether or not the reply calls functions.
fn stop_reason(reason: &str, content: &[Content]) -> StopReason {
    let calls_tools = content
        .iter()
        .any(|block| matches!(block, Content::ToolCall(_)));
    match reason {
        "STOP" if calls_tools => StopReason::ToolUse,
        "STOP" => StopReason::EndTurn,
        "MAX_TOKENS" => StopReason::MaxTokens,
        _ if REFUSAL_REASONS.contains(&reason) => refusal(reason),
        _ => StopReason::Other(reason.to_lowercase()),
    }
}

fn refusal(reason: &str) -> StopReason {
    StopReason::Refusal {
        category: Some(reason.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(parts: Value) -> String {
        json!({"candidates": [{"content": {"role": "model", "parts": parts}}]}).to_string()
    }

    fn finish(reason: &str) -> String {
        json!({"candidates": [{"content": {"parts": []}, "finishReason": reason}]}).to_string()
    }

    fn feed(accumulator: &mut Accumulator, payloads: &[String]) -> Vec<StreamEvent> {
        payloads
            .iter()
            .flat_map(|payload| accumulator.decode(payload).unwrap())
            .collect()
    }

    fn finished(payloads: &[String]) -> Response {
        let mut accumulator = Accumulator::default();
        feed(&mut accumulator, payloads);
        accumulator.finish().unwrap()
    }

    fn signature(value: &str) -> Option<ProviderFields> {
        Some(ProviderFields {
            provider: GEMINI,
            fields: json!({"thoughtSignature": value})
                .as_object()
                .unwrap()
                .clone(),
        })
    }

    #[test]
    fn text_parts_are_streamed_and_merged() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                chunk(json!([{"text": "Hel"}])),
                chunk(json!([{"text": "lo"}])),
                finish("STOP"),
            ],
        );
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("Hel".into()),
                StreamEvent::Delta("lo".into())
            ]
        );
        let response = accumulator.finish().unwrap();
        assert_eq!(response.content, [Content::text("Hello")]);
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
    }

    #[test]
    fn thought_parts_are_thinking() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                chunk(json!([{"text": "hm", "thought": true}])),
                chunk(json!([{"text": "a"}])),
                finish("STOP"),
            ],
        );
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Thinking),
                StreamEvent::Delta("hm".into()),
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("a".into())
            ]
        );
        assert_eq!(
            accumulator.finish().unwrap().content,
            [Content::thinking("hm"), Content::text("a")]
        );
    }

    #[test]
    fn signature_on_a_later_empty_part_is_kept_with_the_text() {
        let response = finished(&[
            chunk(json!([{"text": "a"}])),
            chunk(json!([{"text": "", "thoughtSignature": "sig"}])),
            finish("STOP"),
        ]);
        assert_eq!(
            response.content,
            [Content::Text {
                text: "a".into(),
                extra: signature("sig")
            }]
        );
    }

    #[test]
    fn empty_text_without_signature_is_dropped() {
        let response = finished(&[chunk(json!([{"text": ""}])), finish("STOP")]);
        assert!(response.content.is_empty());
    }

    #[test]
    fn function_call_with_signature_is_a_tool_call() {
        let response = finished(&[
            chunk(
                json!([{"functionCall": {"id": "f1", "name": "echo", "args": {"x": 1}}, "thoughtSignature": "sig"}]),
            ),
            finish("STOP"),
        ]);
        assert_eq!(
            response.content,
            [Content::ToolCall(ToolCall {
                id: "f1".into(),
                name: "echo".into(),
                input: json!({"x": 1}),
                extra: signature("sig"),
            })]
        );
        assert_eq!(response.stop_reason, Some(StopReason::ToolUse));
    }

    #[test]
    fn function_calls_without_ids_get_numbered_ones() {
        let response = finished(&[
            chunk(json!([{"functionCall": {"name": "a"}}, {"functionCall": {"name": "b"}}])),
            finish("STOP"),
        ]);
        let ids: Vec<&str> = response
            .content
            .iter()
            .map(|block| match block {
                Content::ToolCall(call) => call.id.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(ids, ["gemini_call_0", "gemini_call_1"]);
    }

    #[test]
    fn function_call_without_args_has_empty_input() {
        let response = finished(&[
            chunk(json!([{"functionCall": {"name": "a"}}])),
            finish("STOP"),
        ]);
        let Content::ToolCall(call) = &response.content[0] else {
            panic!()
        };
        assert_eq!(call.input, json!({}));
    }

    #[test]
    fn text_after_a_function_call_starts_a_new_block() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                chunk(json!([{"text": "a"}, {"functionCall": {"name": "f"}}, {"text": "b"}])),
                finish("STOP"),
            ],
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, StreamEvent::BlockStart(_)))
                .count(),
            2
        );
        assert_eq!(accumulator.finish().unwrap().content.len(), 3);
    }

    #[test]
    fn other_parts_are_kept_opaque() {
        let part = json!({"executableCode": {"code": "1"}});
        let response = finished(&[chunk(json!([part.clone()])), finish("STOP")]);
        assert_eq!(
            response.content,
            [Content::Opaque {
                provider: GEMINI,
                data: part
            }]
        );
    }

    #[test]
    fn non_object_part_is_kept_opaque() {
        let response = finished(&[chunk(json!([1])), finish("STOP")]);
        assert!(matches!(response.content[0], Content::Opaque { .. }));
    }

    #[test]
    fn max_tokens_is_mapped() {
        assert_eq!(
            finished(&[finish("MAX_TOKENS")]).stop_reason,
            Some(StopReason::MaxTokens)
        );
    }

    #[test]
    fn safety_finish_is_a_refusal() {
        assert_eq!(
            finished(&[finish("SAFETY")]).stop_reason,
            Some(StopReason::Refusal {
                category: Some("safety".into())
            })
        );
    }

    #[test]
    fn blocked_prompt_is_a_refusal() {
        let blocked = json!({"promptFeedback": {"blockReason": "PROHIBITED_CONTENT"}}).to_string();
        assert_eq!(
            finished(&[blocked]).stop_reason,
            Some(StopReason::Refusal {
                category: Some("prohibited_content".into())
            })
        );
    }

    #[test]
    fn unknown_finish_reason_is_kept_in_lower_case() {
        assert_eq!(
            finished(&[finish("MALFORMED_FUNCTION_CALL")]).stop_reason,
            Some(StopReason::Other("malformed_function_call".into()))
        );
    }

    #[test]
    fn finish_without_finish_reason_is_an_error() {
        let error = Accumulator::default().finish().err().unwrap();
        assert_eq!(error.to_string(), "stream ended before a finish reason");
    }

    #[test]
    fn error_payload_is_an_error() {
        let error = Accumulator::default()
            .decode(r#"{"error": {"code": 503, "message": "overloaded"}}"#)
            .unwrap_err();
        assert_eq!(error.to_string(), "stream error: overloaded");
    }

    #[test]
    fn bad_payload_is_an_error() {
        let error = Accumulator::default().decode("nope").unwrap_err();
        assert!(error.to_string().starts_with("bad SSE payload"));
    }

    #[test]
    fn usage_only_chunk_is_ignored() {
        let events = feed(
            &mut Accumulator::default(),
            &[json!({"usageMetadata": {}}).to_string()],
        );
        assert!(events.is_empty());
    }

    #[test]
    fn too_many_parts_is_an_error() {
        let parts: Vec<Value> = (0..=MAX_PARTS)
            .map(|_| json!({"functionCall": {"name": "f"}}))
            .collect();
        let error = Accumulator::default()
            .decode(&chunk(json!(parts)))
            .unwrap_err();
        assert!(error.to_string().contains("more than"));
    }
}
