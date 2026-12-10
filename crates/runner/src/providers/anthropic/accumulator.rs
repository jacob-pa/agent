use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::{Context, bail, ensure};
use serde_json::{Map, Value, json};
use ui_protocol::BlockKind;

use crate::conversation::parse_tool_input;
use crate::model::{Response, StreamEvent};
use crate::transport::StreamDecoder;

// The API numbers content blocks from zero. A far larger index means a corrupt stream, and
// growing the block list to reach it could exhaust the memory of a small device.
const MAX_BLOCKS: usize = 1024;

#[derive(Debug, Default, PartialEq)]
pub struct ApiMessage {
    pub blocks: Vec<Value>,
    pub stop_reason: Option<String>,
    pub stop_details: Option<Value>,
}

#[derive(Default)]
pub struct Accumulator {
    blocks: Vec<Value>,
    partial_json: Vec<String>,
    stop_reason: Option<String>,
    stop_details: Option<Value>,
    done: bool,
}

impl StreamDecoder for Accumulator {
    fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
        let event: Value =
            serde_json::from_str(payload).with_context(|| format!("bad SSE payload: {payload}"))?;
        Ok(self.handle(&event)?.into_iter().collect())
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn finish(self) -> anyhow::Result<Response> {
        Ok(super::response(self.into_message()?))
    }
}

