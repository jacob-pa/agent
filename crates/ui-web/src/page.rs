use ui_lib::chat::transcript::{Change, Item, NoteKind, Transcript};
use ui_protocol::client::Phase;
use ui_protocol::{BlockKind, DecodeError, Pending, ServerMsg};

use crate::page_client::{PageClient, Sent, Socket};

#[cfg_attr(test, autospy::autospy)]
pub trait View {
    fn show_items(&mut self, items: &[Item]);
    fn add_item(&mut self, item: &Item);
    fn add_block(&mut self, item: usize, kind: BlockKind);
    fn append(&mut self, item: usize, text: &str);
    fn show_queued(&mut self, queued: &[Pending]);
    fn set_status(&mut self, text: &str);
    fn scroll_to_bottom(&mut self);
}

pub const WORKING: &str = "Working…";
pub const WORKING_WITH_QUEUE: &str =
    "Working… Queued messages will be read when the agent is ready.";
pub const RECONNECTING: &str = "Disconnected, reconnecting…";
pub const REPLACED: &str = "This session was opened in another window. Reload to continue here.";
pub const ENDED: &str =
    "Session ended. The runner stops once it has finished; you can close this tab.";
pub const CONFIRM_END: &str =
    "End this session? The runner finishes what it is doing and then stops.";
pub const CONFIRM_RESET: &str = "Start a new session? The conversation so far will be cleared.";

pub struct Chat<V, S> {
    view: V,
    client: PageClient<S>,
    transcript: Transcript,
    ended: bool,
}

impl<V: View, S: Socket> Chat<V, S> {
    pub fn new(view: V) -> Self {
        Self {
            view,
            client: PageClient::default(),
            transcript: Transcript::default(),
            ended: false,
        }
    }

    pub fn connect(&mut self, socket: S) -> u32 {
        self.client.connect(socket)
    }

    pub fn connected(&mut self) {
        self.view.set_status("");
    }

    // Reconnecting after being replaced would take the session back, and the two windows would trade it forever.
    pub fn closed(&mut self, connection: u32) -> bool {
        let replaced = self.client.state().phase() == Phase::Replaced;
        if self.ended || replaced || !self.client.is_current(connection) {
            return false;
        }
        self.client.disconnected();
        self.view.set_status(RECONNECTING);
        true
    }

    pub fn submit(&mut self, text: &str) -> bool {
        match self.client.submit(text) {
            Ok(sent) => sent.is_ok(),
            Err(error) => {
                self.note_error(&format!("Sending the message failed: {error}"));
                false
            }
        }
    }

    // The display clears when the runner sends the empty history that answers the reset.
    pub fn reset(&mut self) {
        self.request("Resetting the session", PageClient::reset);
    }

    pub fn end_session(&mut self) -> bool {
        self.ended = self.request("Ending the session", PageClient::end);
        if self.ended {
            self.view.set_status(ENDED);
        }
        self.ended
    }

    fn request(&mut self, action: &str, send: impl FnOnce(&mut PageClient<S>) -> Sent) -> bool {
        let failure = match send(&mut self.client) {
            Ok(Ok(())) => return true,
            Ok(Err(refusal)) => refusal.to_string(),
            Err(error) => error,
        };
        self.note_error(&format!("{action} failed: {failure}"));
        false
    }

    pub fn failed(&mut self, error: &str) {
        self.note_error(error);
        self.view.set_status(error);
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        let message = self.client.receive(bytes)?;
        self.show(&message);
        self.view.scroll_to_bottom();
        Ok(())
    }

    fn show(&mut self, message: &ServerMsg) {
        let change = self.transcript.receive(message);
        self.draw(change);
        match message {
            ServerMsg::History { .. }
            | ServerMsg::TurnStarted { .. }
            | ServerMsg::Inserted(_)
            | ServerMsg::Queued(_) => self.show_queue(),
            ServerMsg::TurnDone => self.show_status(),
            ServerMsg::Replaced => self.view.set_status(REPLACED),
            _ => {}
        }
    }

    fn draw(&mut self, change: Change) {
        match change {
            Change::Nothing => {}
            Change::Rebuilt => self.view.show_items(self.transcript.items()),
            Change::Added(index) => self.view.add_item(&self.transcript.items()[index]),
            Change::BlockStarted { item, kind } => self.view.add_block(item, kind),
            Change::Appended { item, text } => self.view.append(item, text),
        }
    }

    fn note_error(&mut self, text: &str) {
        let change = self.transcript.note(NoteKind::Error, text);
        self.draw(change);
    }

