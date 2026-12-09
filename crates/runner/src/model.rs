use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::BlockKind;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    BlockStart(BlockKind),
    Delta(String),
    Notice(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Response {
    pub content: Vec<Value>,
    pub stop_reason: Option<String>,
    pub stop_details: Option<Value>,
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Model: crate::MaybeSend + crate::MaybeSync {
    async fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        #[cfg_attr(test, autospy(ignore))] events: &dyn EventSink,
    ) -> anyhow::Result<Response>;
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait EventSink: crate::MaybeSync {
    async fn emit(&self, event: StreamEvent);
}
