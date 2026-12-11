pub mod wait_for_agents;
pub mod wake_after;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use serde_json::Value;

use llm::conversation::ToolSpec;

pub mod memory;

#[derive(Default)]
pub struct Toolbox {
    tools: Vec<Box<dyn Tool>>,
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Tool: crate::MaybeSend + crate::MaybeSync {
    fn spec(&self) -> ToolSpec;
    async fn run(&self, input: &Value) -> anyhow::Result<String>;
}

impl Toolbox {
    pub fn new(tools: Vec<Box<dyn Tool>>) -> Self {
        Self { tools }
    }

    pub fn definitions(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|tool| tool.spec()).collect()
    }

    pub async fn run(&self, name: &str, input: &Value) -> anyhow::Result<String> {
        let tool = self
            .find(name)
            .ok_or_else(|| anyhow!("unknown tool: {name}"))?;
        tool.run(input).await
    }

    fn find(&self, name: &str) -> Option<&dyn Tool> {
        self.tools
            .iter()
            .map(Box::as_ref)
            .find(|tool| tool.spec().name == name)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
        }
    }

    fn tool(name: &'static str, output: &'static str) -> ToolSpy {
        let tool = ToolSpy::default();
        tool.spec.returns.set_fn(move |_| spec(name));
        tool.run.returns.set_fn(move |_| Ok(output.into()));
        tool
    }

    fn toolbox(tools: &[&ToolSpy]) -> Toolbox {
        let boxed = tools
            .iter()
            .map(|&tool| Box::new(tool.clone()) as Box<dyn Tool>);
        Toolbox::new(boxed.collect())
    }

    #[test]
    fn default_toolbox_is_empty() {
        assert!(Toolbox::default().definitions().is_empty());
    }

    #[test]
    fn lists_each_tool_spec_in_order() {
        let toolbox = toolbox(&[&tool("read", ""), &tool("grep", "")]);
        assert_eq!(toolbox.definitions(), [spec("read"), spec("grep")]);
    }

    #[tokio::test]
    async fn runs_the_tool_with_the_matching_name() {
        let (read, grep) = (tool("read", "file"), tool("grep", "match"));
        let toolbox = toolbox(&[&read, &grep]);
        let output = toolbox.run("grep", &json!({"x": 1})).await.unwrap();
        assert_eq!(output, "match");
        assert_eq!(grep.run.arguments, [json!({"x": 1})]);
        assert!(read.run.arguments.is_empty());
    }

    #[tokio::test]
    async fn tool_errors_are_returned() {
        let read = tool("read", "");
        read.run.returns.set_fn(|_| Err(anyhow!("boom")));
        let error = toolbox(&[&read]).run("read", &Value::Null).await;
        assert_eq!(error.unwrap_err().to_string(), "boom");
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let read = tool("read", "");
        let error = toolbox(&[&read]).run("grep", &Value::Null).await;
        assert_eq!(error.unwrap_err().to_string(), "unknown tool: grep");
        assert!(read.run.arguments.is_empty());
    }
}
