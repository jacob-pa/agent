use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use anyhow::bail;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{KEPT_ACROSS_RESTARTS, KEY_RULES, Usage, bytes};
use crate::platform::memory::{Key, Limits, Memory};
use crate::tools::Tool;

pub struct SetTool<M: 'static> {
    memory: &'static M,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetToolConfig {
    #[schemars(description = format!("The note's key. {KEY_RULES}"))]
    key: Key,
    #[schemars(description = "The note's text.")]
    value: String,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<M: Memory> Tool for SetTool<M> {
    type Input = SetToolConfig;

    const NAME: &'static str = "memory_set";

    fn description(&self) -> String {
        format!(
            "Save a text note under a key in your memory, replacing any note already there. \
            {KEPT_ACROSS_RESTARTS} Save what will help you later: facts you found, settings, \
            decisions. {}",
            limits_text(self.memory.limits())
        )
    }

    async fn run(&self, input: SetToolConfig) -> anyhow::Result<String> {
        let SetToolConfig { key, value } = input;
        let value = value.as_str();
        let limits = self.memory.limits();
        check_size(value, limits.max_value_bytes)?;
        let usage = match limits.max_keys {
            Some(max) => Some(self.room_for(&key, max).await?),
            None => None,
        };
        self.memory.set(&key, value).await?;
        Ok(saved(&key, value, usage))
    }
}

impl<M: Memory> SetTool<M> {
    pub fn new(memory: &'static M) -> Self {
        Self { memory }
    }

    async fn room_for(&self, key: &Key, max: usize) -> anyhow::Result<Usage> {
        let entries = self.memory.entries().await?;
        let is_new = !entries.iter().any(|entry| entry.key == key.as_str());
        let used = entries.len() + usize::from(is_new);
        if used > max {
            bail!("the memory already holds {max} keys, the most it can; delete one first");
        }
        Ok(Usage { used, max })
    }
}

fn limits_text(limits: Limits) -> String {
    let value = format!(
        "A note holds at most {} of UTF-8 text",
        bytes(limits.max_value_bytes)
    );
    match limits.max_keys {
        Some(max) => format!("{value}, and the memory holds at most {max} keys."),
        None => format!("{value}."),
    }
}

fn check_size(value: &str, max: usize) -> anyhow::Result<()> {
    if value.len() > max {
        bail!(
            "the note is {}, but at most {} fit; shorten it or split it across keys",
            bytes(value.len()),
            bytes(max)
        );
    }
    Ok(())
}

