use anyhow::{Context, bail};
use protocol::BlockKind;
use serde_json::{Value, json};

use crate::model::{Response, StreamEvent};

#[derive(Default)]
pub struct Accumulator {
    blocks: Vec<Value>,
    partial_json: Vec<String>,
    stop_reason: Option<String>,
    stop_details: Option<Value>,
    done: bool,
}

impl Accumulator {
    pub fn handle(&mut self, event: &Value) -> anyhow::Result<Option<StreamEvent>> {
        match event["type"].as_str().unwrap_or_default() {
            "content_block_start" => self.start_block(event),
            "content_block_delta" => self.apply_delta(event),
            "content_block_stop" => self.stop_block(event).map(|()| None),
            "message_delta" => Ok(self.record_stop(&event["delta"])),
            "message_stop" => Ok(self.mark_done()),
            "error" => bail!(
                "stream error: {}",
                event["error"]["message"].as_str().unwrap_or("unknown")
            ),
            _ => Ok(None),
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn finish(self) -> anyhow::Result<Response> {
        if !self.done {
            bail!("stream ended before message_stop");
        }
        Ok(Response {
            content: self
                .blocks
                .into_iter()
                .filter(|block| !block.is_null())
                .collect(),
            stop_reason: self.stop_reason,
            stop_details: self.stop_details,
        })
    }

    fn start_block(&mut self, event: &Value) -> anyhow::Result<Option<StreamEvent>> {
        let index = block_index(event)?;
        let block = event["content_block"].clone();
        let stream_event = block_start_event(&block);
        self.ensure_slot(index);
        self.blocks[index] = block;
        Ok(stream_event)
    }

    fn ensure_slot(&mut self, index: usize) {
        if self.blocks.len() <= index {
            self.blocks.resize(index + 1, Value::Null);
            self.partial_json.resize(index + 1, String::new());
        }
    }

    fn apply_delta(&mut self, event: &Value) -> anyhow::Result<Option<StreamEvent>> {
        let index = block_index(event)?;
        let block = self
            .blocks
            .get_mut(index)
            .context("delta for unknown block")?;
        let delta = &event["delta"];
        if delta["type"] == "input_json_delta" {
            self.partial_json[index].push_str(delta["partial_json"].as_str().unwrap_or_default());
            return Ok(None);
        }
        Ok(apply_block_delta(block, delta))
    }

    fn stop_block(&mut self, event: &Value) -> anyhow::Result<()> {
        let index = block_index(event)?;
        let json = std::mem::take(
            self.partial_json
                .get_mut(index)
                .context("stop for unknown block")?,
        );
        if !json.is_empty() {
            self.blocks[index]["input"] = parse_tool_input(json);
        }
        Ok(())
    }

    fn record_stop(&mut self, delta: &Value) -> Option<StreamEvent> {
        if let Some(reason) = delta["stop_reason"].as_str() {
            self.stop_reason = Some(reason.to_owned());
        }
        if !delta["stop_details"].is_null() {
            self.stop_details = Some(delta["stop_details"].clone());
        }
        None
    }

    fn mark_done(&mut self) -> Option<StreamEvent> {
        self.done = true;
        None
    }
}

fn block_index(event: &Value) -> anyhow::Result<usize> {
    Ok(event["index"].as_u64().context("block index")? as usize)
}

fn block_start_event(block: &Value) -> Option<StreamEvent> {
    match block["type"].as_str()? {
        "text" => Some(StreamEvent::BlockStart(BlockKind::Text)),
        "thinking" => Some(StreamEvent::BlockStart(BlockKind::Thinking)),
        "fallback" => Some(StreamEvent::Notice(fallback_notice(block))),
        _ => None,
    }
}

fn fallback_notice(block: &Value) -> String {
    format!(
        "Switched from {} to {} after the request was declined.",
        block["from"]["model"].as_str().unwrap_or("?"),
        block["to"]["model"].as_str().unwrap_or("?"),
    )
}

fn apply_block_delta(block: &mut Value, delta: &Value) -> Option<StreamEvent> {
    match delta["type"].as_str().unwrap_or_default() {
        "text_delta" => Some(append_text(block, "text", delta)),
        "thinking_delta" => Some(append_text(block, "thinking", delta)),
        "signature_delta" => set_signature(block, delta),
        "citations_delta" => push_citation(block, delta),
        _ => None,
    }
}

fn append_text(block: &mut Value, field: &str, delta: &Value) -> StreamEvent {
    let text = delta[field].as_str().unwrap_or_default();
    let current = block[field].as_str().unwrap_or_default();
    block[field] = Value::String(format!("{current}{text}"));
    StreamEvent::Delta(text.to_owned())
}

fn set_signature(block: &mut Value, delta: &Value) -> Option<StreamEvent> {
    block["signature"] = delta["signature"].clone();
    None
}

fn push_citation(block: &mut Value, delta: &Value) -> Option<StreamEvent> {
    if !block["citations"].is_array() {
        block["citations"] = json!([]);
    }
    block["citations"]
        .as_array_mut()?
        .push(delta["citation"].clone());
    None
}

fn parse_tool_input(json: String) -> Value {
    serde_json::from_str(&json).unwrap_or_else(|_| json!({ "__invalid_json": json }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(accumulator: &mut Accumulator, events: &[Value]) -> Vec<StreamEvent> {
        events
            .iter()
            .filter_map(|event| accumulator.handle(event).unwrap())
            .collect()
    }

    fn start(index: usize, block: Value) -> Value {
        json!({"type": "content_block_start", "index": index, "content_block": block})
    }

    fn delta(index: usize, delta: Value) -> Value {
        json!({"type": "content_block_delta", "index": index, "delta": delta})
    }

    fn stop(index: usize) -> Value {
        json!({"type": "content_block_stop", "index": index})
    }

    fn message_stop() -> Value {
        json!({"type": "message_stop"})
    }

    fn finished(events: &[Value]) -> Response {
        let mut accumulator = Accumulator::default();
        feed(&mut accumulator, events);
        accumulator.finish().unwrap()
    }

    #[test]
    fn text_block_start_emits_block_start() {
        let events = feed(
            &mut Accumulator::default(),
            &[start(0, json!({"type": "text", "text": ""}))],
        );
        assert_eq!(events, [StreamEvent::BlockStart(BlockKind::Text)]);
    }

    #[test]
    fn thinking_block_start_emits_block_start() {
        let events = feed(
            &mut Accumulator::default(),
            &[start(0, json!({"type": "thinking"}))],
        );
        assert_eq!(events, [StreamEvent::BlockStart(BlockKind::Thinking)]);
    }

    #[test]
    fn fallback_block_emits_notice() {
        let block = json!({"type": "fallback", "from": {"model": "a"}, "to": {"model": "b"}});
        let events = feed(&mut Accumulator::default(), &[start(0, block)]);
        assert_eq!(
            events,
            [StreamEvent::Notice(
                "Switched from a to b after the request was declined.".into()
            )]
        );
    }

    #[test]
    fn fallback_notice_tolerates_missing_models() {
        assert_eq!(
            fallback_notice(&json!({})),
            "Switched from ? to ? after the request was declined."
        );
    }

    #[test]
    fn tool_use_block_start_emits_nothing() {
        let events = feed(
            &mut Accumulator::default(),
            &[start(0, json!({"type": "tool_use"}))],
        );
        assert!(events.is_empty());
    }

    #[test]
    fn text_deltas_accumulate_and_are_emitted() {
        let mut accumulator = Accumulator::default();
        let events = feed(
            &mut accumulator,
            &[
                start(0, json!({"type": "text", "text": ""})),
                delta(0, json!({"type": "text_delta", "text": "Hel"})),
                delta(0, json!({"type": "text_delta", "text": "lo"})),
                message_stop(),
            ],
        );
        assert_eq!(
            events[1..],
            [
                StreamEvent::Delta("Hel".into()),
                StreamEvent::Delta("lo".into())
            ]
        );
        assert_eq!(accumulator.finish().unwrap().content[0]["text"], "Hello");
    }

    #[test]
    fn thinking_and_signature_are_kept() {
        let response = finished(&[
            start(0, json!({"type": "thinking", "thinking": ""})),
            delta(0, json!({"type": "thinking_delta", "thinking": "hm"})),
            delta(0, json!({"type": "signature_delta", "signature": "sig"})),
            message_stop(),
        ]);
        assert_eq!(
            response.content[0],
            json!({"type": "thinking", "thinking": "hm", "signature": "sig"})
        );
    }

    #[test]
    fn citations_are_collected() {
        let response = finished(&[
            start(0, json!({"type": "text", "text": ""})),
            delta(0, json!({"type": "citations_delta", "citation": 1})),
            delta(0, json!({"type": "citations_delta", "citation": 2})),
            message_stop(),
        ]);
        assert_eq!(response.content[0]["citations"], json!([1, 2]));
    }

    #[test]
    fn tool_input_is_parsed_on_block_stop() {
        let response = finished(&[
            start(0, json!({"type": "tool_use", "input": {}})),
            delta(
                0,
                json!({"type": "input_json_delta", "partial_json": "{\"a\":"}),
            ),
            delta(0, json!({"type": "input_json_delta", "partial_json": "1}"})),
            stop(0),
            message_stop(),
        ]);
        assert_eq!(response.content[0]["input"], json!({"a": 1}));
    }

    #[test]
    fn truncated_tool_input_is_marked_invalid() {
        let response = finished(&[
            start(0, json!({"type": "tool_use", "input": {}})),
            delta(
                0,
                json!({"type": "input_json_delta", "partial_json": "{\"a\""}),
            ),
            stop(0),
            message_stop(),
        ]);
        assert_eq!(
            response.content[0]["input"],
            json!({"__invalid_json": "{\"a\""})
        );
    }

    #[test]
    fn block_stop_without_json_leaves_block_alone() {
        let response = finished(&[
            start(0, json!({"type": "text", "text": "x"})),
            stop(0),
            message_stop(),
        ]);
        assert_eq!(response.content[0], json!({"type": "text", "text": "x"}));
    }

    #[test]
    fn unknown_delta_type_is_ignored() {
        let events = feed(
            &mut Accumulator::default(),
            &[
                start(0, json!({"type": "text"})),
                delta(0, json!({"type": "future_delta"})),
            ],
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn delta_for_unknown_block_is_an_error() {
        assert!(
            Accumulator::default()
                .handle(&delta(3, json!({"type": "text_delta"})))
                .is_err()
        );
    }

    #[test]
    fn stop_for_unknown_block_is_an_error() {
        assert!(Accumulator::default().handle(&stop(3)).is_err());
    }

    #[test]
    fn missing_index_is_an_error() {
        assert!(
            Accumulator::default()
                .handle(&json!({"type": "content_block_start"}))
                .is_err()
        );
    }

    #[test]
    fn stop_reason_and_details_are_recorded() {
        let response = finished(&[
            json!({"type": "message_delta", "delta": {"stop_reason": "refusal", "stop_details": {"category": "c"}}}),
            message_stop(),
        ]);
        assert_eq!(response.stop_reason.as_deref(), Some("refusal"));
        assert_eq!(response.stop_details, Some(json!({"category": "c"})));
    }

    #[test]
    fn message_stop_marks_done() {
        let mut accumulator = Accumulator::default();
        assert!(!accumulator.is_done());
        accumulator.handle(&message_stop()).unwrap();
        assert!(accumulator.is_done());
    }

    #[test]
    fn finish_before_message_stop_is_an_error() {
        assert!(Accumulator::default().finish().is_err());
    }

    #[test]
    fn stream_error_event_is_an_error() {
        let error = Accumulator::default()
            .handle(&json!({"type": "error", "error": {"message": "overloaded"}}))
            .unwrap_err();
        assert_eq!(error.to_string(), "stream error: overloaded");
    }

    #[test]
    fn ping_and_message_start_are_ignored() {
        let events = feed(
            &mut Accumulator::default(),
            &[json!({"type": "ping"}), json!({"type": "message_start"})],
        );
        assert!(events.is_empty());
    }

    #[test]
    fn gaps_in_block_indexes_are_dropped() {
        let response = finished(&[
            start(1, json!({"type": "text", "text": "x"})),
            message_stop(),
        ]);
        assert_eq!(response.content, [json!({"type": "text", "text": "x"})]);
    }
}
