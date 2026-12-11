use ratatui::style::Style;
use ratatui::text::Line;
use ui_protocol::{BlockKind, Entry, Incoming, Role, ServerMsg};

pub const REPLACED: &str = "This session was opened in another window.";

#[derive(Debug, Default)]
pub struct Transcript {
    items: Vec<Item>,
    open_block: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Message { from: String, text: String },
    Block { kind: BlockKind, text: String },
    Note { error: bool, text: String },
}

impl Transcript {
    pub fn receive(&mut self, message: &ServerMsg) {
        match message {
            ServerMsg::History { entries, busy, .. } => self.replace(entries, *busy),
            ServerMsg::TurnStarted { text } => self.push_message(&Incoming::user(text.clone())),
            ServerMsg::Inserted(incoming) => self.push_message(incoming),
            ServerMsg::BlockStart { kind } => self.begin_block(*kind),
            ServerMsg::Delta { text } => self.append(text),
            ServerMsg::TurnDone => self.open_block = None,
            ServerMsg::Notice { text } => self.note(false, text),
            ServerMsg::Error { message } | ServerMsg::Refused { message } => {
                self.note(true, message)
            }
            ServerMsg::Replaced => self.note(false, REPLACED),
            ServerMsg::Queued(_) => {}
        }
    }

    pub fn note(&mut self, error: bool, text: &str) {
        self.items.push(Item::Note {
            error,
            text: text.into(),
        });
    }

    pub fn lines(&self) -> Vec<Line<'_>> {
        let mut lines = Vec::new();
        for item in &self.items {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.extend(item.lines());
        }
        lines
    }

    // A busy runner's history ends with the reply it is streaming, which the next Delta continues.
    fn replace(&mut self, entries: &[Entry], busy: bool) {
        self.items = entries.iter().flat_map(entry_items).collect();
        let streaming = busy
            && entries
                .last()
                .is_some_and(|entry| entry.role == Role::Assistant);
        self.open_block = streaming.then(|| self.items.len() - 1);
    }

    fn push_message(&mut self, incoming: &Incoming) {
        self.open_block = None;
        self.items.push(Item::Message {
            from: incoming.from.clone(),
            text: incoming.text.clone(),
        });
    }

    fn begin_block(&mut self, kind: BlockKind) {
        self.items.push(Item::Block {
            kind,
            text: String::new(),
        });
        self.open_block = Some(self.items.len() - 1);
    }

    fn append(&mut self, delta: &str) {
        if let Some(Item::Block { text, .. }) = self.open_block.map(|index| &mut self.items[index])
        {
            text.push_str(delta);
        }
    }
}

fn entry_items(entry: &Entry) -> Vec<Item> {
    match entry.role {
        Role::User => vec![Item::Message {
            from: entry.from.clone(),
            text: joined_text(entry),
        }],
        Role::Assistant => entry
            .blocks
            .iter()
            .map(|block| Item::Block {
                kind: block.kind,
                text: block.text.clone(),
            })
            .collect(),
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

impl Item {
    fn lines(&self) -> Vec<Line<'_>> {
        match self {
            Self::Message { from, text } if from.is_empty() => user_lines(text),
            Self::Message { from, text } => {
                let header = Line::styled(format!("[Reply from {from}]"), Style::new().bold());
                [header]
                    .into_iter()
                    .chain(styled_lines(text, Style::new()))
                    .collect()
            }
            Self::Block { kind, text } => styled_lines(text, block_style(*kind)).collect(),
            Self::Note { error, text } => {
                vec![Line::styled(format!("[{text}]"), note_style(*error))]
            }
        }
    }
}

fn user_lines(text: &str) -> Vec<Line<'_>> {
    text.split('\n')
        .enumerate()
        .map(|(index, line)| {
            let prefix = if index == 0 { "> " } else { "  " };
            Line::styled(format!("{prefix}{line}"), Style::new().bold())
        })
        .collect()
}

fn styled_lines(text: &str, style: Style) -> impl Iterator<Item = Line<'_>> {
    text.split('\n').map(move |line| Line::styled(line, style))
}

fn block_style(kind: BlockKind) -> Style {
    match kind {
        BlockKind::Text => Style::new(),
        BlockKind::Thinking => Style::new().dim().italic(),
    }
}

fn note_style(error: bool) -> Style {
    if error {
        Style::new().red()
    } else {
        Style::new().dim()
    }
}

#[cfg(test)]
mod tests {
    use ui_protocol::Block;

    use super::*;

    fn texts(transcript: &Transcript) -> Vec<String> {
        transcript.lines().iter().map(ToString::to_string).collect()
    }

