use ui_protocol::{Block, BlockKind, Entry, Incoming, Role, ServerMsg};

pub const REPLACED: &str = "This session was opened in another window.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    Notice,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Message(Incoming),
    Reply(Vec<Block>),
    Note { kind: NoteKind, text: String },
}

/// How the transcript changed, so a UI that keeps what it drew can update only that.
#[derive(Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Nothing,
    Rebuilt,
    Added(usize),
    BlockStarted { item: usize, kind: BlockKind },
    Appended { item: usize, text: &'a str },
}

#[derive(Debug, Default)]
pub struct Transcript {
    items: Vec<Item>,
    open_reply: Option<usize>,
}

impl Transcript {
    pub fn receive<'a>(&mut self, message: &'a ServerMsg) -> Change<'a> {
        match message {
            ServerMsg::History { entries, busy, .. } => self.replace(entries, *busy),
            ServerMsg::TurnStarted { text } => self.push_message(Incoming::user(text.clone())),
            ServerMsg::Inserted(incoming) => self.push_message(incoming.clone()),
            ServerMsg::BlockStart { kind } => self.begin_block(*kind),
            ServerMsg::Delta { text } => self.append(text),
            ServerMsg::TurnDone => self.close_reply(),
            ServerMsg::Notice { text } => self.note(NoteKind::Notice, text),
            ServerMsg::Error { message } | ServerMsg::Refused { message } => {
                self.note(NoteKind::Error, message)
            }
            ServerMsg::Replaced => self.note(NoteKind::Notice, REPLACED),
            ServerMsg::Queued(_) => Change::Nothing,
        }
    }

    pub fn note(&mut self, kind: NoteKind, text: &str) -> Change<'static> {
        self.push(Item::Note {
            kind,
            text: text.into(),
        })
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    // A busy runner's history ends with the reply it is streaming, which the next Delta continues.
    fn replace(&mut self, entries: &[Entry], busy: bool) -> Change<'static> {
        self.items = entries.iter().map(entry_item).collect();
        let streaming = busy
            && entries
                .last()
                .is_some_and(|entry| entry.role == Role::Assistant);
        self.open_reply = streaming.then(|| self.items.len() - 1);
        Change::Rebuilt
    }

    fn push(&mut self, item: Item) -> Change<'static> {
        self.items.push(item);
        Change::Added(self.items.len() - 1)
    }

    fn push_message(&mut self, incoming: Incoming) -> Change<'static> {
        self.close_reply();
        self.push(Item::Message(incoming))
    }

    fn close_reply(&mut self) -> Change<'static> {
        self.open_reply = None;
        Change::Nothing
    }

    fn begin_block(&mut self, kind: BlockKind) -> Change<'static> {
        let block = Block {
            kind,
            text: String::new(),
        };
        match self.open_reply_blocks() {
            Some((item, blocks)) => {
                blocks.push(block);
                Change::BlockStarted { item, kind }
            }
            None => self.open_new_reply(block),
        }
    }

    fn open_new_reply(&mut self, block: Block) -> Change<'static> {
        let change = self.push(Item::Reply(vec![block]));
        self.open_reply = Some(self.items.len() - 1);
        change
    }

    fn append<'a>(&mut self, text: &'a str) -> Change<'a> {
        let Some((item, blocks)) = self.open_reply_blocks() else {
            return Change::Nothing;
        };
        match blocks.last_mut() {
            Some(block) => {
                block.text.push_str(text);
                Change::Appended { item, text }
            }
            None => Change::Nothing,
        }
    }

    fn open_reply_blocks(&mut self) -> Option<(usize, &mut Vec<Block>)> {
        let item = self.open_reply?;
        reply_blocks(&mut self.items[item]).map(|blocks| (item, blocks))
    }
}

fn reply_blocks(item: &mut Item) -> Option<&mut Vec<Block>> {
    match item {
        Item::Reply(blocks) => Some(blocks),
        _ => None,
    }
}

fn entry_item(entry: &Entry) -> Item {
    match entry.role {
        Role::User => Item::Message(Incoming {
            text: joined_text(entry),
            from: entry.from.clone(),
        }),
        Role::Assistant => Item::Reply(entry.blocks.clone()),
    }
}

