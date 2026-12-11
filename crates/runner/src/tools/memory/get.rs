use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{KEPT_ACROSS_RESTARTS, KEY_RULES, nothing_under};
use crate::platform::memory::{Key, Memory};
use crate::tools::Tool;

pub struct GetTool<M: 'static> {
    memory: &'static M,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetToolConfig {
    #[schemars(description = format!("The note's key. {KEY_RULES}"))]
    key: Key,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<M: Memory> Tool for GetTool<M> {
    type Input = GetToolConfig;

    const NAME: &'static str = "memory_get";

    fn description(&self) -> String {
        format!(
            "Read the note stored under a key in your memory. {KEPT_ACROSS_RESTARTS} \
            memory_list shows the keys."
        )
    }

    async fn run(&self, input: GetToolConfig) -> anyhow::Result<String> {
        let key = input.key;
        let value = self.memory.get(&key).await?;
        Ok(value.map_or_else(|| nothing_under(&key), |value| shown(&key, value)))
    }
}

impl<M: Memory> GetTool<M> {
    pub fn new(memory: &'static M) -> Self {
        Self { memory }
    }
}

fn shown(key: &Key, value: String) -> String {
    if value.is_empty() {
        return format!("The note under \"{key}\" is empty.");
    }
    value
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use anyhow::anyhow;

    use super::super::tests::{FLASH, key, memory};
    use serde_json::json;

    use super::*;
    use crate::tools::AnyTool;

    async fn read(stored: Option<&'static str>) -> String {
        let memory = memory(FLASH);
        memory
            .get
            .returns
            .set_fn(move |_| Ok(stored.map(String::from)));
        let output = GetTool::new(memory)
            .call(&json!({"key": "notes/a"}))
            .await
            .unwrap();
        assert_eq!(memory.get.arguments, vec![key("notes/a")]);
        output
    }

    #[test]
    fn is_named_memory_get_and_needs_a_key() {
        let spec = GetTool::new(memory(FLASH)).spec();
        assert_eq!(spec.name, "memory_get");
        assert_eq!(spec.input_schema["required"], json!(["key"]));
    }

    #[tokio::test]
    async fn returns_the_stored_value_as_it_is() {
        assert_eq!(read(Some("channel 6\n")).await, "channel 6\n");
    }

    #[tokio::test]
    async fn says_when_nothing_is_stored() {
        assert_eq!(read(None).await, "No value is stored under \"notes/a\".");
    }

    #[tokio::test]
    async fn says_when_the_value_is_empty() {
        assert_eq!(read(Some("")).await, "The note under \"notes/a\" is empty.");
    }

    #[tokio::test]
    async fn a_bad_key_never_reaches_the_memory() {
        let memory = memory(FLASH);
        let error = GetTool::new(memory).call(&json!({"key": "a b"})).await;
        assert!(
            error
                .unwrap_err()
                .to_string()
                .starts_with("invalid input: invalid key \"a b\"")
        );
        assert!(memory.get.arguments.is_empty());
    }

    #[tokio::test]
    async fn memory_errors_are_returned() {
        let memory = memory(FLASH);
        memory.get.returns.set_fn(|_| Err(anyhow!("flash failed")));
        let error = GetTool::new(memory).call(&json!({"key": "a"})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash failed");
    }
}
