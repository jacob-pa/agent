use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph, Wrap};
use ui_protocol::ServerMsg;
use ui_protocol::client::{Client, Phase, Refusal};

use crate::tui::line_editor::LineEditor;
use crate::tui::transcript::{REPLACED, Transcript};

pub const HINTS: &str = " Enter send · Ctrl+R new session · Ctrl+D end session · Ctrl+C quit ";
pub const CONNECTING: &str = "Connecting…";
pub const WORKING: &str = "Working…";
pub const WORKING_WITH_QUEUE: &str =
    "Working… Queued messages will be read when the agent is ready.";
pub const ENDED: &str = "Session ended. The runner stops once it has finished.";
pub const QUIT: &str = "Disconnected. The runner keeps the session.";
pub const HUNG_UP: &str = "Disconnected from the runner.";
const MAX_QUEUED_SHOWN: usize = 5;
const PAGE: usize = 10;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Nothing,
    Submit(String),
    Reset,
    End,
    Quit,
}

#[derive(Debug, Default)]
pub struct App {
    transcript: Transcript,
    editor: LineEditor,
    scroll_back: usize,
}

impl App {
    pub fn key(&mut self, key: KeyEvent) -> Command {
        if key.kind != KeyEventKind::Press {
            return Command::Nothing;
        }
        if is_control(key.modifiers) {
            return control(key.code);
        }
        match key.code {
            KeyCode::Enter => self.submit(),
            KeyCode::Char(character) => self.edit(|editor| editor.insert(character)),
            KeyCode::Backspace => self.edit(LineEditor::backspace),
            KeyCode::Delete => self.edit(LineEditor::delete),
            KeyCode::Left => self.edit(LineEditor::left),
            KeyCode::Right => self.edit(LineEditor::right),
            KeyCode::Home => self.edit(LineEditor::home),
            KeyCode::End => self.edit(LineEditor::end),
            KeyCode::PageUp => self.scroll_up(PAGE),
            KeyCode::PageDown => self.scroll_down(PAGE),
            KeyCode::Up => self.scroll_up(1),
            KeyCode::Down => self.scroll_down(1),
            _ => Command::Nothing,
        }
    }

    pub fn receive(&mut self, message: &ServerMsg) {
        self.transcript.receive(message);
    }

    // The line stays in the box until the runner has it, so a refused line can be sent again.
    pub fn sent(&mut self, result: Result<(), Refusal>) {
        match result {
            Ok(()) => {
                self.editor.clear();
                self.scroll_back = 0;
            }
            Err(refusal) => self.transcript.note(true, &format!("Not sent: {refusal}.")),
        }
    }

    pub fn reset_sent(&mut self, result: Result<(), Refusal>) {
        if let Err(refusal) = result {
            let note = format!("Cannot start a new session: {refusal}.");
            self.transcript.note(true, &note);
        }
    }

    pub fn render(&mut self, frame: &mut Frame, client: &Client) {
        let queued = queued_lines(client);
        let [log, queue, status, input] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(queued.len() as u16),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas(frame.area());
        self.render_log(frame, log);
        frame.render_widget(Paragraph::new(queued), queue);
        frame.render_widget(
            Line::styled(status_text(client), Style::new().dim()),
            status,
        );
        self.render_input(frame, input);
    }

    fn submit(&mut self) -> Command {
        let text = self.editor.text();
        match text.trim() {
            "" => Command::Nothing,
            line => Command::Submit(line.into()),
        }
    }

    fn edit(&mut self, change: impl FnOnce(&mut LineEditor)) -> Command {
        change(&mut self.editor);
        Command::Nothing
    }

    fn scroll_up(&mut self, lines: usize) -> Command {
        self.scroll_back += lines;
        Command::Nothing
    }

    fn scroll_down(&mut self, lines: usize) -> Command {
        self.scroll_back = self.scroll_back.saturating_sub(lines);
        Command::Nothing
    }

    // Scrolled back to the top, further presses do nothing, so the way back down is never longer than the log.
    fn render_log(&mut self, frame: &mut Frame, area: Rect) {
        let log = Paragraph::new(self.transcript.lines()).wrap(Wrap { trim: false });
        let hidden = log
            .line_count(area.width)
            .saturating_sub(area.height.into());
        self.scroll_back = self.scroll_back.min(hidden);
        let top = (hidden - self.scroll_back) as u16;
        frame.render_widget(log.scroll((top, 0)), area);
    }

    fn render_input(&self, frame: &mut Frame, area: Rect) {
        let block = Block::bordered().title(HINTS).dim();
        let inner = block.inner(area);
        let (shown, cursor) = self.editor.visible(inner.width.into());
        frame.render_widget(Paragraph::new(shown).block(block), area);
        frame.set_cursor_position(Position::new(inner.x + cursor as u16, inner.y));
    }
}

pub fn farewell(client: &Client) -> &'static str {
    match client.phase() {
        Phase::Replaced => REPLACED,
        _ => HUNG_UP,
    }
}

