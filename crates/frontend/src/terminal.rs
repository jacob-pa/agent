//! Terminal chat: talks to the runner directly (no web server needed).
//!
//! Type a line and press Enter to send it. While the agent is working, lines
//! are not sent. When stdin is piped, each line waits for the previous turn to
//! finish, and the client exits once stdin ends and the last turn is done.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use protocol::{Block, BlockKind, ClientMsg, Entry, Role, ServerMsg};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

pub async fn run(runner_url: &str) -> anyhow::Result<()> {
    let (socket, _) = tokio_tungstenite::connect_async(runner_url)
        .await
        .with_context(|| format!("connecting to the runner at {runner_url}"))?;
    let (mut sink, mut frames) = socket.split();

    let interactive = std::io::stdin().is_terminal();
    let mut renderer = Renderer {
        color: std::io::stdout().is_terminal(),
        interactive,
        ..Renderer::default()
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = std::io::stdout();

    let mut connected = false; // History received
    let mut turn = TurnState::Idle;
    let mut stdin_open = true;

    loop {
        tokio::select! {
            frame = frames.next() => {
                let text = match frame {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | None => {
                        print(&mut out, &renderer.disconnected())?;
                        return Ok(());
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(error)) => return Err(error).context("reading from the runner"),
                };
                let msg: ServerMsg = serde_json::from_str(&text).context("bad message from runner")?;
                connected |= matches!(msg, ServerMsg::History { .. });
                turn = turn.after(&msg);
                print(&mut out, &renderer.render(&msg))?;
                if !stdin_open && !turn.is_busy() {
                    return Ok(());
                }
            }
            // Piped input is only read between turns, so lines queue up in the pipe.
            line = lines.next_line(), if connected && stdin_open && (interactive || !turn.is_busy()) => {
                match line.context("reading stdin")? {
                    None => {
                        stdin_open = false;
                        if !turn.is_busy() {
                            return Ok(());
                        }
                    }
                    Some(line) if line.trim().is_empty() => {}
                    Some(_) if turn.is_busy() => print(&mut out, &renderer.busy())?,
                    Some(text) => {
                        let msg = serde_json::to_string(&ClientMsg::UserMessage { text })?;
                        sink.send(Message::text(msg)).await.context("sending to the runner")?;
                        turn = TurnState::Requested;
                    }
                }
            }
        }
    }
}

fn print(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TurnState {
    Idle,
    Requested,
    Running,
}

impl TurnState {
    // An error mid-turn (say, a failed save) does not end the turn; only the reply to our own request does.
    fn after(self, msg: &ServerMsg) -> Self {
        match msg {
            ServerMsg::History { busy: true, .. } | ServerMsg::TurnStarted { .. } => {
                TurnState::Running
            }
            ServerMsg::History { busy: false, .. } | ServerMsg::TurnDone { .. } => TurnState::Idle,
            ServerMsg::Error { .. } if self == TurnState::Requested => TurnState::Idle,
            _ => self,
        }
    }

    fn is_busy(self) -> bool {
        self != TurnState::Idle
    }
}

const DIM_ITALIC: &str = "\x1b[2;3m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";
const PROMPT: &str = "> ";
const REPLACED: &str = "This session was opened in another window.";

/// Turns runner messages into terminal output.
#[derive(Default)]
struct Renderer {
    /// Use ANSI styles.
    color: bool,
    /// stdin is a terminal: show a prompt. Otherwise echo the user's message
    /// when its turn starts, since it was never shown while typing.
    interactive: bool,
    /// Blocks already started in the current assistant message.
    blocks_in_message: usize,
}

impl Renderer {
    fn style(&self, code: &'static str) -> &'static str {
        if self.color { code } else { "" }
    }

    fn render(&mut self, msg: &ServerMsg) -> String {
        match msg {
            ServerMsg::History { entries, busy } => self.history(entries, *busy),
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
            ServerMsg::TurnDone { .. } => {
                self.blocks_in_message = 0;
                format!("{}\n\n{}", self.style(RESET), self.prompt())
            }
            ServerMsg::Notice { text } => self.note(DIM, text),
            ServerMsg::Error { message } => self.note(RED, message),
            ServerMsg::Replaced => self.note(DIM, REPLACED),
        }
    }

    fn history(&mut self, entries: &[Entry], busy: bool) -> String {
        let streaming = if busy { streaming_entry(entries) } else { None };
        self.blocks_in_message = streaming.map_or(0, |entry| entry.blocks.len());
        let finished = &entries[..entries.len() - usize::from(streaming.is_some())];
        let mut out: String = finished.iter().map(|entry| self.entry(entry)).collect();
        match streaming {
            Some(entry) => out.push_str(&self.open_blocks(&entry.blocks)),
            None if !busy => out.push_str(self.prompt()),
            None => {}
        }
        out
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

    fn busy(&self) -> String {
        self.note(DIM, "The agent is still working; that line was not sent.")
    }

    fn disconnected(&self) -> String {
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

    fn render_all(renderer: &mut Renderer, msgs: &[ServerMsg]) -> String {
        msgs.iter().map(|m| renderer.render(m)).collect()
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
            ServerMsg::TurnDone {
                stop_reason: Some("end_turn".into()),
            },
        ]
    }

    fn error(message: &str) -> ServerMsg {
        ServerMsg::Error {
            message: message.into(),
        }
    }

    #[test]
    fn turn_runs_from_start_to_done() {
        let started = TurnState::Requested.after(&ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(started, TurnState::Running);
        assert_eq!(
            started.after(&ServerMsg::TurnDone { stop_reason: None }),
            TurnState::Idle
        );
    }

    #[test]
    fn error_answering_our_request_ends_the_wait() {
        assert_eq!(
            TurnState::Requested.after(&error("disk full")),
            TurnState::Idle
        );
    }

    #[test]
    fn error_mid_turn_keeps_the_turn_running() {
        assert_eq!(
            TurnState::Running.after(&error("saving session")),
            TurnState::Running
        );
    }

    #[test]
    fn history_sets_the_turn_from_the_runner() {
        let history = |busy| ServerMsg::History {
            entries: vec![],
            busy,
        };
        assert_eq!(TurnState::Idle.after(&history(true)), TurnState::Running);
        assert_eq!(TurnState::Running.after(&history(false)), TurnState::Idle);
    }

    #[test]
    fn stream_output_leaves_the_turn_alone() {
        let delta = ServerMsg::Delta { text: "x".into() };
        assert_eq!(TurnState::Running.after(&delta), TurnState::Running);
        assert_eq!(
            TurnState::Running.after(&ServerMsg::Notice { text: "n".into() }),
            TurnState::Running
        );
    }

    #[test]
    fn only_idle_is_not_busy() {
        assert!(!TurnState::Idle.is_busy());
        assert!(TurnState::Requested.is_busy());
        assert!(TurnState::Running.is_busy());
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
        let msg = ServerMsg::History {
            entries: vec![],
            busy: false,
        };
        assert_eq!(plain().render(&msg), "> ");
    }

    #[test]
    fn history_renders_entries() {
        let msg = ServerMsg::History {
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
        };
        assert_eq!(plain().render(&msg), "> hi\n\nhello\n\n> ");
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
        };
        assert_eq!(plain().render(&history), "> a\nb\n> ");
    }

    #[test]
    fn replaced_is_a_note() {
        assert_eq!(
            plain().render(&ServerMsg::Replaced),
            format!("\n[{REPLACED}]\n")
        );
    }

    #[test]
    fn replaced_leaves_the_turn_alone() {
        assert_eq!(
            TurnState::Running.after(&ServerMsg::Replaced),
            TurnState::Running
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
}
