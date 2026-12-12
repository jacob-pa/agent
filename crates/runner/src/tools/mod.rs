pub mod ask_agent;
pub mod files;
pub mod get_time;
pub mod input;
pub mod wait_for_agents;
pub mod wake_after;
pub mod wake_at;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;

use llm::conversation::ToolSpec;

pub mod memory;
pub mod network;
pub mod shutdown;

#[derive(Default)]
pub struct Toolbox {
    tools: Vec<Box<dyn AnyTool>>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Tool: crate::MaybeSend + crate::MaybeSync {
    type Input: DeserializeOwned + JsonSchema + crate::MaybeSend;

    const NAME: &'static str;

    fn description(&self) -> String;

    async fn run(&self, input: Self::Input) -> anyhow::Result<String>;
}

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait AnyTool: crate::MaybeSend + crate::MaybeSync {
    fn name(&self) -> &'static str;
    fn spec(&self) -> ToolSpec;
    async fn call(&self, input: &Value) -> anyhow::Result<String>;
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<T: Tool> AnyTool for T {
    fn name(&self) -> &'static str {
        T::NAME
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: T::NAME.into(),
            description: self.description(),
            input_schema: input::schema::<T::Input>(),
        }
    }

    async fn call(&self, input: &Value) -> anyhow::Result<String> {
        self.run(input::parse(input)?).await
    }
}

impl Toolbox {
    pub fn new(tools: Vec<Box<dyn AnyTool>>) -> Self {
        Self { tools }
    }

    pub fn definitions(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|tool| tool.spec()).collect()
    }

    pub async fn run(&self, name: &str, input: &Value) -> anyhow::Result<String> {
        let tool = self
            .find(name)
            .ok_or_else(|| anyhow!("unknown tool: {name}"))?;
        tool.call(input).await
    }

    fn find(&self, name: &str) -> Option<&dyn AnyTool> {
        self.tools
            .iter()
            .map(Box::as_ref)
            .find(|tool| tool.name() == name)
    }
}

fn bytes(count: usize) -> String {
    match count {
        1 => "1 byte".into(),
        _ => format!("{count} bytes"),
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

    fn tool(name: &'static str, output: &'static str) -> AnyToolSpy {
        let tool = AnyToolSpy::default();
        tool.name.returns.set_fn(move |_| name);
        tool.spec.returns.set_fn(move |_| spec(name));
        tool.call.returns.set_fn(move |_| Ok(output.into()));
        tool
    }

    fn toolbox(tools: &[&AnyToolSpy]) -> Toolbox {
        let boxed = tools
            .iter()
            .map(|&tool| Box::new(tool.clone()) as Box<dyn AnyTool>);
        Toolbox::new(boxed.collect())
    }

    #[test]
    fn counts_bytes_in_words() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(2), "2 bytes");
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
        assert_eq!(grep.call.arguments, [json!({"x": 1})]);
        assert!(read.call.arguments.is_empty());
    }

    #[tokio::test]
    async fn tool_errors_are_returned() {
        let read = tool("read", "");
        read.call.returns.set_fn(|_| Err(anyhow!("boom")));
        let error = toolbox(&[&read]).run("read", &Value::Null).await;
        assert_eq!(error.unwrap_err().to_string(), "boom");
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let read = tool("read", "");
        let error = toolbox(&[&read]).run("grep", &Value::Null).await;
        assert_eq!(error.unwrap_err().to_string(), "unknown tool: grep");
        assert!(read.call.arguments.is_empty());
    }

    #[derive(serde::Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoToolConfig {
        #[schemars(description = "What to echo.")]
        text: String,
    }

    struct Echo;

    #[async_trait::async_trait]
    impl Tool for Echo {
        type Input = EchoToolConfig;

        const NAME: &'static str = "echo";

        fn description(&self) -> String {
            "Echoes".into()
        }

        async fn run(&self, input: EchoToolConfig) -> anyhow::Result<String> {
            Ok(input.text)
        }
    }

    async fn echo(input: Value) -> anyhow::Result<String> {
        Echo.call(&input).await
    }

    #[test]
    fn a_typed_tool_is_named_by_its_constant() {
        assert_eq!(AnyTool::name(&Echo), "echo");
    }

    #[test]
    fn a_typed_tool_spec_carries_the_schema_of_its_input() {
        assert_eq!(
            Echo.spec(),
            ToolSpec {
                name: "echo".into(),
                description: "Echoes".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {"text": {"type": "string", "description": "What to echo."}},
                    "required": ["text"],
                    "additionalProperties": false,
                }),
            }
        );
    }

    #[tokio::test]
    async fn a_typed_tool_runs_with_its_parsed_input() {
        assert_eq!(echo(json!({"text": "hi"})).await.unwrap(), "hi");
    }

    #[tokio::test]
    async fn input_missing_a_field_is_refused() {
        let error = echo(json!({})).await.unwrap_err();
        assert_eq!(error.to_string(), "invalid input: missing field `text`");
    }

    #[tokio::test]
    async fn input_with_an_unknown_field_is_refused() {
        let error = echo(json!({"text": "hi", "shell": "rm"}))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid input: unknown field `shell`, expected `text`"
        );
    }
}
