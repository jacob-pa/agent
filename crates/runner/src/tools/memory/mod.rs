mod delete;
mod get;
mod list;
mod set;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use anyhow::anyhow;
use serde_json::{Value, json};

use crate::platform::memory::{Key, Memory};
use crate::tools::Tool;

pub use delete::DeleteTool;
pub use get::GetTool;
pub use list::ListTool;
pub use set::SetTool;

const KEPT_ACROSS_RESTARTS: &str = "Your memory is a set of named text notes that survives \
    restarts; it may already hold notes you saved in earlier sessions.";

pub fn memory_tools<M: Memory + 'static>(memory: &'static M) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(ListTool::new(memory)),
        Box::new(GetTool::new(memory)),
        Box::new(SetTool::new(memory)),
        Box::new(DeleteTool::new(memory)),
    ]
}

fn key_in(input: &Value) -> anyhow::Result<Key> {
    Key::parse(text_in(input, "key")?)
}

fn text_in<'a>(input: &'a Value, field: &str) -> anyhow::Result<&'a str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{field} must be a string"))
}

fn key_schema(purpose: &str) -> Value {
    json!({
        "type": "string",
        "description": format!(
            "{purpose} 1 to 64 characters: letters, digits, _ - . and /. Use / to group \
            keys, as in network/router."
        ),
    })
}

fn nothing_under(key: &Key) -> String {
    format!("No value is stored under \"{key}\".")
}

fn bytes(count: usize) -> String {
    match count {
        1 => "1 byte".into(),
        _ => format!("{count} bytes"),
    }
}

struct Usage {
    used: usize,
    max: usize,
}

impl fmt::Display for Usage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} of {} keys used.", self.used, self.max)
    }
}

#[cfg(test)]
mod tests {
    use crate::platform::memory::{Limits, MemorySpy};

    use super::*;

    pub fn memory(limits: Limits) -> &'static MemorySpy {
        let memory = MemorySpy::default();
        memory.limits.returns.set_fn(move |()| limits);
        crate::leak(memory)
    }

    pub const FLASH: Limits = Limits {
        max_keys: Some(64),
        max_value_bytes: 1024,
    };

    pub const FOLDER: Limits = Limits {
        max_keys: None,
        max_value_bytes: 65_536,
    };

    pub fn key(text: &str) -> Key {
        Key::parse(text).unwrap()
    }

    #[test]
    fn offers_list_get_set_and_delete() {
        let names: Vec<String> = memory_tools(memory(FLASH))
            .iter()
            .map(|tool| tool.spec().name)
            .collect();
        assert_eq!(
            names,
            ["memory_list", "memory_get", "memory_set", "memory_delete"]
        );
    }

    #[test]
    fn every_tool_says_the_memory_may_already_hold_notes() {
        for tool in memory_tools(memory(FLASH)) {
            assert!(tool.spec().description.contains(KEPT_ACROSS_RESTARTS));
        }
    }

    #[test]
    fn a_key_must_be_a_string() {
        for input in [json!({}), json!({"key": 1})] {
            assert_eq!(
                key_in(&input).unwrap_err().to_string(),
                "key must be a string"
            );
        }
    }

    #[test]
    fn a_key_must_be_valid() {
        let error = key_in(&json!({"key": "../x"})).unwrap_err();
        assert!(error.to_string().starts_with("invalid key \"../x\""));
    }

    #[test]
    fn counts_bytes_in_words() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(2), "2 bytes");
    }
}
