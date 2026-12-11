use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use llm::conversation::ToolSpec;
use serde_json::{Value, json};

use super::{KEPT_ACROSS_RESTARTS, Usage, bytes, text_in};
use crate::platform::memory::{Entry, Memory};
use crate::tools::Tool;

const MEMORY_LIST: &str = "memory_list";

pub struct ListTool<M: 'static> {
    memory: &'static M,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<M: Memory> Tool for ListTool<M> {
    fn spec(&self) -> ToolSpec {
        list_spec()
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let prefix = prefix_in(input)?;
        let mut entries = self.memory.entries().await?;
        entries.sort_by(|first, second| first.key.cmp(&second.key));
        let usage = self.memory.limits().max_keys.map(|max| Usage {
            used: entries.len(),
            max,
        });
        Ok(listing(&entries, prefix, usage))
    }
}

impl<M: Memory> ListTool<M> {
    pub fn new(memory: &'static M) -> Self {
        Self { memory }
    }
}

fn list_spec() -> ToolSpec {
    ToolSpec {
        name: MEMORY_LIST.into(),
        description: format!(
            "List the keys in your memory, with the size of each note. {KEPT_ACROSS_RESTARTS} \
            Look here before starting a task they could help with, then read the notes you \
            need with memory_get."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "prefix": {"type": "string", "description": "List only keys that start with this, such as network/. Lists every key if left out."},
            },
        }),
    }
}

fn prefix_in(input: &Value) -> anyhow::Result<&str> {
    match input.get("prefix") {
        None | Some(Value::Null) => Ok(""),
        Some(_) => text_in(input, "prefix"),
    }
}

fn listing(entries: &[Entry], prefix: &str, usage: Option<Usage>) -> String {
    let mut lines: Vec<String> = entries
        .iter()
        .filter(|entry| entry.key.starts_with(prefix))
        .map(|entry| format!("{} ({})", entry.key, bytes(entry.bytes)))
        .collect();
    if lines.is_empty() {
        lines.push(nothing_listed(prefix));
    }
    lines.extend(usage.map(|usage| usage.to_string()));
    lines.join("\n")
}

fn nothing_listed(prefix: &str) -> String {
    match prefix {
        "" => "The memory is empty.".into(),
        _ => format!("No keys start with \"{prefix}\"."),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::super::tests::{FLASH, FOLDER, memory};
    use super::*;
    use crate::platform::memory::Limits;

    fn entry(key: &str, bytes: usize) -> Entry {
        Entry {
            key: key.into(),
            bytes,
        }
    }

    async fn list(limits: Limits, entries: Vec<Entry>, input: Value) -> anyhow::Result<String> {
        let memory = memory(limits);
        memory.entries.returns.set_fn(move |_| Ok(entries.clone()));
        ListTool::new(memory).run(&input).await
    }

    fn stored() -> Vec<Entry> {
        Vec::from([
            entry("notes/b", 1),
            entry("network/router", 120),
            entry("notes/a", 7),
        ])
    }

    #[test]
    fn is_named_memory_list_and_needs_nothing() {
        let spec = ListTool::new(memory(FLASH)).spec();
        assert_eq!(spec.name, "memory_list");
        assert_eq!(spec.input_schema.get("required"), None);
    }

    #[test]
    fn tells_the_agent_to_look_before_a_task() {
        let description = ListTool::new(memory(FLASH)).spec().description;
        assert!(description.contains("Look here before starting a task"));
    }

    #[tokio::test]
    async fn lists_every_key_in_order_with_its_size_and_the_usage() {
        let output = list(FLASH, stored(), json!({})).await.unwrap();
        assert_eq!(
            output,
            "network/router (120 bytes)\nnotes/a (7 bytes)\nnotes/b (1 byte)\n3 of 64 keys used."
        );
    }

    #[tokio::test]
    async fn an_unbounded_memory_shows_no_usage() {
        let output = list(FOLDER, stored(), json!({"prefix": null}))
            .await
            .unwrap();
        assert_eq!(
            output,
            "network/router (120 bytes)\nnotes/a (7 bytes)\nnotes/b (1 byte)"
        );
    }

    #[tokio::test]
    async fn a_prefix_lists_only_the_keys_that_start_with_it() {
        let output = list(FOLDER, stored(), json!({"prefix": "notes/"})).await;
        assert_eq!(output.unwrap(), "notes/a (7 bytes)\nnotes/b (1 byte)");
    }

    #[tokio::test]
    async fn the_usage_counts_every_key_even_with_a_prefix() {
        let output = list(FLASH, stored(), json!({"prefix": "network"})).await;
        assert_eq!(
            output.unwrap(),
            "network/router (120 bytes)\n3 of 64 keys used."
        );
    }

    #[tokio::test]
    async fn says_when_the_memory_is_empty() {
        let output = list(FLASH, Vec::new(), json!({})).await.unwrap();
        assert_eq!(output, "The memory is empty.\n0 of 64 keys used.");
    }

    #[tokio::test]
    async fn says_when_no_key_has_the_prefix() {
        let output = list(FOLDER, stored(), json!({"prefix": "wifi/"})).await;
        assert_eq!(output.unwrap(), "No keys start with \"wifi/\".");
    }

    #[tokio::test]
    async fn the_prefix_must_be_a_string() {
        let error = list(FOLDER, stored(), json!({"prefix": 3})).await;
        assert_eq!(error.unwrap_err().to_string(), "prefix must be a string");
    }

    #[tokio::test]
    async fn memory_errors_are_returned() {
        let memory = memory(FLASH);
        memory
            .entries
            .returns
            .set_fn(|_| Err(anyhow!("flash failed")));
        let error = ListTool::new(memory).run(&json!({})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash failed");
    }
}
