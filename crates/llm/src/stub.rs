use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::RefCell;

use anyhow::anyhow;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use serde::{Deserialize, Serialize};
use ui_protocol::BlockKind;

use crate::conversation::{Content, Message, ToolSpec};
use crate::model::{EventSink, Model, Response, StopReason, StreamEvent};
use crate::providers::decoding::calls_tools;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub content: Vec<Content>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub reply: Option<Reply>,
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Recorder: crate::MaybeSend + crate::MaybeSync {
    async fn record(&self, call: &Call) -> anyhow::Result<()>;
}

pub struct StubModel {
    script: Mutex<CriticalSectionRawMutex, RefCell<VecDeque<Reply>>>,
    recorder: Box<dyn Recorder>,
}

impl StubModel {
    pub fn new(script: Vec<Reply>, recorder: Box<dyn Recorder>) -> Self {
        Self {
            script: Mutex::new(RefCell::new(script.into())),
            recorder,
        }
    }

    fn next_reply(&self) -> Option<Reply> {
        self.script.lock(|script| script.borrow_mut().pop_front())
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Model for StubModel {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let reply = self.next_reply();
        let call = Call {
            messages: messages.to_vec(),
            tools: tools.to_vec(),
            reply: reply.clone(),
        };
        self.recorder.record(&call).await?;
        let reply = reply.ok_or_else(|| anyhow!("the stub has no scripted reply left"))?;
        stream_reply(&reply, events).await;
        Ok(response(reply))
    }
}

async fn stream_reply(reply: &Reply, events: &dyn EventSink) {
    for event in reply.content.iter().flat_map(block_events) {
        events.emit(event).await;
    }
}

fn block_events(block: &Content) -> Vec<StreamEvent> {
    match block {
        Content::Text { text, .. } => streamed(BlockKind::Text, text),
        Content::Thinking { text, .. } => streamed(BlockKind::Thinking, text),
        _ => Vec::new(),
    }
}

// Word by word, so clients see a block grow as they would from a real model.
fn streamed(kind: BlockKind, text: &str) -> Vec<StreamEvent> {
    let deltas = text
        .split_inclusive(' ')
        .map(|word| StreamEvent::Delta(word.into()));
    core::iter::once(StreamEvent::BlockStart(kind))
        .chain(deltas)
        .collect()
}

fn response(reply: Reply) -> Response {
    let stop_reason = match calls_tools(&reply.content) {
        true => StopReason::ToolUse,
        false => StopReason::EndTurn,
    };
    Response {
        content: reply.content,
        stop_reason: Some(stop_reason),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::conversation::ToolCall;
    use crate::transport::testing::RecordingSink;

    fn reply(content: Vec<Content>) -> Reply {
        Reply { content }
    }

    fn recorder() -> RecorderSpy {
        let recorder = RecorderSpy::default();
        recorder.record.returns.set_fn(|_| Ok(()));
        recorder
    }

    fn stub(script: Vec<Reply>, recorder: &RecorderSpy) -> StubModel {
        StubModel::new(script, Box::new(recorder.clone()))
    }

    fn tool_call() -> Content {
        Content::ToolCall(ToolCall {
            id: "c".into(),
            name: "echo".into(),
            input: json!({}),
            extra: None,
        })
    }

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "echo".into(),
            description: "echoes".into(),
            input_schema: json!({}),
        }
    }

    async fn stream(model: &StubModel) -> (anyhow::Result<Response>, Vec<StreamEvent>) {
        let sink = RecordingSink::default();
        let response = model.stream(&[Message::user_text("hi")], &[], &sink).await;
        (response, sink.events())
    }

    #[tokio::test]
    async fn replies_in_script_order() {
        let model = stub(
            vec![
                reply(vec![Content::text("one")]),
                reply(vec![Content::text("two")]),
            ],
            &recorder(),
        );
        assert_eq!(
            stream(&model).await.0.unwrap().content,
            [Content::text("one")]
        );
        assert_eq!(
            stream(&model).await.0.unwrap().content,
            [Content::text("two")]
        );
    }

    #[tokio::test]
    async fn fails_once_the_script_runs_out() {
        let model = stub(vec![], &recorder());
        let error = stream(&model).await.0.unwrap_err();
        assert_eq!(error.to_string(), "the stub has no scripted reply left");
    }

    #[tokio::test]
    async fn streams_thinking_and_text_word_by_word() {
        let model = stub(
            vec![reply(vec![
                Content::thinking("hm ok"),
                Content::text("hi there"),
            ])],
            &recorder(),
        );
        let (_, events) = stream(&model).await;
        assert_eq!(
            events,
            [
                StreamEvent::BlockStart(BlockKind::Thinking),
                StreamEvent::Delta("hm ".into()),
                StreamEvent::Delta("ok".into()),
                StreamEvent::BlockStart(BlockKind::Text),
                StreamEvent::Delta("hi ".into()),
                StreamEvent::Delta("there".into()),
            ]
        );
    }

    #[tokio::test]
    async fn a_reply_without_tool_calls_ends_the_turn() {
        let model = stub(vec![reply(vec![Content::text("done")])], &recorder());
        let response = stream(&model).await.0.unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
    }

    #[tokio::test]
    async fn a_reply_with_tool_calls_asks_for_them_and_streams_nothing_for_them() {
        let model = stub(vec![reply(vec![tool_call()])], &recorder());
        let (response, events) = stream(&model).await;
        let response = response.unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::ToolUse));
        assert_eq!(response.content, [tool_call()]);
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn records_each_call_with_its_messages_tools_and_reply() {
        let recorder = recorder();
        let model = stub(vec![reply(vec![Content::text("yo")])], &recorder);
        let messages = [Message::user_text("hi")];
        let sink = RecordingSink::default();
        model.stream(&messages, &[spec()], &sink).await.unwrap();
        assert_eq!(
            recorder.record.arguments.get()[..],
            [Call {
                messages: messages.to_vec(),
                tools: vec![spec()],
                reply: Some(reply(vec![Content::text("yo")])),
            }]
        );
    }

    #[tokio::test]
    async fn records_a_call_left_without_a_reply() {
        let recorder = recorder();
        let model = stub(vec![], &recorder);
        let _ = stream(&model).await;
        assert_eq!(recorder.record.arguments.get()[0].reply, None);
    }

    #[tokio::test]
    async fn a_failed_recording_fails_the_call_before_streaming() {
        let recorder = RecorderSpy::default();
        recorder
            .record
            .returns
            .set_fn(|_| Err(anyhow!("disk full")));
        let model = stub(vec![reply(vec![Content::text("yo")])], &recorder);
        let (response, events) = stream(&model).await;
        assert_eq!(response.unwrap_err().to_string(), "disk full");
        assert!(events.is_empty());
    }

    #[test]
    fn a_script_reply_reads_from_neutral_json() {
        let read: Reply = serde_json::from_value(json!({
            "content": [{"type": "thinking", "text": "hm"}, {"type": "text", "text": "hi"}]
        }))
        .unwrap();
        assert_eq!(
            read,
            reply(vec![Content::thinking("hm"), Content::text("hi")])
        );
    }
}
