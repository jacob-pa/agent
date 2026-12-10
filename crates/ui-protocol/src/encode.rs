use alloc::vec::Vec;

use buffa::{EnumValue, Message};

use crate::wire::client_msg::Kind as ClientKind;
use crate::wire::server_msg::Kind as ServerKind;
use crate::{Block, BlockKind, ClientMsg, Entry, Role, ServerMsg};

impl ClientMsg {
    pub fn encode(self) -> Vec<u8> {
        let kind = Some(self.into());
        crate::wire::ClientMsg { kind }.encode_to_vec()
    }
}

impl ServerMsg {
    pub fn encode(self) -> Vec<u8> {
        let kind = Some(self.into());
        crate::wire::ServerMsg { kind }.encode_to_vec()
    }
}

impl From<ClientMsg> for ClientKind {
    fn from(message: ClientMsg) -> Self {
        match message {
            ClientMsg::UserMessage { text } => Self::UserMessage(crate::wire::UserMessage { text }),
            ClientMsg::Detach => Self::Detach(crate::wire::Detach {}),
            ClientMsg::Reset => Self::Reset(crate::wire::Reset {}),
        }
    }
}

impl From<ServerMsg> for ServerKind {
    fn from(message: ServerMsg) -> Self {
        match message {
            ServerMsg::History {
                entries,
                busy,
                queued,
            } => Self::History(crate::wire::History {
                entries: entries.into_iter().map(Into::into).collect(),
                busy,
                queued,
            }),
            ServerMsg::TurnStarted { text } => Self::TurnStarted(crate::wire::TurnStarted { text }),
            ServerMsg::Queued { text } => Self::Queued(crate::wire::Queued { text }),
            ServerMsg::Inserted { text } => Self::Inserted(crate::wire::Inserted { text }),
            ServerMsg::Refused { message } => Self::Refused(crate::wire::Refused { message }),
            ServerMsg::BlockStart { kind } => {
                Self::BlockStart(crate::wire::BlockStart { kind: kind.into() })
            }
            ServerMsg::Delta { text } => Self::Delta(crate::wire::Delta { text }),
            ServerMsg::TurnDone => Self::TurnDone(crate::wire::TurnDone {}),
            ServerMsg::Notice { text } => Self::Notice(crate::wire::Notice { text }),
            ServerMsg::Error { message } => Self::Error(crate::wire::Error { message }),
            ServerMsg::Replaced => Self::Replaced(crate::wire::Replaced {}),
        }
    }
}

impl From<Entry> for crate::wire::Entry {
    fn from(entry: Entry) -> Self {
        Self {
            role: entry.role.into(),
            blocks: entry.blocks.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<Block> for crate::wire::Block {
    fn from(block: Block) -> Self {
        Self {
            kind: block.kind.into(),
            text: block.text,
        }
    }
}

impl From<Role> for EnumValue<crate::wire::Role> {
    fn from(role: Role) -> Self {
        EnumValue::Known(match role {
            Role::User => crate::wire::Role::ROLE_USER,
            Role::Assistant => crate::wire::Role::ROLE_ASSISTANT,
        })
    }
}

impl From<BlockKind> for EnumValue<crate::wire::BlockKind> {
    fn from(kind: BlockKind) -> Self {
        EnumValue::Known(match kind {
            BlockKind::Text => crate::wire::BlockKind::BLOCK_KIND_TEXT,
            BlockKind::Thinking => crate::wire::BlockKind::BLOCK_KIND_THINKING,
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn user_message_wire_format() {
        let message = ClientMsg::UserMessage { text: "hi".into() };
        assert_eq!(message.encode(), [0x0a, 0x04, 0x0a, 0x02, b'h', b'i']);
    }

    #[test]
    fn detach_wire_format() {
        assert_eq!(ClientMsg::Detach.encode(), [0x12, 0x00]);
    }

    #[test]
    fn reset_wire_format() {
        assert_eq!(ClientMsg::Reset.encode(), [0x1a, 0x00]);
    }

    #[test]
    fn delta_wire_format() {
        let message = ServerMsg::Delta { text: "x".into() };
        assert_eq!(message.encode(), [0x22, 0x03, 0x0a, 0x01, b'x']);
    }

    #[test]
    fn history_wire_format() {
        let message = ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![Block::empty(BlockKind::Thinking)],
            }],
            busy: true,
            queued: vec!["q".into()],
        };
        let entry = [0x08, 0x02, 0x12, 0x02, 0x08, 0x02];
        let mut expected = vec![0x0a, 13, 0x0a, entry.len() as u8];
        expected.extend(entry);
        expected.extend([0x10, 0x01, 0x1a, 0x01, b'q']);
        assert_eq!(message.encode(), expected);
    }
}
