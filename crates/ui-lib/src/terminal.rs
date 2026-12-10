use ui_protocol::{Block, BlockKind, Entry, Role, ServerMsg};

const DIM_ITALIC: &str = "\x1b[2;3m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";
const PROMPT: &str = "> ";
const REPLACED: &str = "This session was opened in another window.";

#[derive(Default)]
pub struct Renderer {
    color: bool,
    interactive: bool,
    blocks_in_message: usize,
}

impl Renderer {
    pub fn new(color: bool, interactive: bool) -> Self {
        Self {
            color,
            interactive,
            blocks_in_message: 0,
        }
    }

    fn style(&self, code: &'static str) -> &'static str {
        if self.color { code } else { "" }
    }

    pub fn render(&mut self, message: &ServerMsg) -> String {
        match message {
            ServerMsg::History {
                entries,
                busy,
                queued,
            } => self.history(entries, *busy, queued),
            ServerMsg::TurnStarted { text } => {
                self.blocks_in_message = 0;
                if self.interactive {
                    String::new()
                } else {
                    format!("{}\n", self.user_line(text))
                }
            }
            ServerMsg::BlockStart { kind } => {
                let separator = if self.blocks_in_message == 0 {
                    "\n"
                } else {
                    "\n\n"
                };
                self.blocks_in_message += 1;
                format!(
                    "{RESET_IF}{separator}{style}",
                    RESET_IF = self.style(RESET),
                    style = self.block_style(*kind)
                )
            }
            ServerMsg::Delta { text } => text.clone(),
            ServerMsg::TurnDone => {
                self.blocks_in_message = 0;
                format!("{}\n\n{}", self.style(RESET), self.prompt())
            }
            ServerMsg::Queued { text } => self.queued(text),
            ServerMsg::Inserted { text } => self.inserted(text),
            ServerMsg::Notice { text } => self.note(DIM, text),
            ServerMsg::Error { message } | ServerMsg::Refused { message } => {
                self.note(RED, message)
            }
            ServerMsg::Replaced => self.note(DIM, REPLACED),
        }
    }

    // Queued messages are listed before the streaming reply, whose last block the next Delta continues.
    fn history(&mut self, entries: &[Entry], busy: bool, queued: &[String]) -> String {
        let streaming = if busy { streaming_entry(entries) } else { None };
        self.blocks_in_message = streaming.map_or(0, |entry| entry.blocks.len());
        let finished = &entries[..entries.len() - usize::from(streaming.is_some())];
        let mut out: String = finished.iter().map(|entry| self.entry(entry)).collect();
        out.extend(queued.iter().map(|text| self.queued(text)));
        match streaming {
            Some(entry) => out.push_str(&self.open_blocks(&entry.blocks)),
            None if !busy => out.push_str(self.prompt()),
            None => {}
        }
        out
    }

    fn queued(&self, text: &str) -> String {
        self.note(
            DIM,
            &format!("Queued until the agent is ready to read it: {text}"),
        )
    }

    fn inserted(&mut self, text: &str) -> String {
        self.blocks_in_message = 0;
        format!("{}\n{}\n", self.style(RESET), self.user_line(text))
    }

    fn entry(&self, entry: &Entry) -> String {
        match entry.role {
            Role::User => format!("{}\n", self.user_line(&joined_text(entry))),
            Role::Assistant => format!("{}\n", self.closed_blocks(&entry.blocks)),
        }
    }

    fn closed_blocks(&self, blocks: &[Block]) -> String {
        blocks
            .iter()
            .map(|block| format!("{}{}\n", self.open_block(block), self.style(RESET)))
            .collect()
    }

    // Mid-turn: the next Delta continues the last block, so leave its style on.
    fn open_blocks(&self, blocks: &[Block]) -> String {
        match blocks.split_last() {
            Some((last, earlier)) => self.closed_blocks(earlier) + &self.open_block(last),
            None => String::new(),
        }
    }

    fn open_block(&self, block: &Block) -> String {
        format!("\n{}{}", self.block_style(block.kind), block.text)
    }

    fn prompt(&self) -> &'static str {
        if self.interactive { PROMPT } else { "" }
    }

