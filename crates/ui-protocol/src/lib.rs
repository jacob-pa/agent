#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod client;
mod decode;
pub mod delegations;
mod encode;
pub mod page_config;
pub mod reply;
pub mod server;
mod wire;

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

pub use decode::DecodeError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMsg {
    UserMessage { text: String },
    Detach,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientMsgRef<'a> {
    UserMessage { text: &'a str },
    Detach,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMsg {
    History {
        entries: Vec<Entry>,
        busy: bool,
        queued: Vec<String>,
    },
    TurnStarted {
        text: String,
    },
    Queued {
        text: String,
    },
    Inserted {
        text: String,
    },
    Refused {
        message: String,
    },
    BlockStart {
        kind: BlockKind,
    },
    Delta {
        text: String,
    },
    TurnDone,
    Notice {
        text: String,
    },
    Error {
        message: String,
    },
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub role: Role,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Thinking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
}

// Consecutive assistant messages (a reply, then the reply after its tool results) read as one entry.
pub fn push_entry(entries: &mut Vec<Entry>, role: Role, blocks: Vec<Block>) {
    match entries.last_mut() {
        Some(last) if last.role == role && role == Role::Assistant => last.blocks.extend(blocks),
        _ => entries.push(Entry { role, blocks }),
    }
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: BlockKind::Text,
            text: text.into(),
        }
    }

    pub fn empty(kind: BlockKind) -> Self {
        Self {
            kind,
            text: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_block_constructor() {
        assert_eq!(
            Block::text("a"),
            Block {
                kind: BlockKind::Text,
                text: "a".into()
            }
        );
    }

    #[test]
    fn role_is_stored_in_snake_case() {
        let stored = serde_json::to_string(&[Role::User, Role::Assistant]).unwrap();
        assert_eq!(stored, r#"["user","assistant"]"#);
        assert_eq!(
            serde_json::from_str::<Role>(r#""user""#).unwrap(),
            Role::User
        );
    }

    fn entry(role: Role, text: &str) -> Entry {
        Entry {
            role,
            blocks: vec![Block::text(text)],
        }
    }

    #[test]
    fn consecutive_assistant_blocks_join_one_entry() {
        let mut entries = vec![entry(Role::Assistant, "a")];
        push_entry(&mut entries, Role::Assistant, vec![Block::text("b")]);
        assert_eq!(
            entries,
            [Entry {
                role: Role::Assistant,
                blocks: vec![Block::text("a"), Block::text("b")]
            }]
        );
    }

    #[test]
    fn consecutive_user_messages_stay_apart() {
        let mut entries = vec![entry(Role::User, "a")];
        push_entry(&mut entries, Role::User, vec![Block::text("b")]);
        assert_eq!(entries, [entry(Role::User, "a"), entry(Role::User, "b")]);
    }

    #[test]
    fn a_new_role_starts_a_new_entry() {
        let mut entries = vec![];
        push_entry(&mut entries, Role::User, vec![Block::text("q")]);
        push_entry(&mut entries, Role::Assistant, vec![Block::text("a")]);
        assert_eq!(
            entries,
            [entry(Role::User, "q"), entry(Role::Assistant, "a")]
        );
    }

    #[test]
    fn empty_block_constructor() {
        assert_eq!(Block::empty(BlockKind::Thinking).text, "");
    }
}
