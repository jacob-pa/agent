use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use buffa::{EnumValue, Message, MessageView};

use crate::wire::client_msg::KindView as ClientKindView;
use crate::wire::server_msg::Kind as ServerKind;
use crate::{Block, BlockKind, ClientMsgRef, Entry, Incoming, Pending, Role, ServerMsg};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Malformed(buffa::DecodeError),
    NoKind,
    UnknownRole(i32),
    UnknownBlockKind(i32),
}

impl Display for DecodeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Malformed(error) => write!(f, "malformed message: {error}"),
            Self::NoKind => f.write_str("the message is of no kind this version knows"),
            Self::UnknownRole(value) => write!(f, "unknown role {value}"),
            Self::UnknownBlockKind(value) => write!(f, "unknown block kind {value}"),
        }
    }
}

impl core::error::Error for DecodeError {}

impl From<buffa::DecodeError> for DecodeError {
    fn from(error: buffa::DecodeError) -> Self {
        Self::Malformed(error)
    }
}

impl<'a> ClientMsgRef<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let view = crate::wire::ClientMsgView::decode_view(bytes)?;
        match view.kind.ok_or(DecodeError::NoKind)? {
            ClientKindView::UserMessage(message) => Ok(Self::UserMessage { text: message.text }),
            ClientKindView::Detach(_) => Ok(Self::Detach),
            ClientKindView::Reset(_) => Ok(Self::Reset),
        }
    }
}

impl ServerMsg {
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let message = crate::wire::ServerMsg::decode_from_slice(bytes)?;
        message.kind.ok_or(DecodeError::NoKind)?.try_into()
    }
}

impl TryFrom<ServerKind> for ServerMsg {
    type Error = DecodeError;

    fn try_from(kind: ServerKind) -> Result<Self, DecodeError> {
        Ok(match kind {
            ServerKind::History(history) => Self::History {
                entries: collect(history.entries)?,
                busy: history.busy,
                queued: history.queued.into_iter().map(Into::into).collect(),
            },
            ServerKind::TurnStarted(started) => Self::TurnStarted { text: started.text },
            ServerKind::Queued(queued) => Self::Queued(queued.into()),
            ServerKind::Inserted(inserted) => Self::Inserted(Incoming {
                text: inserted.text,
                from: inserted.from,
            }),
            ServerKind::Refused(refused) => Self::Refused {
                message: refused.message,
            },
            ServerKind::BlockStart(start) => Self::BlockStart {
                kind: start.kind.try_into()?,
            },
            ServerKind::Delta(delta) => Self::Delta { text: delta.text },
            ServerKind::TurnDone(_) => Self::TurnDone,
            ServerKind::Notice(notice) => Self::Notice { text: notice.text },
            ServerKind::Error(error) => Self::Error {
                message: error.message,
            },
            ServerKind::Replaced(_) => Self::Replaced,
        })
    }
}

fn collect<W, T: TryFrom<W, Error = DecodeError>>(items: Vec<W>) -> Result<Vec<T>, DecodeError> {
    items.into_iter().map(T::try_from).collect()
}

impl TryFrom<crate::wire::Entry> for Entry {
    type Error = DecodeError;

    fn try_from(entry: crate::wire::Entry) -> Result<Self, DecodeError> {
        Ok(Self {
            role: entry.role.try_into()?,
            blocks: collect(entry.blocks)?,
            from: entry.from,
        })
    }
}

impl From<crate::wire::Queued> for Pending {
    fn from(queued: crate::wire::Queued) -> Self {
        if queued.reset {
            return Self::Reset;
        }
        Self::Message(Incoming {
            text: queued.text,
            from: queued.from,
        })
    }
}

impl TryFrom<crate::wire::Block> for Block {
    type Error = DecodeError;

    fn try_from(block: crate::wire::Block) -> Result<Self, DecodeError> {
        Ok(Self {
            kind: block.kind.try_into()?,
            text: block.text,
        })
    }
}

impl TryFrom<EnumValue<crate::wire::Role>> for Role {
    type Error = DecodeError;

    fn try_from(role: EnumValue<crate::wire::Role>) -> Result<Self, DecodeError> {
        match role.as_known() {
            Some(crate::wire::Role::ROLE_USER) => Ok(Self::User),
            Some(crate::wire::Role::ROLE_ASSISTANT) => Ok(Self::Assistant),
            _ => Err(DecodeError::UnknownRole(role.to_i32())),
        }
    }
}

impl TryFrom<EnumValue<crate::wire::BlockKind>> for BlockKind {
    type Error = DecodeError;