// AltGr arrives as Control with Alt on some keyboards, and types characters rather than commands.
fn is_control(modifiers: KeyModifiers) -> bool {
    modifiers.contains(KeyModifiers::CONTROL) && !modifiers.contains(KeyModifiers::ALT)
}

fn control(code: KeyCode) -> Command {
    match code {
        KeyCode::Char('c') => Command::Quit,
        KeyCode::Char('d') => Command::End,
        KeyCode::Char('r') => Command::Reset,
        _ => Command::Nothing,
    }
}

fn queued_lines(client: &Client) -> Vec<Line<'static>> {
    let notes = client.queued().iter().map(crate::terminal::queued_note);
    let lines = notes.map(|note| Line::styled(format!("[{note}]"), Style::new().dim()));
    lines.take(MAX_QUEUED_SHOWN).collect()
}

fn status_text(client: &Client) -> &'static str {
    match (client.phase(), client.queued().is_empty()) {
        (Phase::Connecting, _) => CONNECTING,
        (Phase::Replaced, _) => REPLACED,
        (Phase::Running, true) => WORKING,
        (Phase::Running, false) => WORKING_WITH_QUEUE,
        (Phase::Idle, _) => "",
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ui_protocol::{Block as MessageBlock, BlockKind, Entry, Pending, Role};

    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(character: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(character), KeyModifiers::CONTROL)
    }

    fn type_text(app: &mut App, text: &str) {
        for character in text.chars() {
            assert_eq!(app.key(press(KeyCode::Char(character))), Command::Nothing);
        }
    }

    fn history(busy: bool, queued: Vec<Pending>) -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy,
            queued,
        }
    }

    fn client(messages: &[ServerMsg]) -> Client {
        let mut client = Client::default();
        messages.iter().for_each(|message| client.receive(message));
        client
    }

    fn idle() -> Client {
        client(&[history(false, vec![])])
    }

    fn screen(app: &mut App, client: &Client, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.render(frame, client)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = buffer.content.chunks(width.into());
        let text = rows.map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>());
        text.map(|row| row.trim_end().to_owned()).collect()
    }

    fn cursor(app: &mut App, client: &Client) -> Position {
        let mut terminal = Terminal::new(TestBackend::new(20, 6)).unwrap();
        terminal.draw(|frame| app.render(frame, client)).unwrap();
        terminal.get_cursor_position().unwrap()
    }

    fn reply_lines(count: usize) -> ServerMsg {
        let text: Vec<String> = (1..=count).map(|line| format!("line {line}")).collect();
        ServerMsg::History {
            entries: vec![Entry {
                role: Role::Assistant,
                blocks: vec![MessageBlock::text(text.join("\n"))],
                from: String::new(),
            }],
            busy: false,
            queued: vec![],
        }
    }

    #[test]
    fn enter_submits_the_trimmed_line() {
        let mut app = App::default();
        type_text(&mut app, " hi ");
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Submit("hi".into()));
    }

    #[test]
    fn enter_on_a_blank_line_does_nothing() {
        let mut app = App::default();
        type_text(&mut app, "  ");
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Nothing);
    }

    #[test]
    fn control_keys_end_reset_and_quit() {
        let mut app = App::default();
        assert_eq!(app.key(ctrl('d')), Command::End);
        assert_eq!(app.key(ctrl('r')), Command::Reset);
        assert_eq!(app.key(ctrl('c')), Command::Quit);
        assert_eq!(app.key(ctrl('x')), Command::Nothing);
    }

    #[test]
    fn altgr_characters_are_typed_not_taken_as_commands() {
        let mut app = App::default();
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(
            app.key(KeyEvent::new(KeyCode::Char('r'), altgr)),
            Command::Nothing
        );
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Submit("r".into()));
    }

    #[test]
    fn shifted_characters_are_typed() {
        let mut app = App::default();
        app.key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Submit("H".into()));
    }

    #[test]
    fn key_releases_are_ignored() {
        let mut app = App::default();
        let mut release = ctrl('d');
        release.kind = KeyEventKind::Release;
        assert_eq!(app.key(release), Command::Nothing);
    }

    #[test]
    fn editing_keys_change_the_line() {
        let mut app = App::default();
        type_text(&mut app, "abcd");
        for code in [
            KeyCode::Backspace,
            KeyCode::Home,
            KeyCode::Delete,
            KeyCode::Right,
        ] {
            app.key(press(code));
        }
        app.key(press(KeyCode::Char('_')));
        app.key(press(KeyCode::Left));
        app.key(press(KeyCode::End));
        app.key(press(KeyCode::Char('!')));
        assert_eq!(
            app.key(press(KeyCode::Enter)),
            Command::Submit("b_c!".into())
        );
    }

    #[test]
    fn other_keys_do_nothing() {
        let mut app = App::default();
        assert_eq!(app.key(press(KeyCode::F(1))), Command::Nothing);
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Nothing);
    }

    #[test]
    fn a_line_the_runner_took_is_cleared() {
        let mut app = App::default();
        type_text(&mut app, "hi");
        app.sent(Ok(()));
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Nothing);
    }

    #[test]
    fn a_refused_line_is_kept_and_the_refusal_noted() {
        let mut app = App::default();
        type_text(&mut app, "hi");
        app.sent(Err(Refusal::Waiting));
        assert_eq!(app.key(press(KeyCode::Enter)), Command::Submit("hi".into()));
        let shown = screen(&mut app, &idle(), 80, 6);
        assert_eq!(
            shown[0],
            "[Not sent: the runner has not yet taken the previous message.]"
        );
    }

    #[test]
    fn a_refused_reset_is_noted() {
        let mut app = App::default();
        app.reset_sent(Err(Refusal::NotConnected));
        let shown = screen(&mut app, &idle(), 80, 6);
        assert_eq!(
            shown[0],
            "[Cannot start a new session: not connected to the runner yet.]"
        );
    }

    #[test]
    fn a_reset_sent_adds_nothing() {
        let mut app = App::default();
        app.reset_sent(Ok(()));
        assert_eq!(screen(&mut app, &idle(), 20, 6)[0], "");
    }

    #[test]
    fn the_screen_shows_the_log_status_and_input_box() {
        let mut app = App::default();
        app.receive(&ServerMsg::TurnStarted { text: "hi".into() });
        type_text(&mut app, "next");
        let client = client(&[history(true, vec![])]);
        let shown = screen(&mut app, &client, 80, 6);
        assert_eq!(shown[0], "> hi");
        assert_eq!(shown[2], WORKING);
        assert!(shown[3].contains("Ctrl+R new session"));
        assert!(shown[4].starts_with("│next "));
    }

    #[test]
    fn queued_items_are_listed_above_the_status() {
        let mut app = App::default();
        let client = client(&[history(true, vec![Pending::user("q"), Pending::Reset])]);
        let shown = screen(&mut app, &client, 80, 7);
        assert_eq!(shown[1], "[Queued until the agent is ready to read it: q]");
        assert_eq!(
            shown[2],
            "[A reset is queued: the conversation clears once the agent finishes.]"
        );
        assert_eq!(shown[3], WORKING_WITH_QUEUE);
    }

    #[test]
    fn only_the_first_few_queued_items_are_listed() {
        let queued = (0..8).map(|n| Pending::user(n.to_string())).collect();
        let client = client(&[history(true, queued)]);
        assert_eq!(queued_lines(&client).len(), MAX_QUEUED_SHOWN);
    }

    #[test]
    fn the_status_follows_the_client() {
        assert_eq!(status_text(&Client::default()), CONNECTING);
        assert_eq!(status_text(&idle()), "");
        assert_eq!(status_text(&client(&[ServerMsg::Replaced])), REPLACED);
    }

    #[test]
    fn the_log_follows_the_newest_lines() {
        let mut app = App::default();
        app.receive(&reply_lines(10));
        let shown = screen(&mut app, &idle(), 20, 7);
        assert_eq!(shown[0], "line 8");
        assert_eq!(shown[2], "line 10");
    }

    #[test]
    fn scrolling_back_shows_earlier_lines_and_stops_at_the_top() {
        let mut app = App::default();
        app.receive(&reply_lines(10));
        app.key(press(KeyCode::Up));
        assert_eq!(screen(&mut app, &idle(), 20, 7)[0], "line 7");
        app.key(press(KeyCode::PageUp));
        assert_eq!(screen(&mut app, &idle(), 20, 7)[0], "line 1");
        app.key(press(KeyCode::Down));
        assert_eq!(screen(&mut app, &idle(), 20, 7)[0], "line 2");
        app.key(press(KeyCode::PageDown));
        assert_eq!(screen(&mut app, &idle(), 20, 7)[0], "line 8");
    }

    #[test]
    fn sending_a_line_returns_to_the_newest_lines() {
        let mut app = App::default();
        app.receive(&reply_lines(10));
        app.key(press(KeyCode::PageUp));
        app.sent(Ok(()));
        assert_eq!(screen(&mut app, &idle(), 20, 7)[0], "line 8");
    }

    #[test]
    fn long_lines_wrap() {
        let mut app = App::default();
        app.receive(&ServerMsg::BlockStart {
            kind: BlockKind::Text,
        });
        app.receive(&ServerMsg::Delta {
            text: "abcdefghij klmnop".into(),
        });
        let shown = screen(&mut app, &idle(), 12, 7);
        assert_eq!(&shown[0..2], ["abcdefghij", "klmnop"]);
    }

    #[test]
    fn the_cursor_sits_after_the_typed_text() {
        let mut app = App::default();
        type_text(&mut app, "abc");
        assert_eq!(cursor(&mut app, &idle()), Position::new(4, 4));
    }

    #[test]
    fn farewell_says_why_the_chat_ended() {
        assert_eq!(farewell(&idle()), HUNG_UP);
        assert_eq!(farewell(&client(&[ServerMsg::Replaced])), REPLACED);
    }
}