    fn after(messages: &[ServerMsg]) -> Transcript {
        let mut transcript = Transcript::default();
        messages
            .iter()
            .for_each(|message| transcript.receive(message));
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

    fn block(kind: BlockKind) -> ServerMsg {
        ServerMsg::BlockStart { kind }
    }

    fn delta(text: &str) -> ServerMsg {
        ServerMsg::Delta { text: text.into() }
    }

    #[test]
    fn a_turn_streams_its_blocks_under_the_message() {
        let transcript = after(&[
            ServerMsg::TurnStarted { text: "hi".into() },
            block(BlockKind::Thinking),
            delta("hm"),
            block(BlockKind::Text),
            delta("Hel"),
            delta("lo"),
            ServerMsg::TurnDone,
        ]);
        assert_eq!(texts(&transcript), ["> hi", "", "hm", "", "Hello"]);
    }

    #[test]
    fn thinking_is_dim_italic_and_text_plain() {
        let transcript = after(&[
            block(BlockKind::Thinking),
            delta("hm"),
            block(BlockKind::Text),
        ]);
        let lines = transcript.lines();
        assert_eq!(lines[0].style, Style::new().dim().italic());
        assert_eq!(lines[2].style, Style::new());
    }

    #[test]
    fn a_users_message_is_bold_and_its_later_lines_indented() {
        let transcript = after(&[ServerMsg::TurnStarted {
            text: "a\nb".into(),
        }]);
        assert_eq!(texts(&transcript), ["> a", "  b"]);
        assert_eq!(transcript.lines()[1].style, Style::new().bold());
    }

    #[test]
    fn a_reply_from_another_agent_is_headed_with_its_sender() {
        let reply = ServerMsg::Inserted(Incoming::from_peer("helper", "done\nok"));
        assert_eq!(
            texts(&after(&[reply])),
            ["[Reply from helper]", "done", "ok"]
        );
    }

    #[test]
    fn notices_are_dim_and_errors_and_refusals_red() {
        let transcript = after(&[
            ServerMsg::Notice { text: "n".into() },
            ServerMsg::Error {
                message: "e".into(),
            },
            ServerMsg::Refused {
                message: "r".into(),
            },
        ]);
        assert_eq!(texts(&transcript), ["[n]", "", "[e]", "", "[r]"]);
        let lines = transcript.lines();
        assert_eq!(lines[0].style, Style::new().dim());
        assert_eq!(lines[2].style, Style::new().red());
        assert_eq!(lines[4].style, Style::new().red());
    }

    #[test]
    fn being_replaced_is_noted() {
        assert_eq!(
            texts(&after(&[ServerMsg::Replaced])),
            [format!("[{REPLACED}]")]
        );
    }

    #[test]
    fn a_history_replaces_everything_shown() {
        let reply = entry(Role::Assistant, vec![Block::text("a")]);
        let user = entry(Role::User, vec![Block::text("q"), Block::text("more")]);
        let transcript = after(&[
            ServerMsg::Notice { text: "old".into() },
            history(vec![user, reply], false),
        ]);
        assert_eq!(texts(&transcript), ["> q", "  more", "", "a"]);
    }

    #[test]
    fn an_empty_history_clears_the_transcript() {
        let transcript = after(&[
            ServerMsg::Notice { text: "old".into() },
            history(vec![], false),
        ]);
        assert!(transcript.lines().is_empty());
    }

    #[test]
    fn a_busy_history_ending_in_a_reply_lets_the_next_delta_continue_it() {
        let streaming = entry(Role::Assistant, vec![Block::text("par")]);
        let transcript = after(&[history(vec![streaming], true), delta("tial")]);
        assert_eq!(texts(&transcript), ["partial"]);
    }

    #[test]
    fn a_delta_after_an_idle_history_is_dropped() {
        let reply = entry(Role::Assistant, vec![Block::text("done")]);
        assert_eq!(
            texts(&after(&[history(vec![reply], false), delta("x")])),
            ["done"]
        );
    }

    #[test]
    fn a_busy_history_ending_in_a_message_has_no_block_to_continue() {
        let asked = entry(Role::User, vec![Block::text("q")]);
        assert_eq!(
            texts(&after(&[history(vec![asked], true), delta("x")])),
            ["> q"]
        );
    }

    #[test]
    fn a_note_mid_block_does_not_take_the_next_delta() {
        let transcript = after(&[
            block(BlockKind::Text),
            delta("a"),
            ServerMsg::Notice { text: "n".into() },
            delta("b"),
        ]);
        assert_eq!(texts(&transcript), ["ab", "", "[n]"]);
    }

    #[test]
    fn a_delta_after_the_turn_is_done_is_dropped() {
        let transcript = after(&[block(BlockKind::Text), ServerMsg::TurnDone, delta("x")]);
        assert_eq!(texts(&transcript), [""]);
    }

    #[test]
    fn a_message_entering_mid_turn_ends_the_open_block() {
        let transcript = after(&[
            block(BlockKind::Text),
            ServerMsg::Inserted(Incoming::user("also")),
            delta("x"),
        ]);
        assert_eq!(texts(&transcript), ["", "", "> also"]);
    }

    #[test]
    fn a_queued_message_is_not_part_of_the_transcript() {
        let queued = ServerMsg::Queued(ui_protocol::Pending::user("later"));
        assert!(after(&[queued]).lines().is_empty());
    }

    #[test]
    fn notes_can_be_added_by_the_client() {
        let mut transcript = Transcript::default();
        transcript.note(true, "not sent");
        assert_eq!(texts(&transcript), ["[not sent]"]);
    }
}
