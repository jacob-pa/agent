use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use ui_protocol::BlockKind;

use crate::conversation::{Content, Message, ToolSpec};

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    BlockStart(BlockKind),
    Delta(String),
    Notice(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Response {
    pub content: Vec<Content>,
    pub stop_reason: Option<StopReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    PauseTurn,
    Refusal { category: Option<String> },
    Other(String),
}

impl StopReason {
    pub fn name(&self) -> String {
        match self {
            StopReason::EndTurn => "end_turn".into(),
            StopReason::ToolUse => "tool_use".into(),
            StopReason::MaxTokens => "max_tokens".into(),
            StopReason::PauseTurn => "pause_turn".into(),
            StopReason::Refusal { .. } => "refusal".into(),
            StopReason::Other(name) => name.to_owned(),
        }
    }
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Model: crate::MaybeSend + crate::MaybeSync {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        #[cfg_attr(test, autospy(ignore))] events: &dyn EventSink,
    ) -> anyhow::Result<Response>;
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait EventSink: crate::MaybeSync {
    async fn emit(&self, event: StreamEvent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_reasons_are_named_for_clients() {
        let names: Vec<String> = [
            StopReason::EndTurn,
            StopReason::ToolUse,
            StopReason::MaxTokens,
            StopReason::PauseTurn,
            StopReason::Refusal { category: None },
            StopReason::Other("safety".into()),
        ]
        .iter()
        .map(StopReason::name)
        .collect();
        assert_eq!(
            names,
            [
                "end_turn",
                "tool_use",
                "max_tokens",
                "pause_turn",
                "refusal",
                "safety"
            ]
        );
    }
}
