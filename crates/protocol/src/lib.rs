#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    UserMessage { text: String },
    Detach,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub role: Role,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Text,
    Thinking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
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
    use serde_json::{Value, json};

    fn to_json(value: &impl Serialize) -> Value {
        serde_json::to_value(value).unwrap()
    }

    #[test]
    fn user_message_wire_format() {
        let msg = ClientMsg::UserMessage { text: "hi".into() };
        assert_eq!(to_json(&msg), json!({"type": "user_message", "text": "hi"}));
    }

    #[test]
    fn user_message_parses_from_wire() {
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"user_message","text":"hi"}"#).unwrap();
        assert_eq!(msg, ClientMsg::UserMessage { text: "hi".into() });
    }

    #[test]
    fn detach_wire_format() {
        assert_eq!(to_json(&ClientMsg::Detach), json!({"type": "detach"}));
    }

    #[test]
    fn detach_parses_from_wire() {
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"detach"}"#).unwrap();
        assert_eq!(msg, ClientMsg::Detach);
    }

    #[test]
    fn unknown_client_message_type_is_rejected() {
        assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"nope"}"#).is_err());
    }

    #[test]
    fn history_wire_format() {
        let msg = ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![Block::empty(BlockKind::Thinking)],
            }],
            busy: true,
        };
        assert_eq!(
            to_json(&msg),
            json!({
                "type": "history",
                "busy": true,
                "entries": [{"role": "assistant", "blocks": [{"kind": "thinking", "text": ""}]}],
            })
        );
    }

    #[test]
    fn turn_started_wire_format() {
        let msg = ServerMsg::TurnStarted { text: "go".into() };
        assert_eq!(to_json(&msg), json!({"type": "turn_started", "text": "go"}));
    }

    #[test]
    fn block_start_wire_format() {
        let msg = ServerMsg::BlockStart {
            kind: BlockKind::Text,
        };
        assert_eq!(
            to_json(&msg),
            json!({"type": "block_start", "kind": "text"})
        );
    }

    #[test]
    fn delta_wire_format() {
        let msg = ServerMsg::Delta { text: "x".into() };
        assert_eq!(to_json(&msg), json!({"type": "delta", "text": "x"}));
    }

    #[test]
    fn turn_done_wire_format() {
        let msg = ServerMsg::TurnDone { stop_reason: None };
        assert_eq!(
            to_json(&msg),
            json!({"type": "turn_done", "stop_reason": null})
        );
    }

    #[test]
    fn notice_wire_format() {
        let msg = ServerMsg::Notice { text: "n".into() };
        assert_eq!(to_json(&msg), json!({"type": "notice", "text": "n"}));
    }

    #[test]
    fn error_wire_format() {
        let msg = ServerMsg::Error {
            message: "e".into(),
        };
        assert_eq!(to_json(&msg), json!({"type": "error", "message": "e"}));
    }

    #[test]
    fn replaced_wire_format() {
        assert_eq!(to_json(&ServerMsg::Replaced), json!({"type": "replaced"}));
    }

    #[test]
    fn server_message_round_trips() {
        let msg = ServerMsg::TurnDone {
            stop_reason: Some("end_turn".into()),
        };
        let text = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<ServerMsg>(&text).unwrap(), msg);
    }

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
    fn empty_block_constructor() {
        assert_eq!(Block::empty(BlockKind::Thinking).text, "");
    }
}
