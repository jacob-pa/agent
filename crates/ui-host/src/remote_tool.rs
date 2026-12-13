use anyhow::Context;
use llm::conversation::ToolSpec;
use runner::tools::AnyTool;
use serde_json::Value;
use ui_protocol::tool_host::ToolInfo;

use crate::link::ExecutorLink;

pub struct RemoteTool {
    name: &'static str,
    remote_name: String,
    description: String,
    input_schema: Value,
    link: ExecutorLink,
}

pub async fn remote_tools(link: &ExecutorLink) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let tools = link.list_tools().await?;
    tools
        .into_iter()
        .map(|info| RemoteTool::new(link.clone(), info))
        .map(|tool| tool.map(|tool| Box::new(tool) as Box<dyn AnyTool>))
        .collect()
}

impl RemoteTool {
    fn new(link: ExecutorLink, info: ToolInfo) -> anyhow::Result<Self> {
        let input_schema = serde_json::from_str(&info.input_schema_json)
            .with_context(|| format!("the schema of {}'s tool {}", link.name(), info.name))?;
        let name = format!("{}_{}", link.name(), info.name);
        Ok(Self {
            name: Box::leak(name.into_boxed_str()),
            remote_name: info.name,
            description: info.description,
            input_schema,
            link,
        })
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl AnyTool for RemoteTool {
    fn name(&self) -> &'static str {
        self.name
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
        }
    }

    async fn call(&self, input: &Value) -> anyhow::Result<String> {
        self.link.call(&self.remote_name, &input.to_string()).await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::link::tests::{connect, flag, toolbox};

    fn info(schema: &str) -> ToolInfo {
        ToolInfo {
            name: "ping".into(),
            description: "Pings".into(),
            input_schema_json: schema.into(),
        }
    }

    #[tokio::test]
    async fn each_tool_is_named_after_its_executor() {
        let connected = connect("kitchen", toolbox(flag()));
        let tools = remote_tools(&connected.link).await.unwrap();
        let names: Vec<_> = tools.iter().map(|tool| tool.name()).collect();
        assert_eq!(names, ["kitchen_echo", "kitchen_hang"]);
    }

    #[tokio::test]
    async fn the_spec_is_the_executors_with_the_new_name() {
        let connected = connect("kitchen", toolbox(flag()));
        let tools = remote_tools(&connected.link).await.unwrap();
        let spec = tools[0].spec();
        assert_eq!(spec.name, "kitchen_echo");
        assert_eq!(spec.description, "Echoes");
        assert_eq!(spec.input_schema["required"], json!(["text"]));
    }

    #[tokio::test]
    async fn a_call_runs_the_tool_under_its_own_name_on_the_executor() {
        let connected = connect("kitchen", toolbox(flag()));
        let tools = remote_tools(&connected.link).await.unwrap();
        let output = tools[0].call(&json!({"text": "hi"})).await.unwrap();
        assert_eq!(output, "hi");
    }

    #[tokio::test]
    async fn a_call_the_executor_rejects_is_an_error() {
        let connected = connect("kitchen", toolbox(flag()));
        let tools = remote_tools(&connected.link).await.unwrap();
        let error = tools[0].call(&json!({})).await.unwrap_err();
        assert_eq!(error.to_string(), "invalid input: missing field `text`");
    }

    #[tokio::test]
    async fn an_unconnected_executor_has_no_tools_to_list() {
        let error = remote_tools(&ExecutorLink::new("kitchen")).await.err();
        assert_eq!(
            error.unwrap().to_string(),
            "executor kitchen is not connected"
        );
    }

    #[tokio::test]
    async fn a_schema_that_is_not_json_is_an_error() {
        let error = RemoteTool::new(ExecutorLink::new("kitchen"), info("{")).err();
        assert_eq!(
            error.unwrap().to_string(),
            "the schema of kitchen's tool ping"
        );
    }
}
