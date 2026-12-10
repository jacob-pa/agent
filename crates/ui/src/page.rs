use ui_protocol::{Block, ClientMsg, DecodeError, Entry, Role, ServerMsg};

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

pub struct Chat<V: View> {
    view: V,
    busy: bool,
    replaced: bool,
}

impl<V: View> Chat<V> {
    pub fn new(view: V) -> Self {
        Self {
            view,
            busy: false,
            replaced: false,
        }
    }

    // Reconnecting after being replaced would take the session back, and the two windows would trade it forever.
    pub fn should_reconnect(&self) -> bool {
        !self.replaced
    }

    pub fn submission(&self, socket_open: bool, text: String) -> Option<Vec<u8>> {
        if self.busy || !socket_open || text.trim().is_empty() {
            return None;
        }
        Some(ClientMsg::UserMessage { text }.encode())
    }

    pub fn connected(&mut self) {
        self.view.set_status("");
    }

    pub fn disconnected(&mut self) {
        self.view.set_status(RECONNECTING);
    }

    pub fn failed(&mut self, error: &str) {
        self.view.add_note(NoteKind::Error, error);
        self.view.set_status(error);
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        self.handle(ServerMsg::decode(bytes)?);
        Ok(())
    }

    pub fn handle(&mut self, message: ServerMsg) {
        match message {
            ServerMsg::History { entries, busy } => self.show_history(&entries, busy),
            ServerMsg::TurnStarted { text } => self.start_turn(text),
            ServerMsg::BlockStart { kind } => self.view.begin_assistant_block(kind),
            ServerMsg::Delta { text } => self.view.append_to_current_block(&text),
            ServerMsg::TurnDone { .. } => self.finish_turn(),
            ServerMsg::Notice { text } => self.view.add_note(NoteKind::Notice, &text),
            ServerMsg::Error { message } => self.view.add_note(NoteKind::Error, &message),
            ServerMsg::Replaced => self.give_way(),
        }
        self.view.scroll_to_bottom();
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
        self.replaced = true;
        self.view.add_note(NoteKind::Notice, REPLACED);
        self.view.set_status(REPLACED);
    }

    fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
        self.view.set_status(if busy { WORKING } else { "" });
    }
}

pub fn is_submit_key(key: &str, shift: bool, composing: bool) -> bool {
    key == "Enter" && !shift && !composing
}

#[cfg(test)]
mod tests {
    use ui_protocol::BlockKind;

    use super::*;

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

    fn chat() -> (Chat<ViewSpy>, ViewSpy) {
        let view = spy();
        (Chat::new(view.clone()), view)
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
    fn reconnects_until_replaced() {
        let (mut chat, _) = chat();
        assert!(chat.should_reconnect());
        chat.handle(ServerMsg::Replaced);
        assert!(!chat.should_reconnect());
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

    #[test]
    fn submission_serializes_user_message() {
        let (chat, _) = chat();
        assert_eq!(
            chat.submission(true, "hi".into()).unwrap(),
            ClientMsg::UserMessage { text: "hi".into() }.encode()
        );
    }

    #[test]
    fn no_submission_while_busy() {
        let (mut chat, _) = chat();
        chat.handle(ServerMsg::TurnStarted { text: "a".into() });
        assert_eq!(chat.submission(true, "b".into()), None);
    }

    #[test]
    fn no_submission_when_socket_closed() {
        let (chat, _) = chat();
        assert_eq!(chat.submission(false, "hi".into()), None);
    }

    #[test]
    fn no_submission_for_blank_text() {
        let (chat, _) = chat();
        assert_eq!(chat.submission(true, " \n ".into()), None);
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
        let (mut chat, view) = chat();
        chat.disconnected();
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