    fn show_queue(&mut self) {
        self.view.show_queued(self.client.state().queued());
        self.show_status();
    }

    fn show_status(&mut self) {
        let client = self.client.state();
        let status = match (client.phase(), client.queued().is_empty()) {
            (Phase::Running, true) => WORKING,
            (Phase::Running, false) => WORKING_WITH_QUEUE,
            _ => "",
        };
        self.view.set_status(status);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Enter {
    Send,
    NewLine,
}

// While an input method is composing, Enter belongs to it.
pub fn enter_key(key: &str, shift: bool, alt: bool, composing: bool) -> Option<Enter> {
    match (key, composing, shift || alt) {
        ("Enter", false, false) => Some(Enter::Send),
        ("Enter", false, true) => Some(Enter::NewLine),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use ui_protocol::{Block, ClientMsg, Entry, Incoming, Role};

    use super::*;
    use crate::page_client::SocketSpy;

    type TestChat = Chat<ViewSpy, SocketSpy>;

    impl TestChat {
        fn handle(&mut self, message: ServerMsg) {
            self.receive(&message.encode()).unwrap();
        }
    }

    fn socket(open: bool) -> SocketSpy {
        let socket = SocketSpy::default();
        socket.is_open.returns.set_fn(move |_| open);
        socket.send.returns.set_fn(|_| Ok(()));
        socket.close.returns.set_fn(|_| ());
        socket
    }

    fn spy() -> ViewSpy {
        let view = ViewSpy::default();
        view.show_items.returns.set_fn(|_| ());
        view.add_item.returns.set_fn(|_| ());
        view.add_block.returns.set_fn(|_| ());
        view.append.returns.set_fn(|_| ());
        view.show_queued.returns.set_fn(|_| ());
        view.set_status.returns.set_fn(|_| ());
        view.scroll_to_bottom.returns.set_fn(|_| ());
        view
    }

    fn chat() -> (TestChat, ViewSpy) {
        let view = spy();
        let mut chat = Chat::new(view.clone());
        chat.connect(socket(true));
        (chat, view)
    }

    fn synced_chat() -> (TestChat, ViewSpy) {
        let (mut chat, view) = chat();
        chat.handle(history(vec![], false));
        (chat, view)
    }

    fn synced_on(socket: &SocketSpy) -> TestChat {
        let mut chat = Chat::new(spy());
        chat.connect(socket.clone());
        chat.handle(history(vec![], false));
        chat
    }

    fn entry(role: Role, text: &str) -> Entry {
        Entry {
            from: Default::default(),
            role,
            blocks: vec![Block::text(text)],
        }
    }

    fn history(entries: Vec<Entry>, busy: bool) -> ServerMsg {
        ServerMsg::History {
            entries,
            busy,
            queued: vec![],
        }
    }

    fn queued(text: &str) -> ServerMsg {
        ServerMsg::Queued(Pending::user(text))
    }

    fn queues(view: &ViewSpy) -> Vec<Vec<Pending>> {
        view.show_queued.arguments.take()
    }

    fn note(kind: NoteKind, text: &str) -> Item {
        Item::Note {
            kind,
            text: text.into(),
        }
    }

    #[test]
    fn history_redraws_the_log() {
        let (mut chat, view) = chat();
        chat.handle(history(
            vec![entry(Role::User, "q"), entry(Role::Assistant, "a")],
            false,
        ));
        assert_eq!(
            view.show_items.arguments,
            [vec![
                Item::Message(Incoming::user("q")),
                Item::Reply(vec![Block::text("a")])
            ]]
        );
        assert_eq!(view.set_status.arguments, [""]);
    }

    #[test]
    fn a_busy_history_says_the_agent_is_working() {
        let (mut chat, view) = chat();
        chat.handle(history(vec![entry(Role::Assistant, "par")], true));
        assert_eq!(view.set_status.arguments, [WORKING]);
    }

    #[test]
    fn a_turn_adds_the_message_and_streams_the_reply_into_it() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "hi".into() });
        chat.handle(ServerMsg::BlockStart {
            kind: BlockKind::Text,
        });
        chat.handle(ServerMsg::Delta { text: "x".into() });
        chat.handle(ServerMsg::BlockStart {
            kind: BlockKind::Thinking,
        });
        assert_eq!(
            view.add_item.arguments,
            [
                Item::Message(Incoming::user("hi")),
                Item::Reply(vec![Block::text("")])
            ]
        );
        assert_eq!(view.append.arguments, [(1, "x".to_owned())]);
        assert_eq!(view.add_block.arguments, [(1, BlockKind::Thinking)]);
    }

