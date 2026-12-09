use async_trait::async_trait;
use serde_json::Value;

#[cfg_attr(test, autospy::autospy)]
#[async_trait]
pub trait Tools: Send + Sync {
    fn definitions(&self) -> Vec<Value>;
    async fn run(&self, name: &str, input: &Value) -> Result<String, String>;
}

pub struct Toolbox;

#[async_trait]
impl Tools for Toolbox {
    fn definitions(&self) -> Vec<Value> {
        Vec::new()
    }

    async fn run(&self, name: &str, _input: &Value) -> Result<String, String> {
        Err(format!("unknown tool: {name}"))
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
        assert_eq!(
            Toolbox.run("grep", &Value::Null).await,
            Err("unknown tool: grep".into())
        );
    }
}
