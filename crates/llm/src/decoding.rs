use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{Context, bail};
use serde_json::Value;
use ui_protocol::BlockKind;

use crate::conversation::Content;
use crate::model::StreamEvent;

pub fn parse_chunk(payload: &str) -> anyhow::Result<Value> {
    let chunk: Value =
        serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
    if let Some(error) = chunk.get("error") {
        bail!("stream error: {}", error_message(error));
    }
    Ok(chunk)
}

fn error_message(error: &Value) -> &str {
    error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or("unknown")
}

// Providers that stream bare text fragments mark no block boundaries, so a block starts
// whenever the kind of text changes.
#[derive(Default)]
pub struct OpenBlock(Option<BlockKind>);

impl OpenBlock {
    pub fn stream(&mut self, kind: BlockKind, text: &str) -> Vec<StreamEvent> {
        if text.is_empty() {
            return Vec::new();
        }
        let delta = StreamEvent::Delta(text.into());
        if self.0 == Some(kind) {
            return vec![delta];
        }
        self.0 = Some(kind);
        vec![StreamEvent::BlockStart(kind), delta]
    }

    pub fn close(&mut self) {
        self.0 = None;
    }
}

pub fn calls_tools(content: &[Content]) -> bool {
    content
        .iter()
        .any(|block| matches!(block, Content::ToolCall(_)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::conversation::ToolCall;

    #[test]
    fn a_chunk_is_parsed() {
        assert_eq!(parse_chunk(r#"{"a": 1}"#).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn unparsable_payload_is_an_error() {
        let error = parse_chunk("nope").unwrap_err();
        assert_eq!(error.to_string(), "bad SSE payload: nope");
    }

    #[test]
    fn error_object_reports_its_message() {
        let error = parse_chunk(r#"{"error": {"message": "overloaded"}}"#).unwrap_err();
        assert_eq!(error.to_string(), "stream error: overloaded");
    }

    #[test]
    fn error_string_is_reported_as_is() {
        let error = parse_chunk(r#"{"error": "boom"}"#).unwrap_err();
        assert_eq!(error.to_string(), "stream error: boom");
    }

    #[test]
    fn error_without_message_is_unknown() {
        let error = parse_chunk(r#"{"error": {"code": 1}}"#).unwrap_err();
        assert_eq!(error.to_string(), "stream error: unknown");
    }

    #[test]
    fn first_text_starts_a_block() {
        let events = OpenBlock::default().stream(BlockKind::Text, "hi");
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("hi".into())
            ]
        );
    }

    #[test]
    fn more_text_of_the_same_kind_continues_the_block() {
        let mut open = OpenBlock::default();
        open.stream(BlockKind::Text, "a");
        assert_eq!(
            open.stream(BlockKind::Text, "b"),
            [StreamEvent::Delta("b".into())]
        );
    }

    #[test]
    fn text_of_another_kind_starts_a_block() {
        let mut open = OpenBlock::default();
        open.stream(BlockKind::Thinking, "a");
        assert_eq!(
            open.stream(BlockKind::Text, "b")[0],
            StreamEvent::BlockStart(BlockKind::Text)
        );
    }

    #[test]
    fn closing_makes_the_next_text_start_a_block() {
        let mut open = OpenBlock::default();
        open.stream(BlockKind::Text, "a");
        open.close();
        assert_eq!(
            open.stream(BlockKind::Text, "b")[0],
            StreamEvent::BlockStart(BlockKind::Text)
        );
    }

    #[test]
    fn empty_text_streams_nothing() {
        assert!(OpenBlock::default().stream(BlockKind::Text, "").is_empty());
    }

    #[test]
    fn content_with_a_tool_call_calls_tools() {
        let call = Content::ToolCall(ToolCall {
            id: "1".into(),
            name: "t".into(),
            input: json!({}),
            extra: None,
        });
        assert!(calls_tools(&[Content::text("x"), call]));
        assert!(!calls_tools(&[Content::text("x")]));
    }
}
