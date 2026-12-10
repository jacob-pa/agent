//! Type a line and press Enter to send it. While the agent is working, lines
//! are not sent. When stdin is piped, each line waits for the previous turn to
//! finish, and the client exits once stdin ends and the last turn is done.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use frontend::terminal::Renderer;
use frontend::turn::TurnState;
use futures_util::{Sink, Stream, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader, Lines};

pub async fn run(runner_url: &str) -> anyhow::Result<()> {
    let (mut outbox, mut inbox) = crate::websocket::connect(runner_url).await?;
    let interactive = std::io::stdin().is_terminal();
    let mut chat = Chat {
        renderer: Renderer::new(std::io::stdout().is_terminal(), interactive),
        interactive,
        out: std::io::stdout(),
        connected: false,
        turn: TurnState::Idle,
        stdin_open: true,
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    talk(&mut chat, &mut outbox, &mut inbox, &mut lines).await
}

async fn talk<O, I, R, W>(
    chat: &mut Chat<W>,
    outbox: &mut O,
    inbox: &mut I,
    lines: &mut Lines<R>,
) -> anyhow::Result<()>
where
    O: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    R: AsyncBufRead + Unpin,
    W: Write,
{
    loop {
        tokio::select! {
            message = inbox.next() => match message.transpose()? {
                Some(message) => chat.receive(&message)?,
                None => return chat.disconnected(),
            },
            // Piped input is only read between turns, so lines queue up in the pipe.
            line = lines.next_line(), if chat.wants_input() => {
                if let Some(text) = chat.typed(line.context("reading stdin")?)? {
                    frontend::request::send(outbox, ClientMsg::UserMessage { text }).await?;
                }
            }
        }
        if chat.is_finished() {
            return Ok(());
        }
    }
}

struct Chat<W> {
    renderer: Renderer,
    interactive: bool,
    out: W,
    connected: bool,
    turn: TurnState,
    stdin_open: bool,
}

impl<W: Write> Chat<W> {
    fn receive(&mut self, message: &ServerMsg) -> anyhow::Result<()> {
        self.connected |= matches!(message, ServerMsg::History { .. });
        self.turn = self.turn.after(message);
        let text = self.renderer.render(message);
        self.print(&text)
    }

    fn wants_input(&self) -> bool {
        self.connected && self.stdin_open && (self.interactive || !self.turn.is_busy())
    }

    fn typed(&mut self, line: Option<String>) -> anyhow::Result<Option<String>> {
        match line {
            None => self.stdin_open = false,
            Some(line) if line.trim().is_empty() => {}
            Some(_) if self.turn.is_busy() => self.print(&self.renderer.busy())?,
            Some(text) => {
                self.turn = TurnState::Requested;
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    fn is_finished(&self) -> bool {
        !self.stdin_open && !self.turn.is_busy()
    }

    fn disconnected(&mut self) -> anyhow::Result<()> {
        self.print(&self.renderer.disconnected())
    }

    fn print(&mut self, text: &str) -> anyhow::Result<()> {
        self.out.write_all(text.as_bytes())?;
        self.out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(interactive: bool) -> Chat<Vec<u8>> {
        Chat {
            renderer: Renderer::new(false, interactive),
            interactive,
            out: Vec::new(),
            connected: false,
            turn: TurnState::Idle,
            stdin_open: true,
        }
    }

    fn history() -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy: false,
        }
    }

    fn printed(chat: &Chat<Vec<u8>>) -> &str {
        std::str::from_utf8(&chat.out).unwrap()
    }

    use crate::fake_runner::{FakeRunner, Script, echo, idle_history};

    async fn talk_through(runner: &FakeRunner, input: impl AsyncBufRead + Unpin) -> String {
        let (mut outbox, mut inbox) = crate::websocket::connect(&runner.url).await.unwrap();
        let mut piped = chat(false);
        talk(&mut piped, &mut outbox, &mut inbox, &mut input.lines())
            .await
            .unwrap();
        printed(&piped).to_owned()
    }

    fn user_message(text: &str) -> ClientMsg {
        ClientMsg::UserMessage { text: text.into() }
    }

    #[tokio::test]
    async fn piped_lines_are_sent_one_turn_at_a_time_until_input_ends() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let output = talk_through(&runner, &b"hello\n\nagain\n"[..]).await;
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
        let output = talk_through(&runner, BufReader::new(never_ending_input)).await;
        assert!(output.ends_with("[Disconnected from the runner.]\n"));
    }

    #[tokio::test]
    async fn malformed_message_from_the_runner_is_an_error() {
        let (_typing, input) = tokio::io::duplex(1);
        let mut inbox = futures_util::stream::iter([Err(anyhow::anyhow!("bad message"))]);
        let mut outbox =
            futures_util::SinkExt::sink_map_err(futures_util::sink::drain(), anyhow::Error::from);
        let result = talk(
            &mut chat(false),
            &mut outbox,
            &mut inbox,
            &mut BufReader::new(input).lines(),
        )
        .await;
        assert_eq!(result.unwrap_err().to_string(), "bad message");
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

    #[test]
    fn waits_for_history_before_reading_input() {
        let mut chat = chat(true);
        assert!(!chat.wants_input());
        chat.receive(&history()).unwrap();
        assert!(chat.wants_input());
    }

    #[test]
    fn received_messages_are_rendered() {
        let mut chat = chat(true);
        chat.receive(&history()).unwrap();
        assert_eq!(printed(&chat), "> ");
    }

    #[test]
    fn typed_line_is_sent_and_awaits_the_turn() {
        let mut chat = chat(true);
        assert_eq!(chat.typed(Some("hi".into())).unwrap(), Some("hi".into()));
        assert_eq!(chat.turn, TurnState::Requested);
    }

    #[test]
    fn blank_line_is_not_sent() {
        assert_eq!(chat(true).typed(Some("  ".into())).unwrap(), None);
    }

    #[test]
    fn line_typed_while_busy_is_refused() {
        let mut chat = chat(true);
        chat.turn = TurnState::Running;
        assert_eq!(chat.typed(Some("hi".into())).unwrap(), None);
        assert!(printed(&chat).contains("still working"));
    }

    #[test]
    fn piped_input_waits_for_the_turn() {
        let mut chat = chat(false);
        chat.receive(&history()).unwrap();
        chat.turn = TurnState::Running;
        assert!(!chat.wants_input());
    }

    #[test]
    fn interactive_input_is_read_while_busy() {
        let mut chat = chat(true);
        chat.receive(&history()).unwrap();
        chat.turn = TurnState::Running;
        assert!(chat.wants_input());
    }

    #[test]
    fn finishes_once_input_ends_and_the_turn_is_done() {
        let mut chat = chat(false);
        chat.turn = TurnState::Running;
        chat.typed(None).unwrap();
        assert!(!chat.is_finished());
        chat.turn = TurnState::Idle;
        assert!(chat.is_finished());
    }

    #[test]
    fn disconnection_is_reported() {
        let mut chat = chat(true);
        chat.disconnected().unwrap();
        assert!(printed(&chat).contains("Disconnected"));
    }
}