fn joined_text(entry: &Entry) -> String {
    let texts: Vec<&str> = entry
        .blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect();
    texts.join("\n")
}

#[cfg(test)]
mod tests {
    use ui_protocol::Pending;

    use super::*;

    fn after(messages: &[ServerMsg]) -> Transcript {
        let mut transcript = Transcript::default();
        for message in messages {
            transcript.receive(message);
        }
        transcript
    }

    fn entry(role: Role, blocks: Vec<Block>) -> Entry {
        Entry {
            role,
            blocks,
            from: String::new(),
        }
    }

    fn history(entries: Vec<Entry>, busy: bool) -> ServerMsg {
        ServerMsg::History {
            entries,
            busy,
            queued: vec![],
        }
    }

    fn block_start(kind: BlockKind) -> ServerMsg {
        ServerMsg::BlockStart { kind }
    }

    fn delta(text: &str) -> ServerMsg {
        ServerMsg::Delta { text: text.into() }
    }

    fn block(kind: BlockKind, text: &str) -> Block {
        Block {
            kind,
            text: text.into(),
        }
    }

    fn notice(text: &str) -> Item {
        Item::Note {
            kind: NoteKind::Notice,
            text: text.into(),
        }
    }

    #[test]
    fn a_turn_streams_its_blocks_into_one_reply_under_the_message() {
        let transcript = after(&[
            ServerMsg::TurnStarted { text: "hi".into() },
            block_start(BlockKind::Thinking),
            delta("hm"),
            block_start(BlockKind::Text),
            delta("Hel"),
            delta("lo"),
            ServerMsg::TurnDone,
        ]);
        assert_eq!(
            transcript.items(),
            [
                Item::Message(Incoming::user("hi")),
                Item::Reply(vec![
                    block(BlockKind::Thinking, "hm"),
                    block(BlockKind::Text, "Hello")
                ]),
            ]
        );
    }

    #[test]
    fn each_message_says_what_changed() {
        let mut transcript = Transcript::default();
        let started = ServerMsg::TurnStarted { text: "hi".into() };
        assert_eq!(transcript.receive(&started), Change::Added(0));
        let text = block_start(BlockKind::Text);
        assert_eq!(transcript.receive(&text), Change::Added(1));
        assert_eq!(
            transcript.receive(&delta("a")),
            Change::Appended { item: 1, text: "a" }
        );
        let thinking = block_start(BlockKind::Thinking);
        assert_eq!(
            transcript.receive(&thinking),
            Change::BlockStarted {
                item: 1,
                kind: BlockKind::Thinking
            }
        );
        assert_eq!(transcript.receive(&ServerMsg::TurnDone), Change::Nothing);
        assert_eq!(transcript.receive(&history(vec![], false)), Change::Rebuilt);
    }

    #[test]
    fn notices_errors_and_refusals_become_notes() {
        let transcript = after(&[
            ServerMsg::Notice { text: "n".into() },
            ServerMsg::Error {
                message: "e".into(),
            },
            ServerMsg::Refused {
                message: "r".into(),
            },
        ]);
        let error = |text: &str| Item::Note {
            kind: NoteKind::Error,
            text: text.into(),
        };
        assert_eq!(transcript.items(), [notice("n"), error("e"), error("r")]);
    }

    #[test]
    fn being_replaced_is_noted() {
        assert_eq!(after(&[ServerMsg::Replaced]).items(), [notice(REPLACED)]);
    }

    #[test]
    fn a_reply_from_another_agent_keeps_its_sender() {
        let reply = Incoming::from_peer("helper", "done");
        let transcript = after(&[ServerMsg::Inserted(reply.clone())]);
        assert_eq!(transcript.items(), [Item::Message(reply)]);
    }

