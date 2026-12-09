use async_trait::async_trait;
use protocol::BlockKind;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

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
#[async_trait]
pub trait Model: Send + Sync {
    async fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        events: UnboundedSender<StreamEvent>,
    ) -> anyhow::Result<Response>;
}
