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
