use alloc::borrow::ToOwned;
use alloc::vec;
use alloc::vec::Vec;

use protocol::{Block, BlockKind, Entry, Role};
use serde_json::Value;

pub fn entries(messages: &[Value]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for message in messages {
        let blocks = visible_blocks(&message["content"]);
        if !blocks.is_empty() {
            push_entry(&mut entries, role_of(message), blocks);
        }
    }
    entries
}

pub fn push_entry(entries: &mut Vec<Entry>, role: Role, blocks: Vec<Block>) {
    match entries.last_mut() {
        Some(last) if last.role == role && role == Role::Assistant => last.blocks.extend(blocks),
        _ => entries.push(Entry { role, blocks }),
    }
}

fn role_of(message: &Value) -> Role {
    if message["role"] == "assistant" {
        Role::Assistant
    } else {
        Role::User
    }
}

fn visible_blocks(content: &Value) -> Vec<Block> {
    if let Some(text) = content.as_str() {
        return vec![Block::text(text)];
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(visible_block)
        .collect()
}

fn visible_block(block: &Value) -> Option<Block> {
    let (kind, field) = match block["type"].as_str()? {
        "text" => (BlockKind::Text, "text"),
        "thinking" => (BlockKind::Thinking, "thinking"),
        _ => return None,
    };
    let text = block[field].as_str().filter(|text| !text.is_empty())?;
    Some(Block {
        kind,
        text: text.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn thinking(text: &str) -> Block {
        Block {
            kind: BlockKind::Thinking,
            text: text.into(),
        }
    }

    #[test]
    fn string_content_is_one_text_block() {
        let entries = entries(&[json!({"role": "user", "content": "hi"})]);
        assert_eq!(
            entries,
            [Entry {
                role: Role::User,
                blocks: vec![Block::text("hi")]
            }]
        );
    }

    #[test]
    fn keeps_text_and_thinking_blocks() {
        let entries = entries(&[json!({"role": "assistant", "content": [
            {"type": "thinking", "thinking": "hm"},
            {"type": "text", "text": "yes"}
        ]})]);
        assert_eq!(entries[0].blocks, [thinking("hm"), Block::text("yes")]);
    }

    #[test]
    fn hides_other_block_types() {
        let entries = entries(&[json!({"role": "assistant", "content": [
            {"type": "tool_use"},
            {"type": "fallback"},
            {"type": "text", "text": "a"}
        ]})]);
        assert_eq!(entries[0].blocks, [Block::text("a")]);
    }

    #[test]
    fn hides_empty_blocks() {
        let entries = entries(&[
            json!({"role": "assistant", "content": [{"type": "thinking", "thinking": ""}]}),
        ]);
        assert!(entries.is_empty());
    }

    #[test]
    fn skips_tool_result_only_messages() {
        let entries = entries(&[json!({"role": "user", "content": [{"type": "tool_result"}]})]);
        assert!(entries.is_empty());
    }

    #[test]
    fn merges_consecutive_same_role_messages() {
        let entries = entries(&[
            json!({"role": "assistant", "content": [{"type": "text", "text": "a"}]}),
            json!({"role": "user", "content": [{"type": "tool_result"}]}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "b"}]}),
        ]);
        assert_eq!(
            entries,
            [Entry {
                role: Role::Assistant,
                blocks: vec![Block::text("a"), Block::text("b")]
            }]
        );
    }

    #[test]
    fn consecutive_user_messages_stay_separate() {
        let entries = entries(&[
            json!({"role": "user", "content": "first"}),
            json!({"role": "user", "content": "retry"}),
        ]);
        assert_eq!(
            entries,
            [
                Entry {
                    role: Role::User,
                    blocks: vec![Block::text("first")]
                },
                Entry {
                    role: Role::User,
                    blocks: vec![Block::text("retry")]
                }
            ]
        );
    }

    #[test]
    fn alternating_roles_stay_separate() {
        let entries = entries(&[
            json!({"role": "user", "content": "q"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "a"}]}),
        ]);
        assert_eq!(
            entries.iter().map(|e| e.role).collect::<Vec<_>>(),
            [Role::User, Role::Assistant]
        );
    }

    #[test]
    fn push_entry_starts_new_entry_for_new_role() {
        let mut entries = vec![Entry {
            role: Role::User,
            blocks: vec![],
        }];
        push_entry(&mut entries, Role::Assistant, vec![Block::text("a")]);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn push_entry_extends_same_role() {
        let mut entries = vec![Entry {
            role: Role::Assistant,
            blocks: vec![Block::text("a")],
        }];
        push_entry(&mut entries, Role::Assistant, vec![Block::text("b")]);
        assert_eq!(entries[0].blocks.len(), 2);
    }
}