    #[test]
    fn a_history_replaces_everything_and_joins_a_messages_blocks() {
        let reply = entry(Role::Assistant, vec![Block::text("a")]);
        let mut asked = entry(Role::User, vec![Block::text("q"), Block::text("more")]);
        asked.from = "helper".into();
        let transcript = after(&[
            ServerMsg::Notice { text: "old".into() },
            history(vec![asked, reply], false),
        ]);
        assert_eq!(
            transcript.items(),
            [
                Item::Message(Incoming::from_peer("helper", "q\nmore")),
                Item::Reply(vec![Block::text("a")]),
            ]
        );
    }

    #[test]
    fn a_busy_history_ending_in_a_reply_lets_the_next_delta_continue_it() {
        let streaming = entry(Role::Assistant, vec![Block::text("par")]);
        let transcript = after(&[history(vec![streaming], true), delta("tial")]);
        assert_eq!(
            transcript.items(),
            [Item::Reply(vec![Block::text("partial")])]
        );
    }

    #[test]
    fn a_busy_history_ending_in_a_reply_lets_the_next_block_join_it() {
        let streaming = entry(Role::Assistant, vec![Block::text("a")]);
        let transcript = after(&[history(vec![streaming], true), block_start(BlockKind::Text)]);
        assert_eq!(
            transcript.items(),
            [Item::Reply(vec![Block::text("a"), Block::text("")])]
        );
    }

    #[test]
    fn a_delta_into_a_reply_with_no_blocks_is_dropped() {
        let empty = entry(Role::Assistant, vec![]);
        let mut transcript = after(&[history(vec![empty], true)]);
        assert_eq!(transcript.receive(&delta("x")), Change::Nothing);
        assert_eq!(transcript.items(), [Item::Reply(vec![])]);
    }

    #[test]
    fn a_delta_after_an_idle_history_is_dropped() {
        let reply = entry(Role::Assistant, vec![Block::text("done")]);
        let transcript = after(&[history(vec![reply], false), delta("x")]);
        assert_eq!(transcript.items(), [Item::Reply(vec![Block::text("done")])]);
    }

    #[test]
    fn a_busy_history_ending_in_a_message_has_no_reply_to_continue() {
        let asked = entry(Role::User, vec![Block::text("q")]);
        let transcript = after(&[history(vec![asked], true), delta("x")]);
        assert_eq!(transcript.items(), [Item::Message(Incoming::user("q"))]);
    }

    #[test]
    fn a_note_mid_reply_does_not_take_the_next_delta() {
        let transcript = after(&[
            block_start(BlockKind::Text),
            delta("a"),
            ServerMsg::Notice { text: "n".into() },
            delta("b"),
        ]);
        assert_eq!(
            transcript.items(),
            [Item::Reply(vec![Block::text("ab")]), notice("n")]
        );
    }

    #[test]
    fn a_delta_after_the_turn_is_done_is_dropped() {
        let transcript = after(&[
            block_start(BlockKind::Text),
            ServerMsg::TurnDone,
            delta("x"),
        ]);
        assert_eq!(transcript.items(), [Item::Reply(vec![Block::text("")])]);
    }

    #[test]
    fn a_message_entering_mid_turn_closes_the_reply() {
        let transcript = after(&[
            block_start(BlockKind::Text),
            ServerMsg::Inserted(Incoming::user("also")),
            delta("x"),
        ]);
        assert_eq!(
            transcript.items(),
            [
                Item::Reply(vec![Block::text("")]),
                Item::Message(Incoming::user("also"))
            ]
        );
    }

    #[test]
    fn a_queued_message_is_not_part_of_the_transcript() {
        let mut transcript = Transcript::default();
        let queued = ServerMsg::Queued(Pending::user("later"));
        assert_eq!(transcript.receive(&queued), Change::Nothing);
        assert!(transcript.items().is_empty());
    }

    #[test]
    fn notes_can_be_added_by_the_client() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.note(NoteKind::Notice, "hello"), Change::Added(0));
        assert_eq!(transcript.items(), [notice("hello")]);
    }

    #[test]
    fn only_a_reply_has_blocks_to_stream_into() {
        assert_eq!(reply_blocks(&mut notice("n")), None);
        let mut reply = Item::Reply(vec![]);
        assert_eq!(reply_blocks(&mut reply), Some(&mut vec![]));
    }
}