fn saved(key: &Key, value: &str, usage: Option<Usage>) -> String {
    let saved = format!("Saved \"{key}\" ({}).", bytes(value.len()));
    match usage {
        Some(usage) => format!("{saved} {usage}"),
        None => saved,
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    use anyhow::anyhow;

    use super::super::tests::{FLASH, FOLDER, key, memory};
    use serde_json::{Value, json};

    use super::*;
    use crate::platform::memory::{Entry, MemorySpy};
    use crate::tools::AnyTool;

    fn holding(limits: Limits, keys: &[&str]) -> &'static MemorySpy {
        let memory = memory(limits);
        let entries: Vec<Entry> = keys
            .iter()
            .map(|key| Entry {
                key: key.to_string(),
                bytes: 3,
            })
            .collect();
        memory.entries.returns.set_fn(move |_| Ok(entries.clone()));
        memory.set.returns.set_fn(|_| Ok(()));
        memory
    }

    async fn set(memory: &'static MemorySpy, input: Value) -> anyhow::Result<String> {
        SetTool::new(memory).call(&input).await
    }

    fn numbered_keys(count: usize) -> Vec<String> {
        (0..count).map(|number| format!("k{number}")).collect()
    }

    #[test]
    fn is_named_memory_set_and_needs_a_key_and_value() {
        let spec = SetTool::new(memory(FLASH)).spec();
        assert_eq!(spec.name, "memory_set");
        assert_eq!(spec.input_schema["required"], json!(["key", "value"]));
    }

    #[test]
    fn describes_the_limits_of_a_bounded_memory() {
        let description = SetTool::new(memory(FLASH)).spec().description;
        assert!(description.ends_with(
            "A note holds at most 1024 bytes of UTF-8 text, and the memory holds at most 64 keys."
        ));
    }

    #[test]
    fn describes_only_the_note_size_when_any_number_of_notes_fit() {
        let description = SetTool::new(memory(FOLDER)).spec().description;
        assert!(description.ends_with("A note holds at most 65536 bytes of UTF-8 text."));
    }

    #[tokio::test]
    async fn saves_a_new_note_and_counts_it() {
        let memory = holding(FLASH, &["a", "b"]);
        let output = set(memory, json!({"key": "c", "value": "hello"})).await;
        assert_eq!(output.unwrap(), "Saved \"c\" (5 bytes). 3 of 64 keys used.");
        assert_eq!(memory.set.arguments, vec![(key("c"), "hello".to_string())]);
    }

    #[tokio::test]
    async fn replacing_a_note_does_not_count_it_twice() {
        let memory = holding(FLASH, &["a", "b"]);
        let output = set(memory, json!({"key": "b", "value": "x"})).await;
        assert_eq!(output.unwrap(), "Saved \"b\" (1 byte). 2 of 64 keys used.");
    }

    #[tokio::test]
    async fn the_last_free_key_can_be_used() {
        let keys = numbered_keys(63);
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let output = set(holding(FLASH, &keys), json!({"key": "new", "value": ""})).await;
        assert_eq!(
            output.unwrap(),
            "Saved \"new\" (0 bytes). 64 of 64 keys used."
        );
    }

    #[tokio::test]
    async fn a_full_memory_refuses_a_new_key() {
        let keys = numbered_keys(64);
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let memory = holding(FLASH, &keys);
        let error = set(memory, json!({"key": "new", "value": "x"})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "the memory already holds 64 keys, the most it can; delete one first"
        );
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn a_full_memory_still_replaces_a_note() {
        let keys = numbered_keys(64);
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let output = set(holding(FLASH, &keys), json!({"key": "k5", "value": "x"})).await;
        assert_eq!(
            output.unwrap(),
            "Saved \"k5\" (1 byte). 64 of 64 keys used."
        );
    }

    #[tokio::test]
    async fn an_unbounded_memory_is_not_listed_first() {
        let memory = holding(FOLDER, &[]);
        let output = set(memory, json!({"key": "a", "value": "xy"})).await;
        assert_eq!(output.unwrap(), "Saved \"a\" (2 bytes).");
        assert!(memory.entries.arguments.is_empty());
    }

    #[tokio::test]
    async fn the_largest_note_fits() {
        let value = "é".repeat(512);
        let output = set(holding(FLASH, &[]), json!({"key": "a", "value": value})).await;
        assert!(output.unwrap().starts_with("Saved \"a\" (1024 bytes)."));
    }

    #[tokio::test]
    async fn a_larger_note_is_refused() {
        let memory = holding(FLASH, &[]);
        let value = "x".repeat(1025);
        let error = set(memory, json!({"key": "a", "value": value})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "the note is 1025 bytes, but at most 1024 bytes fit; shorten it or split it across keys"
        );
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn the_value_must_be_a_string() {
        let memory = holding(FLASH, &[]);
        let error = set(memory, json!({"key": "a", "value": 5})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "invalid input: invalid type: integer `5`, expected a string"
        );
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn a_bad_key_never_reaches_the_memory() {
        let memory = holding(FLASH, &[]);
        let error = set(memory, json!({"key": "", "value": "x"})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "invalid input: invalid key \"\": it is empty"
        );
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn unknown_fields_never_reach_the_memory() {
        let memory = holding(FLASH, &[]);
        let input = json!({"key": "a", "value": "x", "append": true});
        let error = set(memory, input).await.unwrap_err().to_string();
        assert!(
            error.starts_with("invalid input: unknown field `append`"),
            "{error}"
        );
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn listing_errors_are_returned() {
        let memory = holding(FLASH, &[]);
        memory
            .entries
            .returns
            .set_fn(|_| Err(anyhow!("flash failed")));
        let error = set(memory, json!({"key": "a", "value": "x"})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash failed");
        assert!(memory.set.arguments.is_empty());
    }

    #[tokio::test]
    async fn saving_errors_are_returned() {
        let memory = holding(FLASH, &[]);
        memory.set.returns.set_fn(|_| Err(anyhow!("flash is full")));
        let error = set(memory, json!({"key": "a", "value": "x"})).await;
        assert_eq!(error.unwrap_err().to_string(), "flash is full");
    }
}
