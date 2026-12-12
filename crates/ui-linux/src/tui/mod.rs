//! The full-screen chat for an interactive terminal. Enter sends the message, Shift+Enter (or
//! Alt+Enter) starts a new line, Ctrl+R starts a new session, Ctrl+D ends the session (the runner finishes and stops) and Ctrl+C only disconnects.
//!
//! [`app::App`] holds what is shown and turns keys into commands, and [`transcript`] draws the
//! shared `ui_lib::chat::transcript`. This module joins them to the terminal and the connection.

mod app;
mod transcript;

use app::{App, Command, ENDED, QUIT};
use crossterm::event::{
    Event, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use futures_util::{Sink, Stream, StreamExt};
use ratatui::Terminal;
use ratatui::backend::Backend;
use ui_lib::async_client::AsyncClient;
use ui_protocol::{ClientMsg, ServerMsg};

pub async fn run(runner_url: &str) -> anyhow::Result<()> {
    let mut client = crate::websocket::connect(runner_url).await?;
    let mut terminal = ratatui::init();
    let enhanced = enhance_keyboard();
    let ended = drive(&mut terminal, &mut client, EventStream::new()).await;
    if enhanced {
        let _ = crossterm::execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();
    println!("{}", ended?);
    Ok(())
}

// Without the kitty keyboard protocol a terminal sends Shift+Enter as a plain Enter.
fn enhance_keyboard() -> bool {
    let supported = crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);
    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    supported && crossterm::execute!(std::io::stdout(), PushKeyboardEnhancementFlags(flags)).is_ok()
}

// The runner's messages go first, so a key is read against what is already on screen.
async fn drive<B, O, I, K>(
    terminal: &mut Terminal<B>,
    client: &mut AsyncClient<O, I>,
    mut keys: K,
) -> anyhow::Result<&'static str>
where
    B: Backend<Error: std::error::Error + Send + Sync + 'static>,
    O: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    K: Stream<Item = std::io::Result<Event>> + Unpin,
{
    let mut app = App::default();
    loop {
        terminal.draw(|frame| app.render(frame, client.state()))?;
        tokio::select! {
            biased;
            message = client.next_message() => match message? {
                Some(message) => app.receive(&message),
                None => return Ok(app::farewell(client.state())),
            },
            event = keys.next() => match event.transpose()? {
                Some(Event::Key(key)) => {
                    let command = app.key(key);
                    if let Some(farewell) = act(&mut app, client, command).await? {
                        return Ok(farewell);
                    }
                }
                Some(_) => {}
                None => return Ok(QUIT),
            },
        }
    }
}

async fn act<O, I>(
    app: &mut App,
    client: &mut AsyncClient<O, I>,
    command: Command,
) -> anyhow::Result<Option<&'static str>>
where
    O: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
{
    match command {
        Command::Nothing => {}
        Command::Submit(text) => app.sent(client.submit(&text).await?),
        Command::Reset => app.reset_sent(client.reset().await?),
        Command::End => {
            client.detach().await?;
            return Ok(Some(ENDED));
        }
        Command::Quit => return Ok(Some(QUIT)),
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use app::HUNG_UP;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use futures_util::stream;
    use ratatui::backend::TestBackend;
    use ui_protocol::{BlockKind, Pending};

    use super::*;
    use crate::fake_runner::idle_history;

    type Sent = std::sync::Arc<std::sync::Mutex<Vec<ClientMsg>>>;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> std::io::Result<Event> {
        Ok(Event::Key(KeyEvent::new(code, modifiers)))
    }

    fn typed(text: &str) -> Vec<std::io::Result<Event>> {
        let keys = text
            .chars()
            .map(|c| key(KeyCode::Char(c), KeyModifiers::NONE));
        keys.chain([key(KeyCode::Enter, KeyModifiers::NONE)])
            .collect()
    }

    fn ctrl(character: char) -> std::io::Result<Event> {
        key(KeyCode::Char(character), KeyModifiers::CONTROL)
    }

    fn terminal() -> Terminal<TestBackend> {
        Terminal::new(TestBackend::new(60, 8)).unwrap()
    }

    fn outbox(sent: &Sent) -> std::pin::Pin<Box<dyn Sink<ClientMsg, Error = anyhow::Error>>> {
        let sent = sent.clone();
        Box::pin(futures_util::sink::unfold((), move |(), message| {
            sent.lock().unwrap().push(message);
            async { Ok(()) }
        }))
    }

    // The runner's messages arrive first and then it stays quiet, so the keys decide how the chat ends.
    async fn chat(
        messages: Vec<ServerMsg>,
        keys: Vec<std::io::Result<Event>>,
    ) -> (
        anyhow::Result<&'static str>,
        Vec<ClientMsg>,
        Terminal<TestBackend>,
    ) {
        let sent = Sent::default();
        let inbox = stream::iter(messages.into_iter().map(Ok)).chain(stream::pending());
        let mut client = AsyncClient::new(outbox(&sent), inbox);
        let mut terminal = terminal();
        let ended = drive(&mut terminal, &mut client, stream::iter(keys)).await;
        drop(client);
        let sent = sent.lock().unwrap().clone();
        (ended, sent, terminal)
    }

    fn user_message(text: &str) -> ClientMsg {
        ClientMsg::UserMessage { text: text.into() }
    }

    fn screen(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    #[tokio::test]
    async fn a_typed_line_is_sent_and_ctrl_c_only_disconnects() {
        let mut keys = typed("hi");
        keys.push(ctrl('c'));
        let (ended, sent, _) = chat(vec![idle_history()], keys).await;
        assert_eq!(ended.unwrap(), QUIT);
        assert_eq!(sent, [user_message("hi")]);
    }

    #[tokio::test]
    async fn ctrl_d_tells_the_runner_the_session_is_over() {
        let (ended, sent, _) = chat(vec![idle_history()], vec![ctrl('d')]).await;
        assert_eq!(ended.unwrap(), ENDED);
        assert_eq!(sent, [ClientMsg::Detach]);
    }

    #[tokio::test]
    async fn ctrl_r_asks_the_runner_for_a_new_session() {
        let keys = vec![ctrl('r'), ctrl('c')];
        let (_, sent, _) = chat(vec![idle_history()], keys).await;
        assert_eq!(sent, [ClientMsg::Reset]);
    }

    #[tokio::test]
    async fn a_reset_before_the_history_arrives_is_refused_on_screen() {
        let (_, sent, terminal) = chat(vec![], vec![ctrl('r'), ctrl('c')]).await;
        assert!(sent.is_empty());
        assert!(screen(&terminal).contains("Cannot start a new session"));
    }

    #[tokio::test]
    async fn the_runners_messages_are_drawn() {
        let messages = vec![
            idle_history(),
            ServerMsg::TurnStarted { text: "hi".into() },
            ServerMsg::BlockStart {
                kind: BlockKind::Text,
            },
            ServerMsg::Delta {
                text: "hello there".into(),
            },
            ServerMsg::Queued(Pending::Reset),
        ];
        let (_, _, terminal) = chat(messages, vec![ctrl('c')]).await;
        let shown = screen(&terminal);
        assert!(shown.contains("> hi"));
        assert!(shown.contains("hello there"));
        assert!(shown.contains("A reset is queued"));
    }

    #[tokio::test]
    async fn other_events_and_keys_change_nothing() {
        let keys = vec![
            Ok(Event::FocusGained),
            key(KeyCode::F(2), KeyModifiers::NONE),
        ];
        let (ended, sent, _) = chat(vec![idle_history()], keys).await;
        assert_eq!(ended.unwrap(), QUIT);
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn the_runner_hanging_up_ends_the_chat() {
        let sent = Sent::default();
        let mut client = AsyncClient::new(outbox(&sent), stream::iter([Ok(idle_history())]));
        let ended = drive(&mut terminal(), &mut client, stream::pending()).await;
        assert_eq!(ended.unwrap(), HUNG_UP);
    }

    #[tokio::test]
    async fn a_broken_connection_is_an_error() {
        let sent = Sent::default();
        let inbox = stream::iter([Err(anyhow::anyhow!("bad message"))]);
        let mut client = AsyncClient::new(outbox(&sent), inbox);
        let ended = drive(&mut terminal(), &mut client, stream::pending()).await;
        assert_eq!(ended.unwrap_err().to_string(), "bad message");
    }

    #[tokio::test]
    async fn a_broken_keyboard_is_an_error() {
        let keys = vec![Err(std::io::Error::other("no tty"))];
        let (ended, _, _) = chat(vec![], keys).await;
        assert_eq!(ended.unwrap_err().to_string(), "no tty");
    }
}
