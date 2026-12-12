//! In a terminal, the chat is the full-screen [`crate::tui`]. Otherwise lines are read from stdin:
//! type a line and press Enter to send it, and while the agent is working, lines are queued and
//! read when it is ready. When stdin is piped, each line waits for the previous turn to finish,
//! and the client exits once stdin ends and the last turn is done.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use futures_util::{Sink, Stream};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader, Lines};
use ui_lib::async_client::AsyncClient;
use ui_lib::terminal::Renderer;
use ui_protocol::client::{Client, Phase, Refusal};
use ui_protocol::{ClientMsg, ServerMsg};

pub async fn run(runner_url: &str) -> anyhow::Result<()> {
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        return crate::tui::run(runner_url).await;
    }
    let mut client = crate::websocket::connect(runner_url).await?;
    let interactive = std::io::stdin().is_terminal();
    let mut chat = Chat {
        renderer: Renderer::new(std::io::stdout().is_terminal(), interactive),
        interactive,
        out: std::io::stdout(),
        stdin_open: true,
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    talk(&mut chat, &mut client, &mut lines).await
}

async fn talk<O, I, R, W>(
    chat: &mut Chat<W>,
    client: &mut AsyncClient<O, I>,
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
            message = client.next_message() => match message? {
                Some(message) => chat.show(&message)?,
                None => return chat.disconnected(),
            },
            // Piped input is only read between turns, so lines queue up in the pipe.
            line = lines.next_line(), if chat.wants_input(client.state()) => {
                typed(chat, client, line.context("reading stdin")?).await?;
            }
        }
        if chat.is_finished(client.state()) {
            return Ok(());
        }
    }
}

async fn typed<O, I, W>(
    chat: &mut Chat<W>,
    client: &mut AsyncClient<O, I>,
    line: Option<String>,
) -> anyhow::Result<()>
where
    O: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    W: Write,
{
    let Some(text) = line else {
        chat.stdin_open = false;
        return Ok(());
    };
    match client.submit(&text).await? {
        Ok(()) => Ok(()),
        Err(refusal) => chat.refused(refusal),
    }
}

struct Chat<W> {
    renderer: Renderer,
    interactive: bool,
    out: W,
    stdin_open: bool,
}

impl<W: Write> Chat<W> {
    fn show(&mut self, message: &ServerMsg) -> anyhow::Result<()> {
        let text = self.renderer.render(message);
        self.print(&text)
    }

    fn wants_input(&self, client: &Client) -> bool {
        let connected = client.phase() != Phase::Connecting;
        connected && self.stdin_open && (self.interactive || !client.is_busy())
    }

    fn refused(&mut self, refusal: Refusal) -> anyhow::Result<()> {
        if refusal != Refusal::Waiting {
            return Ok(());
        }
        self.print(&self.renderer.waiting())
    }

