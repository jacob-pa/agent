//! Terminal chat: talks to the runner directly (no web server needed).
//!
//! Type a line and press Enter to send it. While the agent is working, lines
//! are not sent. When stdin is piped, each line waits for the previous turn to
//! finish, and the client exits once stdin ends and the last turn is done.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use protocol::{BlockKind, ClientMsg, Entry, Role, ServerMsg};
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
    let mut busy = false; // a turn is running, or we sent a message the runner hasn't answered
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
                match &msg {
                    ServerMsg::History { busy: b, .. } => {
                        connected = true;
                        busy = *b;
                    }
                    ServerMsg::TurnStarted { .. } => busy = true,
                    ServerMsg::TurnDone { .. } | ServerMsg::Error { .. } => busy = false,
                    _ => {}
                }
                print(&mut out, &renderer.render(&msg))?;
                if !stdin_open && !busy {
                    return Ok(());
                }
            }
            // Piped input is only read between turns, so lines queue up in the pipe.
            line = lines.next_line(), if connected && stdin_open && (interactive || !busy) => {
                match line.context("reading stdin")? {
                    None => {
                        stdin_open = false;
                        if !busy {
                            return Ok(());
                        }
                    }
                    Some(line) if line.trim().is_empty() => {}
                    Some(_) if busy => print(&mut out, &renderer.busy())?,
                    Some(text) => {
                        let msg = serde_json::to_string(&ClientMsg::UserMessage { text })?;
                        sink.send(Message::text(msg)).await.context("sending to the runner")?;
                        busy = true;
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

const DIM_ITALIC: &str = "\x1b[2;3m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";
const PROMPT: &str = "> ";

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
        }
    }

    fn history(&mut self, entries: &[Entry], busy: bool) -> String {
        let mut out = String::new();
        for entry in entries {
            match entry.role {
                Role::User => {
                    let text: Vec<&str> = entry.blocks.iter().map(|b| b.text.as_str()).collect();
                    out.push_str(&self.user_line(&text.join("\n")));
                    out.push('\n');
                }
                Role::Assistant => {
                    for block in &entry.blocks {
                        out.push('\n');
                        out.push_str(self.block_style(block.kind));
                        out.push_str(&block.text);
                        out.push_str(self.style(RESET));
                        out.push('\n');
                    }
                    out.push('\n');
                }
            }
        }
        // Mid-turn: the next Delta continues the last block, so leave its style on.
        self.blocks_in_message = 0;
        if busy {
            if let Some(Entry {
                role: Role::Assistant,
                blocks,
            }) = entries.last()
            {
                self.blocks_in_message = blocks.len();
                let mut trimmed = out.trim_end_matches('\n').to_owned();
                trimmed.truncate(trimmed.len() - self.style(RESET).len());
                return trimmed;
            }
            return out;
        }
        out.push_str(self.prompt());
        out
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

#[cfg(test)]
mod tests {
    use protocol::Block;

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
