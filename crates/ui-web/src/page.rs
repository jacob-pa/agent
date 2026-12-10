use ui_protocol::client::{Event, Phase};
use ui_protocol::{Block, DecodeError, Entry, Role};

use crate::page_client::{PageClient, Socket};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NoteKind {
    Notice,
    Error,
}

impl NoteKind {
    pub fn class_name(self) -> &'static str {
        match self {
            NoteKind::Notice => "note notice",
            NoteKind::Error => "note error",
        }
    }
}

#[cfg_attr(test, autospy::autospy)]
pub trait View {
    fn clear(&mut self);
    fn render_entry(&mut self, entry: &Entry);
    fn begin_assistant_block(&mut self, kind: ui_protocol::BlockKind);
    fn append_to_current_block(&mut self, text: &str);
    fn end_current_entry(&mut self);
    fn resume_last_entry(&mut self);
    fn add_note(&mut self, kind: NoteKind, text: &str);
    fn set_status(&mut self, text: &str);
    fn scroll_to_bottom(&mut self);
}

pub const WORKING: &str = "Working…";
pub const RECONNECTING: &str = "Disconnected, reconnecting…";
pub const REPLACED: &str = "This session was opened in another window. Reload to continue here.";

pub struct Chat<V, S> {
    view: V,
    client: PageClient<S>,
}

impl<V: View, S: Socket> Chat<V, S> {
    pub fn new(view: V) -> Self {
        Self {
            view,
            client: PageClient::default(),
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
        if replaced || !self.client.is_current(connection) {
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
                let note = format!("Sending the message failed: {error}");
                self.view.add_note(NoteKind::Error, &note);
                false
            }
        }
    }

    pub fn failed(&mut self, error: &str) {
        self.view.add_note(NoteKind::Error, error);
        self.view.set_status(error);
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        let event = self.client.receive(bytes)?;
        self.show(event);
        self.view.scroll_to_bottom();
        Ok(())
    }

    fn show(&mut self, event: Event) {
        match event {
            Event::Synced { entries, busy } => self.show_history(&entries, busy),
            Event::TurnStarted { text } => self.start_turn(text),
            Event::BlockStarted { kind } => self.view.begin_assistant_block(kind),
            Event::Delta { text, .. } => self.view.append_to_current_block(&text),
            Event::TurnDone { .. } => self.finish_turn(),
            Event::Notice { text } => self.view.add_note(NoteKind::Notice, &text),
            Event::Error { message } | Event::Refused { message } => {
                self.view.add_note(NoteKind::Error, &message)
            }
            Event::Replaced => self.give_way(),
        }
    }

    fn show_history(&mut self, entries: &[Entry], busy: bool) {
        self.view.clear();
        entries
            .iter()
            .for_each(|entry| self.view.render_entry(entry));
        self.set_busy(busy);
        if busy
            && entries
                .last()
                .is_some_and(|entry| entry.role == Role::Assistant)
        {
            self.view.resume_last_entry();
        }
    }

    fn start_turn(&mut self, text: String) {
        self.view.render_entry(&Entry {
            role: Role::User,
            blocks: vec![Block::text(text)],
        });
        self.view.end_current_entry();
        self.set_busy(true);
    }

    fn finish_turn(&mut self) {
        self.view.end_current_entry();
        self.set_busy(false);
    }

    fn give_way(&mut self) {
        self.view.add_note(NoteKind::Notice, REPLACED);
        self.view.set_status(REPLACED);
    }

    fn set_busy(&mut self, busy: bool) {
        self.view.set_status(if busy { WORKING } else { "" });
    }
}

pub fn is_submit_key(key: &str, shift: bool, composing: bool) -> bool {
    key == "Enter" && !shift && !composing
}