    fn is_finished(&self, client: &Client) -> bool {
        !self.stdin_open && !client.is_busy()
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
            stdin_open: true,
        }
    }

    fn history() -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        }
    }

    fn printed(chat: &Chat<Vec<u8>>) -> &str {
        std::str::from_utf8(&chat.out).unwrap()
    }

    use crate::fake_runner::{FakeRunner, Script, echo, idle_history};

    async fn talk_through(runner: &FakeRunner, input: impl AsyncBufRead + Unpin) -> String {
        let mut client = crate::websocket::connect(&runner.url).await.unwrap();
        let mut piped = chat(false);
        talk(&mut piped, &mut client, &mut input.lines())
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
        let inbox = futures_util::stream::iter([Err(anyhow::anyhow!("bad message"))]);
        let outbox =
            futures_util::SinkExt::sink_map_err(futures_util::sink::drain(), anyhow::Error::from);
        let result = talk(
            &mut chat(false),
            &mut AsyncClient::new(outbox, inbox),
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

    fn synced() -> Client {
        let mut client = Client::default();
        client.receive(&history());
        client
    }

    fn running() -> Client {
        let mut client = synced();
        client.submit("hi").unwrap();
        client.receive(&ServerMsg::TurnStarted { text: "hi".into() });
        client
    }

    #[test]
    fn waits_for_history_before_reading_input() {
        let chat = chat(true);
        assert!(!chat.wants_input(&Client::default()));
        assert!(chat.wants_input(&synced()));
    }

    #[test]
    fn messages_are_rendered() {
        let mut chat = chat(true);
        chat.show(&history()).unwrap();
        assert_eq!(printed(&chat), "> ");
    }

    #[test]
    fn a_line_refused_while_the_previous_one_is_unanswered_says_so() {
        let mut chat = chat(true);
        chat.refused(Refusal::Waiting).unwrap();
        assert!(printed(&chat).contains("not sent"));
    }

    #[test]
    fn other_refusals_print_nothing() {
        let mut chat = chat(true);
        chat.refused(Refusal::Blank).unwrap();
        chat.refused(Refusal::Replaced).unwrap();
        assert_eq!(printed(&chat), "");
    }

    #[test]
    fn piped_input_waits_for_the_turn() {
        assert!(!chat(false).wants_input(&running()));
    }

    #[test]
    fn interactive_input_is_read_while_busy() {
        assert!(chat(true).wants_input(&running()));
    }

    #[test]
    fn no_input_is_read_once_stdin_ends() {
        let mut chat = chat(true);
        chat.stdin_open = false;
        assert!(!chat.wants_input(&synced()));
    }

    #[test]
    fn finishes_once_input_ends_and_the_turn_is_done() {
        let mut chat = chat(false);
        chat.stdin_open = false;
        assert!(!chat.is_finished(&running()));
        assert!(chat.is_finished(&synced()));
    }

    #[tokio::test]
    async fn a_line_typed_while_busy_is_sent_to_be_queued() {
        let mut sent = Vec::new();
        let mut client = AsyncClient::new(
            futures_util::SinkExt::sink_map_err(&mut sent, anyhow::Error::from),
            futures_util::stream::iter([
                Ok(history()),
                Ok(ServerMsg::TurnStarted { text: "a".into() }),
            ]),
        );
        client.next_message().await.unwrap();
        client.next_message().await.unwrap();
        let mut chat = chat(true);
        typed(&mut chat, &mut client, Some("b".into()))
            .await
            .unwrap();
        assert_eq!(printed(&chat), "");
        drop(client);
        assert_eq!(sent, [user_message("b")]);
    }

    #[tokio::test]
    async fn a_line_typed_before_the_previous_one_is_answered_is_not_sent() {
        let mut sent = Vec::new();
        let mut client = AsyncClient::new(
            futures_util::SinkExt::sink_map_err(&mut sent, anyhow::Error::from),
            futures_util::stream::iter([Ok(history())]),
        );
        client.next_message().await.unwrap();
        let mut chat = chat(true);
        typed(&mut chat, &mut client, Some("a".into()))
            .await
            .unwrap();
        typed(&mut chat, &mut client, Some("b".into()))
            .await
            .unwrap();
        assert!(printed(&chat).contains("not sent"));
        drop(client);
        assert_eq!(sent, [user_message("a")]);
    }

    #[tokio::test]
    async fn input_ending_closes_stdin() {
        let mut client = AsyncClient::new(
            futures_util::SinkExt::sink_map_err(futures_util::sink::drain(), anyhow::Error::from),
            futures_util::stream::empty(),
        );
        let mut chat = chat(false);
        typed(&mut chat, &mut client, None).await.unwrap();
        assert!(!chat.stdin_open);
    }

    #[test]
    fn disconnection_is_reported() {
        let mut chat = chat(true);
        chat.disconnected().unwrap();
        assert!(printed(&chat).contains("Disconnected"));
    }
}
