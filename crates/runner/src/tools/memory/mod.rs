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

use crate::platform::memory::{Key, Memory};
use crate::tools::AnyTool;

pub use delete::DeleteTool;
pub use get::GetTool;
pub use list::ListTool;
pub use set::SetTool;

const KEY_RULES: &str = "1 to 64 characters: letters, digits, _ - . and /. Use / to group \
    keys, as in network/router.";
const KEPT_ACROSS_RESTARTS: &str = "Your memory is a set of named text notes that survives \
    restarts; it may already hold notes you saved in earlier sessions.";

pub fn memory_tools<M: Memory + 'static>(memory: &'static M) -> Vec<Box<dyn AnyTool>> {
    vec![
        Box::new(ListTool::new(memory)),
        Box::new(GetTool::new(memory)),
        Box::new(SetTool::new(memory)),
        Box::new(DeleteTool::new(memory)),
    ]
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
    fn counts_bytes_in_words() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(2), "2 bytes");
    }
}
