use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{KEPT_ACROSS_RESTARTS, KEY_RULES, nothing_under};
use crate::platform::memory::{Key, Memory};
use crate::tools::Tool;

pub struct DeleteTool<M: 'static> {
    memory: &'static M,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteToolConfig {
    #[schemars(description = format!("The key of the note to delete. {KEY_RULES}"))]
    key: Key,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<M: Memory> Tool for DeleteTool<M> {
    type Input = DeleteToolConfig;

    const NAME: &'static str = "memory_delete";

    fn description(&self) -> String {
        format!(
            "Delete the note stored under a key in your memory, for good. \
            {KEPT_ACROSS_RESTARTS} Delete notes that are wrong or no longer needed."
        )
    }

    async fn run(&self, input: DeleteToolConfig) -> anyhow::Result<String> {
        let key = input.key;
        Ok(match self.memory.delete(&key).await? {
            true => format!("Deleted \"{key}\"."),
            false => nothing_under(&key),
        })
    }
}

impl<M: Memory> DeleteTool<M> {
    pub fn new(memory: &'static M) -> Self {
        Self { memory }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use anyhow::anyhow;

    use super::super::tests::{FLASH, key, memory};
    use serde_json::json;

    use super::*;
    use crate::tools::AnyTool;

    async fn delete(existed: bool) -> String {
        let memory = memory(FLASH);
        memory.delete.returns.set_fn(move |_| Ok(existed));
        let output = DeleteTool::new(memory)
            .call(&json!({"key": "old"}))
            .await
            .unwrap();
        assert_eq!(memory.delete.arguments, vec![key("old")]);
        output
    }

    #[test]
    fn is_named_memory_delete_and_needs_a_key() {
        let spec = DeleteTool::new(memory(FLASH)).spec();
        assert_eq!(spec.name, "memory_delete");
        assert_eq!(spec.input_schema["required"], json!(["key"]));
    }

    #[tokio::test]
    async fn says_the_note_was_deleted() {
        assert_eq!(delete(true).await, "Deleted \"old\".");
    }

    #[tokio::test]
    async fn says_when_there_was_nothing_to_delete() {
        assert_eq!(delete(false).await, "No value is stored under \"old\".");
    }

    #[tokio::test]
    async fn a_bad_key_never_reaches_the_memory() {
        let memory = memory(FLASH);
        let error = DeleteTool::new(memory).call(&json!({})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "invalid input: missing field `key`"
        );
        assert!(memory.delete.arguments.is_empty());
    }

    #[tokio::test]
    async fn memory_errors_are_returned() {
        let memory = memory(FLASH);
        memory
            .delete
            .returns
            .set_fn(|_| Err(anyhow!("flash failed")));
        let error = DeleteTool::new(memory).call(&json!({"key": "a"})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash failed");
    }
}
