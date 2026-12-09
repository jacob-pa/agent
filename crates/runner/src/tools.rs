use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use serde_json::Value;

use crate::conversation::ToolSpec;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Tools: crate::MaybeSend + crate::MaybeSync {
    fn definitions(&self) -> Vec<ToolSpec>;
    async fn run(&self, name: &str, input: &Value) -> anyhow::Result<String>;
}

pub struct Toolbox;

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tools for Toolbox {
    fn definitions(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    async fn run(&self, name: &str, _input: &Value) -> anyhow::Result<String> {
        Err(anyhow::anyhow!("unknown tool: {name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbox_starts_empty() {
        assert!(Toolbox.definitions().is_empty());
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let error = Toolbox.run("grep", &Value::Null).await.unwrap_err();
        assert_eq!(error.to_string(), "unknown tool: grep");
    }
}