impl Accumulator {
    fn handle(&mut self, event: &Value) -> anyhow::Result<Option<StreamEvent>> {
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

    fn into_message(self) -> anyhow::Result<ApiMessage> {
        if !self.done {
            bail!("stream ended before message_stop");
        }
        Ok(ApiMessage {
            blocks: self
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
        ensure!(block.is_object(), "content block {index} is not an object");
        let stream_event = block_start_event(&block);
        *self.slot(index) = block;
        Ok(stream_event)
    }

    fn slot(&mut self, index: usize) -> &mut Value {
        if self.blocks.len() <= index {
            self.blocks.resize(index + 1, Value::Null);
            self.partial_json.resize(index + 1, String::new());
        }
        &mut self.blocks[index]
    }

    fn apply_delta(&mut self, event: &Value) -> anyhow::Result<Option<StreamEvent>> {
        let index = block_index(event)?;
        let delta = &event["delta"];
        if delta["type"] == "input_json_delta" {
            let json = self
                .partial_json
                .get_mut(index)
                .context("delta for unknown block")?;
            json.push_str(delta["partial_json"].as_str().unwrap_or_default());
            return Ok(None);
        }
        let block = self.block(index).context("delta for unknown block")?;
        apply_block_delta(block, delta)
    }

    fn stop_block(&mut self, event: &Value) -> anyhow::Result<()> {
        let index = block_index(event)?;
        let json = core::mem::take(
            self.partial_json
                .get_mut(index)
                .context("stop for unknown block")?,
        );
        if !json.is_empty() {
            let block = self.block(index).context("stop for unknown block")?;
            block.insert("input".into(), parse_tool_input(&json));
        }
        Ok(())
    }

    fn block(&mut self, index: usize) -> Option<&mut Map<String, Value>> {
        self.blocks.get_mut(index)?.as_object_mut()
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
    let index = event["index"].as_u64().context("block index")?;
    usize::try_from(index)
        .ok()
        .filter(|index| *index < MAX_BLOCKS)
        .with_context(|| format!("block index {index} is out of range"))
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

fn apply_block_delta(
    block: &mut Map<String, Value>,
    delta: &Value,
) -> anyhow::Result<Option<StreamEvent>> {
    Ok(match delta["type"].as_str().unwrap_or_default() {
        "text_delta" => Some(append_text(block, "text", delta)?),
        "thinking_delta" => Some(append_text(block, "thinking", delta)?),
        "signature_delta" => set_signature(block, delta),
        "citations_delta" => push_citation(block, delta)?,
        _ => None,
    })
}

fn append_text(
    block: &mut Map<String, Value>,
    field: &str,
    delta: &Value,
) -> anyhow::Result<StreamEvent> {
    let text = delta[field].as_str().unwrap_or_default();
    let current = block
        .entry(field)
        .or_insert_with(|| Value::String(String::new()));
    match current {
        Value::String(current) => current.push_str(text),
        _ => bail!("the {field} of a content block is not a string"),
    }
    Ok(StreamEvent::Delta(text.to_owned()))
}

fn set_signature(block: &mut Map<String, Value>, delta: &Value) -> Option<StreamEvent> {
    block.insert("signature".into(), delta["signature"].clone());
    None
}

fn push_citation(
    block: &mut Map<String, Value>,
    delta: &Value,
) -> anyhow::Result<Option<StreamEvent>> {
    let citations = block.entry("citations").or_insert_with(|| json!([]));
    citations
        .as_array_mut()
        .context("the citations of a content block are not a list")?
        .push(delta["citation"].clone());
    Ok(None)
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

    fn finished(events: &[Value]) -> ApiMessage {
        let mut accumulator = Accumulator::default();
        feed(&mut accumulator, events);
        accumulator.into_message().unwrap()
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
        assert_eq!(
            accumulator.into_message().unwrap().blocks[0]["text"],
            "Hello"
        );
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
            response.blocks[0],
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
        assert_eq!(response.blocks[0]["citations"], json!([1, 2]));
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
        assert_eq!(response.blocks[0]["input"], json!({"a": 1}));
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
            response.blocks[0]["input"],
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
        assert_eq!(response.blocks[0], json!({"type": "text", "text": "x"}));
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
    fn delta_and_stop_without_an_index_are_errors() {
        let mut accumulator = Accumulator::default();
        let delta = json!({"type": "content_block_delta", "delta": {"type": "text_delta"}});
        assert!(accumulator.handle(&delta).is_err());
        assert!(
            accumulator
                .handle(&json!({"type": "content_block_stop"}))
                .is_err()
        );
    }

    #[test]
    fn tool_input_for_a_gap_in_the_block_indexes_is_an_error() {
        let mut accumulator = Accumulator::default();
        feed(&mut accumulator, &[start(1, json!({"type": "tool_use"}))]);
        let input = delta(0, json!({"type": "input_json_delta", "partial_json": "{}"}));
        accumulator.handle(&input).unwrap();
        let error = accumulator.handle(&stop(0)).unwrap_err();
        assert_eq!(error.to_string(), "stop for unknown block");
    }

    #[test]
    fn blocks_may_start_out_of_order() {
        let response = finished(&[
            start(1, json!({"type": "text", "text": "second"})),
            start(0, json!({"type": "text", "text": "first"})),
            message_stop(),
        ]);
        assert_eq!(
            response.blocks,
            [
                json!({"type": "text", "text": "first"}),
                json!({"type": "text", "text": "second"})
            ]
        );
    }

    #[test]
    fn block_without_a_type_emits_nothing() {
        assert!(feed(&mut Accumulator::default(), &[start(0, json!({}))]).is_empty());
    }

    #[test]
    fn thinking_field_that_is_not_a_string_is_an_error() {
        let mut accumulator = Accumulator::default();
        feed(
            &mut accumulator,
            &[start(0, json!({"type": "thinking", "thinking": 1}))],
        );
        let more = delta(0, json!({"type": "thinking_delta", "thinking": "a"}));
        assert!(accumulator.handle(&more).is_err());
    }

    #[test]
    fn tool_input_for_an_unknown_block_is_an_error() {
        let input = delta(3, json!({"type": "input_json_delta", "partial_json": "{}"}));
        let error = Accumulator::default().handle(&input).unwrap_err();
        assert_eq!(error.to_string(), "delta for unknown block");
    }

    #[test]
    fn details_without_a_stop_reason_are_recorded() {
        let response = finished(&[
            json!({"type": "message_delta", "delta": {"stop_details": {"category": "c"}}}),
            message_stop(),
        ]);
        assert_eq!(response.stop_reason, None);
        assert_eq!(response.stop_details, Some(json!({"category": "c"})));
    }

    #[test]
    fn stop_reason_without_details_records_no_details() {
        let response = finished(&[
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
            message_stop(),
        ]);
        assert_eq!(response.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(response.stop_details, None);
    }

    #[test]
    fn decoding_reports_a_stream_error() {
        let error = Accumulator::default()
            .decode(r#"{"type": "error", "error": {"message": "overloaded"}}"#)
            .unwrap_err();
        assert_eq!(error.to_string(), "stream error: overloaded");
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
        assert!(Accumulator::default().into_message().is_err());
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
        assert_eq!(response.blocks, [json!({"type": "text", "text": "x"})]);
    }

    #[test]
    fn huge_block_index_is_an_error() {
        let error = Accumulator::default()
            .handle(&start(MAX_BLOCKS, json!({"type": "text"})))
            .unwrap_err();
        assert!(error.to_string().contains("out of range"));
    }

    #[test]
    fn content_block_that_is_not_an_object_is_an_error() {
        assert!(
            Accumulator::default()
                .handle(&start(0, json!("text")))
                .is_err()
        );
    }

    #[test]
    fn text_field_that_is_not_a_string_is_an_error() {
        let mut accumulator = Accumulator::default();
        accumulator
            .handle(&start(0, json!({"type": "text", "text": 1})))
            .unwrap();
        assert!(
            accumulator
                .handle(&delta(0, json!({"type": "text_delta", "text": "a"})))
                .is_err()
        );
    }

    #[test]
    fn citations_that_are_not_a_list_are_an_error() {
        let mut accumulator = Accumulator::default();
        accumulator
            .handle(&start(0, json!({"type": "text", "citations": 1})))
            .unwrap();
        assert!(
            accumulator
                .handle(&delta(0, json!({"type": "citations_delta", "citation": 1})))
                .is_err()
        );
    }

    #[test]
    fn missing_text_field_is_created() {
        let response = finished(&[
            start(0, json!({"type": "text"})),
            delta(0, json!({"type": "text_delta", "text": "a"})),
            message_stop(),
        ]);
        assert_eq!(response.blocks[0]["text"], "a");
    }
}
