#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod client;
mod decode;
mod encode;
pub mod page_config;
mod wire;

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

pub use decode::DecodeError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMsg {
    UserMessage { text: String },
    Detach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientMsgRef<'a> {
    UserMessage { text: &'a str },
    Detach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMsg {
    History { entries: Vec<Entry>, busy: bool },
    TurnStarted { text: String },
    BlockStart { kind: BlockKind },
    Delta { text: String },
    TurnDone { stop_reason: Option<String> },
    Notice { text: String },
    Error { message: String },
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

impl From<ClientMsgRef<'_>> for ClientMsg {
    fn from(message: ClientMsgRef<'_>) -> Self {
        match message {
            ClientMsgRef::UserMessage { text } => Self::UserMessage { text: text.into() },
            ClientMsgRef::Detach => Self::Detach,
        }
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
    fn borrowed_client_messages_become_owned() {
        let owned = ClientMsg::from(ClientMsgRef::UserMessage { text: "hi" });
        assert_eq!(owned, ClientMsg::UserMessage { text: "hi".into() });
        assert_eq!(ClientMsg::from(ClientMsgRef::Detach), ClientMsg::Detach);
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

    #[test]
    fn empty_block_constructor() {
        assert_eq!(Block::empty(BlockKind::Thinking).text, "");
    }
}