#[cfg(test)]
mod tests {
    use ui_protocol::{BlockKind, ClientMsg, ServerMsg};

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
        socket
    }

    fn spy() -> ViewSpy {
        let view = ViewSpy::default();
        view.clear.returns.set_fn(|_| ());
        view.render_entry.returns.set_fn(|_| ());
        view.begin_assistant_block.returns.set_fn(|_| ());
        view.append_to_current_block.returns.set_fn(|_| ());
        view.end_current_entry.returns.set_fn(|_| ());
        view.resume_last_entry.returns.set_fn(|_| ());
        view.add_note.returns.set_fn(|_| ());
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

    fn entry(role: Role, text: &str) -> Entry {
        Entry {
            role,
            blocks: vec![Block::text(text)],
        }
    }

    fn history(entries: Vec<Entry>, busy: bool) -> ServerMsg {
        ServerMsg::History { entries, busy }
    }

    #[test]
    fn history_replaces_log() {
        let (mut chat, view) = chat();
        chat.handle(history(
            vec![entry(Role::User, "q"), entry(Role::Assistant, "a")],
            false,
        ));
        assert_eq!(view.clear.arguments.len(), 1);
        assert_eq!(
            view.render_entry.arguments,
            [entry(Role::User, "q"), entry(Role::Assistant, "a")]
        );
        assert_eq!(view.set_status.arguments, [""]);
    }

    #[test]
    fn busy_history_resumes_streaming_assistant_entry() {
        let (mut chat, view) = chat();
        chat.handle(history(vec![entry(Role::Assistant, "par")], true));
        assert_eq!(view.resume_last_entry.arguments.len(), 1);
        assert_eq!(view.set_status.arguments, [WORKING]);
    }

    #[test]
    fn busy_history_ending_with_user_does_not_resume() {
        let (mut chat, view) = chat();
        chat.handle(history(vec![entry(Role::User, "q")], true));
        assert!(view.resume_last_entry.arguments.is_empty());
    }

    #[test]
    fn idle_history_does_not_resume() {
        let (mut chat, view) = chat();
        chat.handle(history(vec![entry(Role::Assistant, "a")], false));
        assert!(view.resume_last_entry.arguments.is_empty());
    }

    #[test]
    fn turn_started_renders_user_entry_and_goes_busy() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(view.render_entry.arguments, [entry(Role::User, "hi")]);
        assert_eq!(view.end_current_entry.arguments.len(), 1);
        assert_eq!(view.set_status.arguments, [WORKING]);
    }

    #[test]
    fn block_start_begins_assistant_block() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::BlockStart {
            kind: BlockKind::Thinking,
        });
        assert_eq!(view.begin_assistant_block.arguments, [BlockKind::Thinking]);
    }

    #[test]
    fn delta_appends_to_current_block() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Delta { text: "x".into() });
        assert_eq!(view.append_to_current_block.arguments, ["x"]);
    }

    #[test]
    fn turn_done_ends_entry_and_goes_idle() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::TurnStarted { text: "hi".into() });
        chat.handle(ServerMsg::TurnDone { stop_reason: None });
        assert_eq!(view.end_current_entry.arguments.len(), 2);
        assert_eq!(view.set_status.arguments, [WORKING, ""]);
    }

    #[test]
    fn notice_and_error_become_notes() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Notice { text: "n".into() });
        chat.handle(ServerMsg::Error {
            message: "e".into(),
        });
        assert_eq!(
            view.add_note.arguments,
            [
                (NoteKind::Notice, "n".to_owned()),
                (NoteKind::Error, "e".to_owned())
            ]
        );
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
    fn replaced_explains_itself() {
        let (mut chat, view) = chat();
        chat.handle(ServerMsg::Replaced);
        assert_eq!(
            view.add_note.arguments,
            [(NoteKind::Notice, REPLACED.to_owned())]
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

    #[test]
    fn submit_sends_the_trimmed_user_message() {
        let socket = socket(true);
        let mut chat = synced_on(&socket);
        assert!(chat.submit(" hi\n"));
        let sent = ClientMsg::UserMessage { text: "hi".into() }.encode();
        assert_eq!(socket.send.arguments, [sent]);
    }

    #[test]
    fn no_submission_while_busy() {
        let (mut chat, _) = synced_chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        assert!(!chat.submit("b"));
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
        chat.handle(ServerMsg::Error {
            message: "disk full".into(),
        });
        assert_eq!(
            view.add_note.arguments,
            [(NoteKind::Error, "disk full".to_owned())]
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
            view.add_note.arguments,
            [(
                NoteKind::Error,
                "Sending the message failed: closing".to_owned()
            )]
        );
    }

    #[test]
    fn received_bytes_are_decoded_and_handled() {
        let (mut chat, view) = chat();
        let bytes = ServerMsg::Notice { text: "n".into() }.encode();
        assert_eq!(chat.receive(&bytes), Ok(()));
        assert_eq!(
            view.add_note.arguments,
            [(NoteKind::Notice, "n".to_owned())]
        );
    }

    #[test]
    fn undecodable_bytes_are_an_error() {
        let (mut chat, view) = chat();
        assert_eq!(chat.receive(&[]), Err(DecodeError::NoKind));
        assert!(view.add_note.arguments.is_empty());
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
    fn enter_submits() {
        assert!(is_submit_key("Enter", false, false));
    }

    #[test]
    fn shift_enter_inserts_newline() {
        assert!(!is_submit_key("Enter", true, false));
    }

    #[test]
    fn enter_while_composing_does_not_submit() {
        assert!(!is_submit_key("Enter", false, true));
    }

    #[test]
    fn other_keys_do_not_submit() {
        assert!(!is_submit_key("a", false, false));
    }

    #[test]
    fn failure_is_noted_and_shown() {
        let (mut chat, view) = chat();
        chat.failed("no config");
        assert_eq!(
            view.add_note.arguments,
            [(NoteKind::Error, "no config".to_owned())]
        );
        assert_eq!(view.set_status.arguments, ["no config"]);
    }
    #[test]
    fn note_class_names() {
        assert_eq!(NoteKind::Notice.class_name(), "note notice");
        assert_eq!(NoteKind::Error.class_name(), "note error");
    }
}