    fn user_line(&self, text: &str) -> String {
        format!("{}{PROMPT}{text}{}", self.style(BOLD), self.style(RESET))
    }

    fn block_style(&self, kind: BlockKind) -> &'static str {
        match kind {
            BlockKind::Thinking => self.style(DIM_ITALIC),
            BlockKind::Text => "",
        }
    }

    fn note(&self, style: &'static str, text: &str) -> String {
        format!(
            "{}\n{}[{text}]{}\n",
            self.style(RESET),
            self.style(style),
            self.style(RESET)
        )
    }

    pub fn waiting(&self) -> String {
        self.note(
            DIM,
            "The runner has not yet taken your previous line; that line was not sent.",
        )
    }

    pub fn disconnected(&self) -> String {
        self.note(DIM, "Disconnected from the runner.")
    }
}

fn streaming_entry(entries: &[Entry]) -> Option<&Entry> {
    entries.last().filter(|entry| entry.role == Role::Assistant)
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
    use super::*;

    fn plain() -> Renderer {
        Renderer {
            interactive: true,
            ..Renderer::default()
        }
    }

    fn render_all(renderer: &mut Renderer, messages: &[ServerMsg]) -> String {
        messages.iter().map(|e| renderer.render(e)).collect()
    }

    fn sample_turn() -> Vec<ServerMsg> {
        vec![
            ServerMsg::TurnStarted { text: "hi".into() },
            ServerMsg::BlockStart {
                kind: BlockKind::Thinking,
            },
            ServerMsg::Delta { text: "hmm".into() },
            ServerMsg::BlockStart {
                kind: BlockKind::Text,
            },
            ServerMsg::Delta { text: "Hel".into() },
            ServerMsg::Delta { text: "lo".into() },
            ServerMsg::TurnDone,
        ]
    }

    #[test]
    fn streams_a_turn_without_color() {
        assert_eq!(
            render_all(&mut plain(), &sample_turn()),
            "\nhmm\n\nHello\n\n> "
        );
    }

    #[test]
    fn piped_echoes_user_line_without_prompt() {
        let mut r = Renderer {
            interactive: false,
            ..plain()
        };
        assert_eq!(
            render_all(&mut r, &sample_turn()),
            "> hi\n\nhmm\n\nHello\n\n"
        );
    }

    #[test]
    fn thinking_is_dim_italic_with_color() {
        let mut r = Renderer {
            color: true,
            ..plain()
        };
        let out = render_all(&mut r, &sample_turn());
        assert!(out.contains(&format!("{DIM_ITALIC}hmm")));
        assert!(out.contains(&format!("{RESET}\n\nHello")));
    }

    #[test]
    fn empty_history_shows_prompt() {
        let event = ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        };
        assert_eq!(plain().render(&event), "> ");
    }

    #[test]
    fn history_renders_entries() {
        let event = ServerMsg::History {
            entries: vec![
                Entry {
                    role: Role::User,
                    blocks: vec![Block::text("hi")],
                },
                Entry {
                    role: Role::Assistant,
                    blocks: vec![Block::text("hello")],
                },
            ],
            busy: false,
            queued: vec![],
        };
        assert_eq!(plain().render(&event), "> hi\n\nhello\n\n> ");
    }

    #[test]
    fn busy_history_leaves_last_block_open_for_deltas() {
        let mut r = Renderer {
            color: true,
            ..plain()
        };
        let history = ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![Block {
                    kind: BlockKind::Thinking,
                    text: "thi".into(),
                }],
            }],
            busy: true,
            queued: vec![],
        };
        let out = render_all(
            &mut r,
            &[
                history,
                ServerMsg::Delta {
                    text: "nking".into(),
                },
            ],
        );
        assert_eq!(out, format!("\n{DIM_ITALIC}thinking"));
        // A following block is separated from the replayed one.
        assert!(
            r.render(&ServerMsg::BlockStart {
                kind: BlockKind::Text
            })
            .contains("\n\n")
        );
    }

    #[test]
    fn busy_history_without_color_keeps_trailing_newlines() {
        let history = ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![Block::text("one"), Block::text("two\n\n")],
            }],
            busy: true,
            queued: vec![],
        };
        assert_eq!(plain().render(&history), "\none\n\ntwo\n\n");
    }

    #[test]
    fn busy_history_ending_with_user_waits_without_prompt() {
        let history = ServerMsg::History {
            entries: vec![Entry {
                role: Role::User,
                blocks: vec![Block::text("hi")],
            }],
            busy: true,
            queued: vec![],
        };
        let mut r = plain();
        assert_eq!(r.render(&history), "> hi\n");
        assert_eq!(
            r.render(&ServerMsg::BlockStart {
                kind: BlockKind::Text
            }),
            "\n"
        );
    }

    #[test]
    fn busy_history_ending_with_an_empty_reply_waits_for_its_first_block() {
        let history = ServerMsg::History {
            entries: vec![
                Entry {
                    role: Role::User,
                    blocks: vec![Block::text("hi")],
                },
                Entry {
                    role: Role::Assistant,
                    blocks: vec![],
                },
            ],
            busy: true,
            queued: vec![],
        };
        let mut r = plain();
        assert_eq!(r.render(&history), "> hi\n");
        assert_eq!(
            r.render(&ServerMsg::BlockStart {
                kind: BlockKind::Text
            }),
            "\n"
        );
    }

    #[test]
    fn user_entry_with_several_blocks_is_one_prompt_line() {
        let history = ServerMsg::History {
            entries: vec![Entry {
                role: Role::User,
                blocks: vec![Block::text("a"), Block::text("b")],
            }],
            busy: false,
            queued: vec![],
        };
        assert_eq!(plain().render(&history), "> a\nb\n> ");
    }

    #[test]
    fn a_queued_message_is_a_note() {
        assert_eq!(
            plain().render(&ServerMsg::Queued { text: "q".into() }),
            "\n[Queued until the agent is ready to read it: q]\n"
        );
    }

    #[test]
    fn an_inserted_message_is_a_user_line_and_starts_a_new_reply() {
        let mut r = plain();
        r.render(&ServerMsg::BlockStart {
            kind: BlockKind::Text,
        });
        let out = render_all(
            &mut r,
            &[
                ServerMsg::Inserted { text: "q".into() },
                ServerMsg::BlockStart {
                    kind: BlockKind::Text,
                },
            ],
        );
        assert_eq!(out, "\n> q\n\n");
    }

    #[test]
    fn history_lists_queued_messages_before_the_streaming_reply() {
        let history = ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![Block::text("work")],
            }],
            busy: true,
            queued: vec!["q".into()],
        };
        assert_eq!(
            plain().render(&history),
            "\n[Queued until the agent is ready to read it: q]\n\nwork"
        );
    }

    #[test]
    fn a_refusal_is_a_red_note() {
        let mut r = Renderer {
            color: true,
            ..plain()
        };
        let refused = ServerMsg::Refused {
            message: "no".into(),
        };
        assert_eq!(r.render(&refused), format!("{RESET}\n{RED}[no]{RESET}\n"));
    }

    #[test]
    fn waiting_says_the_line_was_not_sent() {
        assert!(plain().waiting().contains("not sent"));
    }

    #[test]
    fn replaced_is_a_note() {
        assert_eq!(
            plain().render(&ServerMsg::Replaced),
            format!("\n[{REPLACED}]\n")
        );
    }

    #[test]
    fn notices_and_errors_are_bracketed() {
        assert_eq!(
            plain().render(&ServerMsg::Notice { text: "n".into() }),
            "\n[n]\n"
        );
        assert_eq!(
            plain().render(&ServerMsg::Error {
                message: "e".into()
            }),
            "\n[e]\n"
        );
    }

    #[test]
    fn errors_are_red_notes() {
        let mut r = Renderer {
            color: true,
            ..plain()
        };
        let error = ServerMsg::Error {
            message: "busy".into(),
        };
        assert_eq!(r.render(&error), format!("{RESET}\n{RED}[busy]{RESET}\n"));
    }
}
