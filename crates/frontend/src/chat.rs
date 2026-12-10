//! Chat: talks to the runner directly (no web server needed).
//!
//! Type a line and press Enter to send it. While the agent is working, lines
//! are not sent. When stdin is piped, each line waits for the previous turn to
//! finish, and the client exits once stdin ends and the last turn is done.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use futures_util::{Sink, Stream, StreamExt};
use protocol::{Block, BlockKind, ClientMsg, Entry, Role, ServerMsg};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader, Lines};
use tokio_tungstenite::tungstenite::Message;

use crate::request::BoxedError;

pub async fn run(runner_url: &str) -> anyhow::Result<()> {
    let (mut sink, mut frames) = crate::request::connect(runner_url).await?.split();
    let renderer = Renderer {
        color: std::io::stdout().is_terminal(),
        interactive: std::io::stdin().is_terminal(),
        ..Renderer::default()
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = std::io::stdout();
    Chat::new(renderer)
        .run(&mut sink, &mut frames, &mut lines, &mut out)
        .await
}

#[derive(Debug, PartialEq)]
enum Flow {
    Continue,
    Stop,
}

struct Chat {
    renderer: Renderer,
    has_history: bool,
    turn: TurnState,
    stdin_open: bool,
}

impl Chat {
    fn new(renderer: Renderer) -> Self {
        Self {
            renderer,
            has_history: false,
            turn: TurnState::Idle,
            stdin_open: true,
        }
    }

    async fn run<S, F, E, R>(
        mut self,
        sink: &mut S,
        frames: &mut F,
        lines: &mut Lines<R>,
        out: &mut impl Write,
    ) -> anyhow::Result<()>
    where
        S: Sink<Message> + Unpin,
        S::Error: Into<BoxedError>,
        F: Stream<Item = Result<Message, E>> + Unpin,
        E: Into<BoxedError>,
        R: AsyncBufRead + Unpin,
    {
        loop {
            let flow = tokio::select! {
                biased;
                message = crate::request::next_message(frames) => self.on_message(message?, out)?,
                line = lines.next_line(), if self.reads_input() => {
                    self.on_line(line.context("reading stdin")?, sink, out).await?
                }
            };
            if flow == Flow::Stop {
                return Ok(());
            }
        }
    }

    // Piped input is only read between turns, so lines queue up in the pipe.
    fn reads_input(&self) -> bool {
        self.has_history && self.stdin_open && (self.renderer.interactive || !self.turn.is_busy())
    }

    fn on_message(
        &mut self,
        message: Option<ServerMsg>,
        out: &mut impl Write,
    ) -> anyhow::Result<Flow> {
        let Some(message) = message else {
            print(out, &self.renderer.disconnected())?;
            return Ok(Flow::Stop);
        };
        self.has_history |= matches!(message, ServerMsg::History { .. });
        self.turn = self.turn.after(&message);
        print(out, &self.renderer.render(&message))?;
        Ok(self.flow())
    }

    async fn on_line<S>(
        &mut self,
        line: Option<String>,
        sink: &mut S,
        out: &mut impl Write,
    ) -> anyhow::Result<Flow>
    where
        S: Sink<Message> + Unpin,
        S::Error: Into<BoxedError>,
    {
        match line {
            None => self.stdin_open = false,
            Some(line) if line.trim().is_empty() => {}
            Some(_) if self.turn.is_busy() => print(out, &self.renderer.busy())?,
            Some(text) => {
                crate::request::send(sink, &ClientMsg::UserMessage { text }).await?;
                self.turn = TurnState::Requested;
            }
        }
        Ok(self.flow())
    }

    fn flow(&self) -> Flow {
        if self.stdin_open || self.turn.is_busy() {
            Flow::Continue
        } else {
            Flow::Stop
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

    use crate::fake_runner::{FakeRunner, Script, echo, idle_history};
    use crate::request::fixtures::{frames, history};

    async fn chat_through(runner: &FakeRunner, renderer: Renderer, input: &'static [u8]) -> String {
        let (mut sink, mut runner_frames) =
            crate::request::connect(&runner.url).await.unwrap().split();
        let mut out = Vec::new();
        Chat::new(renderer)
            .run(
                &mut sink,
                &mut runner_frames,
                &mut BufReader::new(input).lines(),
                &mut out,
            )
            .await
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    fn user_message(text: &str) -> ClientMsg {
        ClientMsg::UserMessage { text: text.into() }
    }

    fn connected_chat(renderer: Renderer) -> Chat {
        let mut chat = Chat::new(renderer);
        chat.on_message(Some(idle_message()), &mut Vec::new())
            .unwrap();
        chat
    }

    fn idle_message() -> ServerMsg {
        ServerMsg::History {
            entries: Vec::new(),
            busy: false,
        }
    }

    fn piped() -> Renderer {
        Renderer::default()
    }

    async fn line_into(chat: &mut Chat, line: Option<&str>) -> (Flow, Vec<Message>, String) {
        let mut sent = Vec::new();
        let mut out = Vec::new();
        let flow = chat
            .on_line(line.map(str::to_owned), &mut sent, &mut out)
            .await
            .unwrap();
        (flow, sent, String::from_utf8(out).unwrap())
    }

    #[tokio::test]
    async fn piped_lines_are_sent_one_turn_at_a_time_until_input_ends() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let output = chat_through(&runner, piped(), b"hello\n\nagain\n").await;
        assert_eq!(
            runner.received().await,
            [user_message("hello"), user_message("again")]
        );
        assert_eq!(
            output,
            "> hello\n\necho: hello\n\n> again\n\necho: again\n\n"
        );
    }

    #[tokio::test]
    async fn runner_hanging_up_ends_the_chat_with_a_note() {
        let runner = FakeRunner::start(vec![idle_history()], Script::HangUp).await;
        let (_typing, never_ending_input) = tokio::io::duplex(1);
        let (mut sink, mut runner_frames) =
            crate::request::connect(&runner.url).await.unwrap().split();
        let mut out = Vec::new();
        Chat::new(piped())
            .run(
                &mut sink,
                &mut runner_frames,
                &mut BufReader::new(never_ending_input).lines(),
                &mut out,
            )
            .await
            .unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .ends_with("[Disconnected from the runner.]\n")
        );
    }

    #[tokio::test]
    async fn run_connects_to_the_runner_and_stops_when_it_hangs_up() {
        let runner = FakeRunner::start(Vec::new(), Script::HangUp).await;
        run(&runner.url).await.unwrap();
    }

    #[tokio::test]
    async fn unreachable_runner_is_an_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        drop(listener);
        let error = run(&url).await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("connecting to the runner at ws://127.0.0.1:")
        );
    }

    #[tokio::test]
    async fn malformed_message_from_the_runner_is_an_error() {
        let (_typing, input) = tokio::io::duplex(1);
        let result = Chat::new(piped())
            .run(
                &mut Vec::new(),
                &mut frames(vec![history(), Message::text("nope")]),
                &mut BufReader::new(input).lines(),
                &mut Vec::new(),
            )
            .await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "bad message from the runner"
        );
    }

    #[test]
    fn input_waits_for_the_history() {
        assert!(!Chat::new(piped()).reads_input());
        assert!(connected_chat(piped()).reads_input());
    }

    #[test]
    fn piped_input_waits_for_the_turn_but_typed_input_does_not() {
        let mut piped_chat = connected_chat(piped());
        let mut typed_chat = connected_chat(plain());
        piped_chat.turn = TurnState::Running;
        typed_chat.turn = TurnState::Running;
        assert!(!piped_chat.reads_input());
        assert!(typed_chat.reads_input());
    }

    #[tokio::test]
    async fn ended_input_is_not_read_again() {
        let mut chat = connected_chat(plain());
        line_into(&mut chat, None).await;
        assert!(!chat.reads_input());
    }

    #[tokio::test]
    async fn ended_input_stops_an_idle_chat() {
        let (flow, sent, _) = line_into(&mut connected_chat(piped()), None).await;
        assert_eq!(flow, Flow::Stop);
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn ended_input_waits_for_the_running_turn_to_finish() {
        let mut chat = connected_chat(piped());
        chat.turn = TurnState::Running;
        let (flow, _, _) = line_into(&mut chat, None).await;
        assert_eq!(flow, Flow::Continue);
        let done = ServerMsg::TurnDone { stop_reason: None };
        assert_eq!(
            chat.on_message(Some(done), &mut Vec::new()).unwrap(),
            Flow::Stop
        );
    }

    #[tokio::test]
    async fn blank_line_is_not_sent() {
        let (flow, sent, out) = line_into(&mut connected_chat(plain()), Some("  ")).await;
        assert_eq!(flow, Flow::Continue);
        assert!(sent.is_empty());
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn line_typed_while_busy_is_refused_with_a_note() {
        let mut chat = connected_chat(plain());
        chat.turn = TurnState::Running;
        let (_, sent, out) = line_into(&mut chat, Some("more")).await;
        assert!(sent.is_empty());
        assert_eq!(
            out,
            "\n[The agent is still working; that line was not sent.]\n"
        );
    }

    #[tokio::test]
    async fn line_is_sent_and_awaits_the_reply() {
        let mut chat = connected_chat(plain());
        let (flow, sent, _) = line_into(&mut chat, Some("hi")).await;
        assert_eq!(flow, Flow::Continue);
        assert_eq!(
            sent,
            [crate::request::fixtures::client(&user_message("hi"))]
        );
        assert_eq!(chat.turn, TurnState::Requested);
    }

    #[test]
    fn unwritable_output_at_disconnect_is_an_error() {
        let mut out = crate::request::fixtures::BrokenOutput;
        assert!(Chat::new(plain()).on_message(None, &mut out).is_err());
    }

    #[test]
    fn unwritable_output_is_an_error() {
        let mut out = crate::request::fixtures::BrokenOutput;
        assert!(
            Chat::new(plain())
                .on_message(Some(idle_message()), &mut out)
                .is_err()
        );
    }

    #[tokio::test]
    async fn closed_runner_connection_is_a_send_error() {
        let mut chat = connected_chat(plain());
        let mut sink = crate::request::fixtures::closed_sink();
        let sent = chat
            .on_line(Some("hi".into()), &mut sink, &mut Vec::new())
            .await;
        assert!(sent.is_err());
        assert_eq!(chat.turn, TurnState::Idle);
    }

    #[test]
    fn busy_history_ending_with_an_empty_reply_opens_no_block() {
        let entries = vec![
            Entry {
                role: Role::User,
                blocks: vec![Block::text("hi")],
            },
            Entry {
                role: Role::Assistant,
                blocks: Vec::new(),
            },
        ];
        let output = plain().render(&ServerMsg::History {
            entries,
            busy: true,
        });
        assert_eq!(output, "> hi\n");
    }

    #[test]
    fn end_of_the_runner_stream_stops_with_a_note() {
        let mut out = Vec::new();
        let flow = Chat::new(plain()).on_message(None, &mut out).unwrap();
        assert_eq!(flow, Flow::Stop);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\n[Disconnected from the runner.]\n"
        );
    }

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
