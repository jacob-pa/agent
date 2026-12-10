use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{Context, bail, ensure};
use serde_json::Value;
use ui_protocol::BlockKind;

use crate::conversation::{Content, ToolCall, parse_tool_input};
use crate::model::{Response, StopReason, StreamEvent};
use crate::transport::StreamDecoder;

// Tool calls are numbered from zero. A far larger index means a corrupt stream, and growing the
// list to reach it could exhaust the memory of a small device.
const MAX_TOOL_CALLS: usize = 128;
const DONE: &str = "[DONE]";

#[derive(Default)]
pub struct Accumulator {
    reasoning: String,
    text: String,
    tool_calls: Vec<PartialCall>,
    open: Option<BlockKind>,
    finish_reason: Option<String>,
    done: bool,
}

#[derive(Clone, Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

impl StreamDecoder for Accumulator {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        if payload.trim() == DONE {
            self.done = true;
            return Ok(Vec::new());
        }
        let chunk: Value =
            serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
        if let Some(error) = chunk.get("error") {
            bail!("stream error: {}", error_message(error));
        }
        self.handle_choice(&chunk["choices"][0])
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn finish(self) -> anyhow::Result<Response> {
        let Some(finish_reason) = self.finish_reason else {
            bail!("stream ended before a finish reason");
        };
        let content = content(self.reasoning, self.text, self.tool_calls);
        Ok(Response {
            stop_reason: Some(stop_reason(finish_reason, &content)),
            content,
        })
    }
}

impl Accumulator {
    fn handle_choice(&mut self, choice: &Value) -> anyhow::Result<Vec<StreamEvent>> {
        let delta = &choice["delta"];
        let mut events = self.reasoning_delta(delta);
        events.extend(self.text_delta(delta["content"].as_str()));
        self.tool_call_deltas(&delta["tool_calls"])?;
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish_reason = Some(reason.into());
        }
        Ok(events)
    }

    // OpenAI keeps its reasoning hidden, but several compatible servers stream it in one of these.
    fn reasoning_delta(&mut self, delta: &Value) -> Vec<StreamEvent> {
        let text = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str());
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return Vec::new();
        };
        self.reasoning.push_str(text);
        self.stream(BlockKind::Thinking, text)
    }

    fn text_delta(&mut self, text: Option<&str>) -> Vec<StreamEvent> {
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return Vec::new();
        };
        self.text.push_str(text);
        self.stream(BlockKind::Text, text)
    }

    fn stream(&mut self, kind: BlockKind, text: &str) -> Vec<StreamEvent> {
        let delta = StreamEvent::Delta(text.into());
        if self.open == Some(kind) {
            return vec![delta];
        }
        self.open = Some(kind);
        vec![StreamEvent::BlockStart(kind), delta]
    }

    fn tool_call_deltas(&mut self, deltas: &Value) -> anyhow::Result<()> {
        for delta in deltas.as_array().into_iter().flatten() {
            self.tool_call_delta(delta)?;
        }
        Ok(())
    }

    fn tool_call_delta(&mut self, delta: &Value) -> anyhow::Result<()> {
        let call = self.call_slot(call_index(delta)?);
        append(&mut call.id, &delta["id"]);
        append(&mut call.name, &delta["function"]["name"]);
        append(&mut call.arguments, &delta["function"]["arguments"]);
        Ok(())
    }

    fn call_slot(&mut self, index: usize) -> &mut PartialCall {
        if self.tool_calls.len() <= index {
            self.tool_calls.resize(index + 1, PartialCall::default());
        }
        &mut self.tool_calls[index]
    }
}

fn call_index(delta: &Value) -> anyhow::Result<usize> {
    let index = delta["index"].as_u64().unwrap_or(0);
    let index = usize::try_from(index).unwrap_or(usize::MAX);
    ensure!(
        index < MAX_TOOL_CALLS,
        "tool call index {index} is out of range"
    );
    Ok(index)
}

fn append(field: &mut String, fragment: &Value) {
    if let Some(fragment) = fragment.as_str() {
        field.push_str(fragment);
    }
}

fn error_message(error: &Value) -> &str {
    error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or("unknown")
}

fn content(reasoning: String, text: String, tool_calls: Vec<PartialCall>) -> Vec<Content> {
    let mut content = Vec::new();
    if !reasoning.is_empty() {
        content.push(Content::thinking(reasoning));
    }
    if !text.is_empty() {
        content.push(Content::text(text));
    }
    content.extend(
        tool_calls
            .into_iter()
            .filter(|call| !call.name.is_empty())
            .map(tool_call),
    );
    content
}

fn tool_call(call: PartialCall) -> Content {
    Content::ToolCall(ToolCall {
        input: parse_tool_input(&call.arguments),
        id: call.id,
        name: call.name,
        extra: None,
    })
}

