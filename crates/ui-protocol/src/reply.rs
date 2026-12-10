use alloc::string::String;
use alloc::vec::Vec;

use crate::{Block, BlockKind, Entry, Role};

const TEXT_BLOCK_SEPARATOR: &str = "\n\n";

#[derive(Debug, Default)]
pub struct ReplyText {
    text: String,
    block: Option<BlockKind>,
}

impl ReplyText {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn into_text(self) -> String {
        self.text
    }

    pub fn block_started(&mut self, kind: BlockKind) -> &str {
        self.block = Some(kind);
        if kind == BlockKind::Text && !self.text.is_empty() {
            return self.append(TEXT_BLOCK_SEPARATOR);
        }
        ""
    }

    // The runner always starts a block before its deltas; a stray delta is kept rather than lost.
    pub fn delta(&mut self, text: &str) -> &str {
        if self.block == Some(BlockKind::Thinking) {
            return "";
        }
        self.append(text)
    }

    // A client that fell behind gets the history instead; it holds the reply text that was missed.
    pub fn resynced(&mut self, entries: &[Entry]) -> &str {
        let blocks = reply_blocks(entries);
        self.block = blocks.last().map(|block| block.kind);
        let full = reply_text(blocks);
        let missed_from = if full.starts_with(&self.text) {
            self.text.len()
        } else {
            full.len()
        };
        self.text = full;
        &self.text[missed_from..]
    }

    fn append(&mut self, text: &str) -> &str {
        let start = self.text.len();
        self.text.push_str(text);
        &self.text[start..]
    }
}

fn reply_blocks(entries: &[Entry]) -> &[Block] {
    match entries.last() {
        Some(entry) if entry.role == Role::Assistant => &entry.blocks,
        _ => &[],
    }
}

fn reply_text(blocks: &[Block]) -> String {
    let texts = blocks.iter().filter(|block| block.kind == BlockKind::Text);
    let texts: Vec<&str> = texts.map(|block| block.text.as_str()).collect();
    texts.join(TEXT_BLOCK_SEPARATOR)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn entry(role: Role, blocks: Vec<Block>) -> Entry {
        Entry {
            from: Default::default(),
            role,
            blocks,
        }
    }

    fn thinking(text: &str) -> Block {
        Block {
            kind: BlockKind::Thinking,
            text: text.into(),
        }
    }

    #[test]
    fn text_blocks_are_kept_and_thinking_dropped() {
        let mut reply = ReplyText::default();
        assert_eq!(reply.block_started(BlockKind::Thinking), "");
        assert_eq!(reply.delta("hmm"), "");
        assert_eq!(reply.block_started(BlockKind::Text), "");
        assert_eq!(reply.delta("Hel"), "Hel");
        assert_eq!(reply.delta("lo"), "lo");
        assert_eq!(reply.text(), "Hello");
    }

    #[test]
    fn text_blocks_are_separated_by_a_blank_line() {
        let mut reply = ReplyText::default();
        reply.block_started(BlockKind::Text);
        reply.delta("one");
        reply.block_started(BlockKind::Thinking);
        assert_eq!(reply.block_started(BlockKind::Text), "\n\n");
        reply.delta("two");
        assert_eq!(reply.into_text(), "one\n\ntwo");
    }

    #[test]
    fn a_delta_before_any_block_is_kept() {
        let mut reply = ReplyText::default();
        assert_eq!(reply.delta("x"), "x");
    }

    #[test]
    fn a_resync_gives_the_text_that_was_missed() {
        let mut reply = ReplyText::default();
        reply.block_started(BlockKind::Text);
        reply.delta("Hel");
        let streamed = entry(Role::Assistant, vec![thinking("hm"), Block::text("Hello")]);
        assert_eq!(reply.resynced(&[streamed]), "lo");
        assert_eq!(reply.delta(" there"), " there");
        assert_eq!(reply.text(), "Hello there");
    }

    #[test]
    fn thinking_resumed_after_a_resync_stays_dropped() {
        let mut reply = ReplyText::default();
        reply.resynced(&[entry(Role::Assistant, vec![thinking("hm")])]);
        assert_eq!(reply.delta("more"), "");
    }

    #[test]
    fn a_resync_without_a_reply_yet_gives_nothing() {
        let mut reply = ReplyText::default();
        let question = entry(Role::User, vec![Block::text("q")]);
        assert_eq!(reply.resynced(&[question]), "");
        assert_eq!(reply.resynced(&[]), "");
    }

    #[test]
    fn a_resync_that_disagrees_takes_the_history_but_gives_nothing() {
        let mut reply = ReplyText::default();
        reply.delta("stray");
        let kept = entry(Role::Assistant, vec![Block::text("kept")]);
        assert_eq!(reply.resynced(&[kept]), "");
        assert_eq!(reply.text(), "kept");
    }
}
