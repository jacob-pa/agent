use alloc::vec::Vec;

use ui_protocol::{Block, BlockKind, Entry};

use llm::conversation::{Content, Message};

pub fn entries(messages: &[Message]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for message in messages {
        let blocks = visible_blocks(&message.content);
        if !blocks.is_empty() {
            push_message(&mut entries, message, blocks);
        }
    }
    entries
}

fn push_message(entries: &mut Vec<Entry>, message: &Message, blocks: Vec<Block>) {
    match &message.from {
        Some(peer) => entries.push(Entry {
            role: message.role,
            blocks,
            from: peer.clone(),
        }),
        None => ui_protocol::push_entry(entries, message.role, blocks),
    }
}

fn visible_blocks(content: &[Content]) -> Vec<Block> {
    content.iter().filter_map(visible_block).collect()
}

fn visible_block(content: &Content) -> Option<Block> {
    let (kind, text) = match content {
        Content::Text { text, .. } => (BlockKind::Text, text),
        Content::Thinking { text, .. } => (BlockKind::Thinking, text),
        _ => return None,
    };
    (!text.is_empty()).then(|| Block {
        kind,
        text: text.clone(),
    })
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use serde_json::json;
    use ui_protocol::Role;

    use super::*;
    use llm::conversation::{ToolCall, ToolResult};
    use llm::providers::Provider;

    fn thinking(text: &str) -> Block {
        Block {
            kind: BlockKind::Thinking,
            text: text.into(),
        }
    }

    fn tool_result() -> Content {
        Content::ToolResult(ToolResult {
            call_id: "t".into(),
            name: "echo".into(),
            output: "out".into(),
            is_error: false,
        })
    }

    #[test]
    fn user_text_is_one_text_block() {
        let entries = entries(&[Message::user_text("hi")]);
        assert_eq!(
            entries,
            [Entry {
                from: Default::default(),
                role: Role::User,
                blocks: vec![Block::text("hi")]
            }]
        );
    }

    #[test]
    fn a_reply_from_another_agent_is_marked_with_its_name() {
        let entries = entries(&[
            Message::from_peer("helper", "done"),
            Message::from_peer("other", "also"),
        ]);
        let senders: Vec<&str> = entries.iter().map(|entry| entry.from.as_str()).collect();
        assert_eq!(senders, ["helper", "other"]);
        assert_eq!(entries[0].blocks, [Block::text("done")]);
    }

    #[test]
    fn keeps_text_and_thinking_blocks() {
        let entries = entries(&[Message::assistant(vec![
            Content::thinking("hm"),
            Content::text("yes"),
        ])]);
        assert_eq!(entries[0].blocks, [thinking("hm"), Block::text("yes")]);
    }

    #[test]
    fn hides_tool_calls_and_opaque_blocks() {
        let entries = entries(&[Message::assistant(vec![
            Content::ToolCall(ToolCall {
                id: "t".into(),
                name: "echo".into(),
                input: json!({}),
                extra: None,
            }),
            Content::Opaque {
                provider: Provider::Anthropic,
                data: json!({"type": "fallback"}),
            },
            Content::text("a"),
        ])]);
        assert_eq!(entries[0].blocks, [Block::text("a")]);
    }

    #[test]
    fn hides_empty_blocks() {
        let entries = entries(&[Message::assistant(vec![Content::thinking("")])]);
        assert!(entries.is_empty());
    }

    #[test]
    fn skips_tool_result_only_messages() {
        let entries = entries(&[Message::user(vec![tool_result()])]);
        assert!(entries.is_empty());
    }

    #[test]
    fn merges_consecutive_same_role_messages() {
        let entries = entries(&[
            Message::assistant(vec![Content::text("a")]),
            Message::user(vec![tool_result()]),
            Message::assistant(vec![Content::text("b")]),
        ]);
        assert_eq!(
            entries,
            [Entry {
                from: Default::default(),
                role: Role::Assistant,
                blocks: vec![Block::text("a"), Block::text("b")]
            }]
        );
    }

    #[test]
    fn consecutive_user_messages_stay_separate() {
        let entries = entries(&[Message::user_text("first"), Message::user_text("retry")]);
        assert_eq!(
            entries,
            [
                Entry {
                    from: Default::default(),
                    role: Role::User,
                    blocks: vec![Block::text("first")]
                },
                Entry {
                    from: Default::default(),
                    role: Role::User,
                    blocks: vec![Block::text("retry")]
                }
            ]
        );
    }

    #[test]
    fn alternating_roles_stay_separate() {
        let entries = entries(&[
            Message::user_text("q"),
            Message::assistant(vec![Content::text("a")]),
        ]);
        assert_eq!(
            entries.iter().map(|e| e.role).collect::<Vec<_>>(),
            [Role::User, Role::Assistant]
        );
    }
}