// Some compatible servers report "stop" even when the reply asks for tools.
fn stop_reason(finish_reason: String, content: &[Content]) -> StopReason {
    let calls_tools = content
        .iter()
        .any(|block| matches!(block, Content::ToolCall(_)));
    match finish_reason.as_str() {
        "tool_calls" | "function_call" => StopReason::ToolUse,
        "stop" if calls_tools => StopReason::ToolUse,
        "stop" => StopReason::EndTurn,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal {
            category: Some(finish_reason),
        },
        _ => StopReason::Other(finish_reason),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn chunk(delta: Value) -> String {
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]}).to_string()
    }

    fn finish(reason: &str) -> String {
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]}).to_string()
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

    fn call_delta(index: u64, id: Option<&str>, name: Option<&str>, arguments: &str) -> String {
        chunk(json!({"tool_calls": [{
            "index": index, "id": id, "type": "function",
            "function": {"name": name, "arguments": arguments}
        }]}))
    }

    fn echo_call(id: &str, input: Value) -> Content {
        Content::ToolCall(ToolCall {
            id: id.into(),
            name: "echo".into(),
            input,
            extra: None,
        })
    }

    #[test]
    fn text_is_streamed_and_collected() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                chunk(json!({"role": "assistant", "content": ""})),
                chunk(json!({"content": "Hel"})),
                chunk(json!({"content": "lo"})),
                finish("stop"),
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
    fn reasoning_from_compatible_servers_is_thinking() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                chunk(json!({"reasoning_content": "hm"})),
                chunk(json!({"reasoning": "m"})),
                chunk(json!({"content": "a"})),
                finish("stop"),
            ],
        );
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Thinking),
                StreamEvent::Delta("hm".into()),
                StreamEvent::Delta("m".into()),
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("a".into())
            ]
        );
        assert_eq!(
            accumulator.finish().unwrap().content,
            [Content::thinking("hmm"), Content::text("a")]
        );
    }

    #[test]
    fn tool_call_fragments_are_assembled() {
        let response = finished(&[
            call_delta(0, Some("call_1"), Some("echo"), ""),
            call_delta(0, None, None, "{\"x\":"),
            call_delta(0, None, None, "1}"),
            call_delta(1, Some("call_2"), Some("echo"), "{}"),
            finish("tool_calls"),
        ]);
        assert_eq!(
            response.content,
            [
                echo_call("call_1", json!({"x": 1})),
                echo_call("call_2", json!({}))
            ]
        );
        assert_eq!(response.stop_reason, Some(StopReason::ToolUse));
    }

    #[test]
    fn tool_call_with_no_arguments_has_empty_input() {
        let response = finished(&[
            call_delta(0, Some("c"), Some("echo"), ""),
            finish("tool_calls"),
        ]);
        assert_eq!(response.content, [echo_call("c", json!({}))]);
    }

    #[test]
    fn truncated_tool_arguments_are_marked_invalid() {
        let response = finished(&[
            call_delta(0, Some("c"), Some("echo"), "{\"x"),
            finish("length"),
        ]);
        assert_eq!(
            response.content,
            [echo_call("c", json!({"__invalid_json": "{\"x"}))]
        );
        assert_eq!(response.stop_reason, Some(StopReason::MaxTokens));
    }

    #[test]
    fn stop_with_tool_calls_means_tool_use() {
        let response = finished(&[call_delta(0, Some("c"), Some("echo"), "{}"), finish("stop")]);
        assert_eq!(response.stop_reason, Some(StopReason::ToolUse));
    }

    #[test]
    fn content_filter_is_a_refusal() {
        assert_eq!(
            finished(&[finish("content_filter")]).stop_reason,
            Some(StopReason::Refusal {
                category: Some("content_filter".into())
            })
        );
    }

    #[test]
    fn unknown_finish_reason_is_kept() {
        assert_eq!(
            finished(&[finish("weird")]).stop_reason,
            Some(StopReason::Other("weird".into()))
        );
    }

    #[test]
    fn done_marker_ends_the_stream() {
        let mut accumulator = Accumulator::default();
        assert!(!accumulator.is_done());
        accumulator.decode(" [DONE] ").unwrap();
        assert!(accumulator.is_done());
    }

    #[test]
    fn finish_without_finish_reason_is_an_error() {
        let error = Accumulator::default().finish().err().unwrap();
        assert_eq!(error.to_string(), "stream ended before a finish reason");
    }

    #[test]
    fn error_payload_is_an_error() {
        let error = Accumulator::default()
            .decode(r#"{"error": {"message": "overloaded"}}"#)
            .unwrap_err();
        assert_eq!(error.to_string(), "stream error: overloaded");
    }

    #[test]
    fn error_without_message_is_still_reported() {
        let error = Accumulator::default()
            .decode(r#"{"error": "boom"}"#)
            .unwrap_err();
        assert_eq!(error.to_string(), "stream error: boom");
    }

    #[test]
    fn bad_payload_is_an_error() {
        let error = Accumulator::default().decode("nope").unwrap_err();
        assert!(error.to_string().starts_with("bad SSE payload"));
    }

    #[test]
    fn chunk_without_choices_is_ignored() {
        let events = feed(
            &mut Accumulator::default(),
            &[json!({"choices": [], "usage": {}}).to_string()],
        );
        assert!(events.is_empty());
    }

    #[test]
    fn huge_tool_call_index_is_an_error() {
        let error = Accumulator::default()
            .decode(&call_delta(
                MAX_TOOL_CALLS as u64,
                Some("c"),
                Some("echo"),
                "",
            ))
            .unwrap_err();
        assert!(error.to_string().contains("out of range"));
    }

    #[test]
    fn nameless_tool_call_is_dropped() {
        let response = finished(&[call_delta(0, Some("c"), None, "{}"), finish("stop")]);
        assert!(response.content.is_empty());
    }
}
