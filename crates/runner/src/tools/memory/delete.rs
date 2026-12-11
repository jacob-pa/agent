use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use llm::conversation::ToolSpec;
use serde_json::{Value, json};

use super::{KEPT_ACROSS_RESTARTS, key_in, key_schema, nothing_under};
use crate::platform::memory::Memory;
use crate::tools::Tool;

const MEMORY_DELETE: &str = "memory_delete";

pub struct DeleteTool<M: 'static> {
    memory: &'static M,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<M: Memory> Tool for DeleteTool<M> {
    fn spec(&self) -> ToolSpec {
        delete_spec()
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let key = key_in(input)?;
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

fn delete_spec() -> ToolSpec {
    ToolSpec {
        name: MEMORY_DELETE.into(),
        description: format!(
            "Delete the note stored under a key in your memory, for good. \
            {KEPT_ACROSS_RESTARTS} Delete notes that are wrong or no longer needed."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {"key": key_schema("The key of the note to delete.")},
            "required": ["key"],
        }),
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use anyhow::anyhow;

    use super::super::tests::{FLASH, key, memory};
    use super::*;

    async fn delete(existed: bool) -> String {
        let memory = memory(FLASH);
        memory.delete.returns.set_fn(move |_| Ok(existed));
        let output = DeleteTool::new(memory)
            .run(&json!({"key": "old"}))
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
        let error = DeleteTool::new(memory).run(&json!({})).await;
        assert_eq!(error.unwrap_err().to_string(), "key must be a string");
        assert!(memory.delete.arguments.is_empty());
    }

    #[tokio::test]
    async fn memory_errors_are_returned() {
        let memory = memory(FLASH);
        memory
            .delete
            .returns
            .set_fn(|_| Err(anyhow!("flash failed")));
        let error = DeleteTool::new(memory).run(&json!({"key": "a"})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash failed");
    }
}