    fn try_from(kind: EnumValue<crate::wire::BlockKind>) -> Result<Self, DecodeError> {
        match kind.as_known() {
            Some(crate::wire::BlockKind::BLOCK_KIND_TEXT) => Ok(Self::Text),
            Some(crate::wire::BlockKind::BLOCK_KIND_THINKING) => Ok(Self::Thinking),
            _ => Err(DecodeError::UnknownBlockKind(kind.to_i32())),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;
    use crate::ClientMsg;

    fn round_trip(message: ServerMsg) -> ServerMsg {
        ServerMsg::decode(&message.clone().encode()).unwrap()
    }

    fn assert_round_trips(message: ServerMsg) {
        assert_eq!(round_trip(message.clone()), message);
    }

    fn server_bytes(kind: ServerKind) -> Vec<u8> {
        crate::wire::ServerMsg { kind: Some(kind) }.encode_to_vec()
    }

    fn block_start_of(kind: crate::wire::BlockKind) -> Vec<u8> {
        server_bytes(ServerKind::BlockStart(crate::wire::BlockStart {
            kind: EnumValue::Known(kind),
        }))
    }

    fn history_with_role(role: EnumValue<crate::wire::Role>) -> Vec<u8> {
        let entry = crate::wire::Entry {
            from: Default::default(),
            role,
            blocks: vec![],
        };
        server_bytes(ServerKind::History(crate::wire::History {
            entries: vec![entry],
            busy: false,
            queued: vec![],
        }))
    }

    #[test]
    fn user_message_is_read_without_copying_its_text() {
        let bytes = ClientMsg::UserMessage { text: "hi".into() }.encode();
        let ClientMsgRef::UserMessage { text } = ClientMsgRef::decode(&bytes).unwrap() else {
            panic!("not a user message");
        };
        assert_eq!(text, "hi");
        assert!(bytes.as_ptr_range().contains(&text.as_ptr()));
    }

    #[test]
    fn detach_is_read() {
        let bytes = ClientMsg::Detach.encode();
        assert_eq!(ClientMsgRef::decode(&bytes), Ok(ClientMsgRef::Detach));
    }

    #[test]
    fn reset_is_read() {
        let bytes = ClientMsg::Reset.encode();
        assert_eq!(ClientMsgRef::decode(&bytes), Ok(ClientMsgRef::Reset));
    }

    #[test]
    fn client_message_of_no_kind_is_refused() {
        assert_eq!(ClientMsgRef::decode(&[]), Err(DecodeError::NoKind));
    }

    #[test]
    fn malformed_client_message_is_refused() {
        assert!(matches!(
            ClientMsgRef::decode(&[0x0a, 0x05]),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn history_round_trips() {
        assert_round_trips(ServerMsg::History {
            entries: vec![
                Entry {
                    from: Default::default(),
                    role: Role::User,
                    blocks: vec![Block::text("hi")],
                },
                Entry {
                    from: Default::default(),
                    role: Role::Assistant,
                    blocks: vec![Block::empty(BlockKind::Thinking), Block::text("yo")],
                },
            ],
            busy: true,
            queued: vec![
                Pending::user("next"),
                Pending::Reset,
                Pending::user("after"),
            ],
        });
    }

    #[test]
    fn turn_messages_round_trip() {
        assert_round_trips(ServerMsg::TurnStarted { text: "go".into() });
        assert_round_trips(ServerMsg::BlockStart {
            kind: BlockKind::Text,
        });
        assert_round_trips(ServerMsg::Delta { text: "x".into() });
    }

    #[test]
    fn queue_messages_round_trip() {
        assert_round_trips(ServerMsg::Queued(Pending::user("q")));
        assert_round_trips(ServerMsg::Inserted(Incoming::user("q")));
        assert_round_trips(ServerMsg::Queued(Pending::Message(Incoming::from_peer(
            "p", "q",
        ))));
        assert_round_trips(ServerMsg::Queued(Pending::Reset));
        assert_round_trips(ServerMsg::Inserted(Incoming::from_peer("p", "q")));
        assert_round_trips(ServerMsg::Refused {
            message: "r".into(),
        });
    }

    #[test]
    fn turn_done_round_trips() {
        assert_round_trips(ServerMsg::TurnDone);
    }

    #[test]
    fn notes_round_trip() {
        assert_round_trips(ServerMsg::Notice { text: "n".into() });
        assert_round_trips(ServerMsg::Error {
            message: "e".into(),
        });
        assert_round_trips(ServerMsg::Replaced);
    }

    #[test]
    fn server_message_of_no_kind_is_refused() {
        assert_eq!(ServerMsg::decode(&[]), Err(DecodeError::NoKind));
    }

    #[test]
    fn malformed_server_message_is_refused() {
        assert!(matches!(
            ServerMsg::decode(&[0xff]),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn unspecified_block_kind_is_refused() {
        let bytes = block_start_of(crate::wire::BlockKind::BLOCK_KIND_UNSPECIFIED);
        assert_eq!(
            ServerMsg::decode(&bytes),
            Err(DecodeError::UnknownBlockKind(0))
        );
    }

    #[test]
    fn unknown_block_kind_is_refused() {
        let bytes = server_bytes(ServerKind::BlockStart(crate::wire::BlockStart {
            kind: EnumValue::Unknown(7),
        }));
        assert_eq!(
            ServerMsg::decode(&bytes),
            Err(DecodeError::UnknownBlockKind(7))
        );
    }

    #[test]
    fn unspecified_role_is_refused() {
        let bytes = history_with_role(EnumValue::Known(crate::wire::Role::ROLE_UNSPECIFIED));
        assert_eq!(ServerMsg::decode(&bytes), Err(DecodeError::UnknownRole(0)));
    }

    #[test]
    fn unknown_role_is_refused() {
        let bytes = history_with_role(EnumValue::Unknown(9));
        assert_eq!(ServerMsg::decode(&bytes), Err(DecodeError::UnknownRole(9)));
    }

    #[test]
    fn errors_describe_themselves() {
        let malformed = DecodeError::Malformed(buffa::DecodeError::UnexpectedEof);
        assert_eq!(
            malformed.to_string(),
            "malformed message: unexpected end of buffer"
        );
        assert_eq!(
            DecodeError::NoKind.to_string(),
            "the message is of no kind this version knows"
        );
        assert_eq!(DecodeError::UnknownRole(3).to_string(), "unknown role 3");
        assert_eq!(
            DecodeError::UnknownBlockKind(4).to_string(),
            "unknown block kind 4"
        );
    }
}