    #[test]
    fn turn_started_goes_busy_and_turn_done_idle() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "hi".into() });
        chat.handle(ServerMsg::TurnDone);
        assert_eq!(view.set_status.arguments.take()[1..], [WORKING, ""]);
    }

    #[test]
    fn a_queued_message_is_shown_waiting_and_the_status_says_so() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        chat.handle(queued("b"));
        assert_eq!(queues(&view).last().unwrap(), &[Pending::user("b")]);
        assert_eq!(
            view.set_status.arguments.take().last().unwrap(),
            WORKING_WITH_QUEUE
        );
    }

    #[test]
    fn an_inserted_message_leaves_the_queue_for_the_log() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        chat.handle(queued("b"));
        chat.handle(ServerMsg::Inserted(Incoming::from_peer("helper", "b")));
        assert_eq!(queues(&view).last().unwrap(), &[] as &[Pending]);
        assert_eq!(
            view.add_item.arguments.take().last().unwrap(),
            &Item::Message(Incoming::from_peer("helper", "b"))
        );
        assert_eq!(view.set_status.arguments.take().last().unwrap(), WORKING);
    }

    #[test]
    fn history_shows_its_queue() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::History {
            entries: vec![],
            busy: true,
            queued: vec![Pending::user("q")],
        });
        assert_eq!(queues(&view), [[Pending::user("q")]]);
        assert_eq!(view.set_status.arguments, [WORKING_WITH_QUEUE]);
    }

    #[test]
    fn notices_and_errors_become_notes() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Notice { text: "n".into() });
        chat.handle(ServerMsg::Error {
            message: "e".into(),
        });
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Notice, "n"), note(NoteKind::Error, "e")]
        );
        assert!(view.set_status.arguments.is_empty());
    }

    #[test]
    fn a_message_that_changes_nothing_draws_nothing() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::Delta { text: "x".into() });
        assert!(view.append.arguments.is_empty());
        assert!(view.add_item.arguments.is_empty());
    }

    #[test]
    fn closing_the_current_connection_reconnects() {
        let mut chat = Chat::new(spy());
        let connection = chat.connect(socket(true));
        assert!(chat.closed(connection));
    }

    #[test]
    fn closing_an_old_connection_is_ignored() {
        let (mut chat, view) = synced_chat();
        let old = chat.connect(socket(true));
        chat.connect(socket(true));
        assert!(!chat.closed(old));
        assert_eq!(view.set_status.arguments, [""]);
        assert!(chat.submit("hi"));
    }

    #[test]
    fn a_replaced_chat_does_not_reconnect() {
        let mut chat = Chat::new(spy());
        let connection = chat.connect(socket(true));
        chat.handle(ServerMsg::Replaced);
        assert!(!chat.closed(connection));
    }

    #[test]
    fn replaced_explains_itself_and_how_to_continue() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Replaced);
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Notice, ui_lib::chat::transcript::REPLACED)]
        );
        assert_eq!(view.set_status.arguments, [REPLACED]);
    }

    #[test]
    fn every_message_scrolls_to_bottom() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Delta { text: "x".into() });
        chat.handle(ServerMsg::Notice { text: "n".into() });
        assert_eq!(view.scroll_to_bottom.arguments.len(), 2);
    }

    #[test]
    fn submit_sends_the_trimmed_user_message() {
        let socket = socket(true);
        let mut chat = synced_on(&socket);
        assert!(chat.submit(" hi\n"));
        let sent = ClientMsg::UserMessage { text: "hi".into() }.encode();
        assert_eq!(socket.send.arguments, [sent]);
    }

    #[test]
    fn submission_while_busy_is_sent_to_be_queued() {
        let (mut chat, _) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        assert!(chat.submit("b"));
    }

    #[test]
    fn no_second_submission_before_the_runner_answers() {
        let (mut chat, _) = synced_chat();
        assert!(chat.submit("a"));
        assert!(!chat.submit("b"));
    }

    #[test]
    fn a_refusal_is_noted_and_allows_another_try() {
        let (mut chat, view) = synced_chat();
        chat.submit("a");
        chat.handle(ServerMsg::Refused {
            message: "disk full".into(),
        });
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Error, "disk full")]
        );
        assert!(chat.submit("a"));
    }

    #[test]
    fn no_submission_when_the_socket_is_not_open() {
        let socket = socket(false);
        let mut chat = synced_on(&socket);
        assert!(!chat.submit("hi"));
        assert!(socket.send.arguments.is_empty());
    }

    #[test]
    fn no_submission_before_the_history_arrives() {
        let (mut chat, _) = chat();
        assert!(!chat.submit("hi"));
    }

    #[test]
    fn no_submission_after_disconnecting() {
        let mut chat = Chat::new(spy());
        let connection = chat.connect(socket(true));
        chat.handle(history(vec![], false));
        chat.closed(connection);
        assert!(!chat.submit("hi"));
    }

    #[test]
    fn no_submission_for_blank_text() {
        let (mut chat, _) = synced_chat();
        assert!(!chat.submit(" \n "));
    }

    #[test]
    fn a_failed_send_is_noted() {
        let socket = socket(true);
        socket.send.returns.set_fn(|_| Err("closing".into()));
        let mut chat = Chat::new(spy());
        let view = chat.view.clone();
        chat.connect(socket);
        chat.handle(history(vec![], false));
        assert!(!chat.submit("hi"));
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Error, "Sending the message failed: closing")]
        );
    }

    #[test]
    fn reset_sends_a_reset_and_the_empty_history_clears_the_log() {
        let socket = socket(true);
        let mut chat = synced_on(&socket);
        let view = chat.view.clone();
        chat.handle(ServerMsg::Notice { text: "n".into() });
        chat.reset();
        assert_eq!(socket.send.arguments, [ClientMsg::Reset.encode()]);
        let _ = view.show_items.arguments.take();
        chat.handle(history(vec![], false));
        assert_eq!(view.show_items.arguments, [Vec::<Item>::new()]);
    }

    #[test]
    fn a_reset_while_busy_is_shown_queued() {
        let (mut chat, view) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        chat.reset();
        chat.handle(ServerMsg::Queued(Pending::Reset));
        assert_eq!(queues(&view).last().unwrap(), &[Pending::Reset]);
    }

    #[test]
    fn a_reset_that_cannot_be_sent_is_noted() {
        let (mut chat, view) = chat();
        chat.reset();
        assert_eq!(
            view.add_item.arguments,
            [note(
                NoteKind::Error,
                "Resetting the session failed: not connected to the runner yet"
            )]
        );
    }

    #[test]
    fn ending_the_session_detaches_and_says_so() {
        let socket = socket(true);
        let mut chat = synced_on(&socket);
        let view = chat.view.clone();
        assert!(chat.end_session());
        assert_eq!(socket.send.arguments, [ClientMsg::Detach.encode()]);
        assert_eq!(socket.close.arguments.len(), 1);
        assert_eq!(view.set_status.arguments.take().last().unwrap(), ENDED);
    }

    #[test]
    fn an_ended_session_does_not_reconnect() {
        let mut chat = Chat::new(spy());
        let connection = chat.connect(socket(true));
        chat.end_session();
        assert!(!chat.closed(connection));
    }

    #[test]
    fn ending_that_fails_to_send_is_noted_and_still_reconnects() {
        let socket = socket(true);
        socket.send.returns.set_fn(|_| Err("closing".into()));
        let mut chat = Chat::new(spy());
        let view = chat.view.clone();
        let connection = chat.connect(socket);
        assert!(!chat.end_session());
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Error, "Ending the session failed: closing")]
        );
        assert!(chat.closed(connection));
    }

    #[test]
    fn undecodable_bytes_are_an_error() {
        let (mut chat, view) = chat();
        assert_eq!(chat.receive(&[]), Err(DecodeError::NoKind));
        assert!(view.add_item.arguments.is_empty());
    }

    #[test]
    fn connection_status() {
        let mut chat = Chat::new(spy());
        let view = chat.view.clone();
        let connection = chat.connect(socket(true));
        chat.closed(connection);
        chat.connected();
        assert_eq!(view.set_status.arguments, [RECONNECTING, ""]);
    }

    #[test]
    fn enter_sends_and_shift_or_alt_enter_starts_a_new_line() {
        assert_eq!(enter_key("Enter", false, false, false), Some(Enter::Send));
        assert_eq!(enter_key("Enter", true, false, false), Some(Enter::NewLine));
        assert_eq!(enter_key("Enter", false, true, false), Some(Enter::NewLine));
    }

    #[test]
    fn enter_while_composing_is_left_to_the_input_method() {
        assert_eq!(enter_key("Enter", false, false, true), None);
    }

    #[test]
    fn other_keys_are_left_to_the_text_area() {
        assert_eq!(enter_key("a", false, false, false), None);
    }

    #[test]
    fn failure_is_noted_and_shown() {
        let (mut chat, view) = chat();
        chat.failed("no config");
        assert_eq!(
            view.add_item.arguments,
            [note(NoteKind::Error, "no config")]
        );
        assert_eq!(view.set_status.arguments, ["no config"]);
    }
}
