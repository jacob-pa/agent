use std::sync::{Mutex, MutexGuard, PoisonError};

use protocol::{Block, Role, ServerMsg};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::model::StreamEvent;
use crate::session::Session;
use crate::transcript;

pub const EVENT_BACKLOG: usize = 4096;

pub struct App {
    shared: Mutex<Shared>,
    wake_agent: mpsc::Sender<()>,
}

impl App {
    pub fn new(session: Session, wake_agent: mpsc::Sender<()>) -> Self {
        Self {
            shared: Mutex::new(Shared::new(session)),
            wake_agent,
        }
    }

    // A panic while holding the lock must not take every later request down with it.
    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn submit(&self, text: &str) -> Result<(), String> {
        if self.lock().begin_turn(text)? == TurnRequest::Started {
            let _ = self.wake_agent.try_send(());
        }
        Ok(())
    }
}

pub struct Connected {
    pub history: ServerMsg,
    pub events: broadcast::Receiver<ServerMsg>,
    pub replaced: oneshot::Receiver<()>,
}

#[derive(Debug, PartialEq)]
pub enum TurnRequest {
    Started,
    IgnoredBlank,
}

pub struct Shared {
    session: Session,
    streaming: Option<Vec<Block>>,
    replace_client: Option<oneshot::Sender<()>>,
    events: broadcast::Sender<ServerMsg>,
}

impl Shared {
    fn new(session: Session) -> Self {
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        Self {
            session,
            streaming: None,
            replace_client: None,
            events,
        }
    }

    pub fn messages(&self) -> Vec<Value> {
        self.session.messages().to_vec()
    }

    pub fn connect_client(&mut self) -> Connected {
        let (replace, replaced) = oneshot::channel();
        if let Some(previous) = self.replace_client.replace(replace) {
            let _ = previous.send(());
        }
        Connected {
            history: self.history(),
            events: self.events.subscribe(),
            replaced,
        }
    }

    pub fn resync(&self) -> (ServerMsg, broadcast::Receiver<ServerMsg>) {
        (self.history(), self.events.subscribe())
    }

    pub fn begin_turn(&mut self, text: &str) -> Result<TurnRequest, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(TurnRequest::IgnoredBlank);
        }
        if self.is_busy() {
            return Err("The agent is still working on the previous message.".into());
        }
        self.session
            .push_or_undo(json!({ "role": "user", "content": text }))
            .map_err(save_error)?;
        self.streaming = Some(Vec::new());
        self.emit(ServerMsg::TurnStarted {
            text: text.to_owned(),
        });
        Ok(TurnRequest::Started)
    }

    pub fn apply_stream_event(&mut self, event: StreamEvent) {
        let blocks = self.streaming.get_or_insert_with(Vec::new);
        let message = match event {
            StreamEvent::BlockStart(kind) => start_block(blocks, kind),
            StreamEvent::Delta(text) => append_delta(blocks, text),
            StreamEvent::Notice(text) => ServerMsg::Notice { text },
        };
        self.emit(message);
    }

    pub fn commit_assistant_output(&mut self, content: Vec<Value>) {
        if !content.is_empty() {
            self.commit(json!({ "role": "assistant", "content": content }));
        }
        self.streaming = Some(Vec::new());
    }

    pub fn commit(&mut self, message: Value) -> bool {
        let saved = self.session.push(message);
        if let Err(error) = &saved {
            self.report_error(save_error(error));
        }
        saved.is_ok()
    }

    pub fn finish_turn(&mut self, stop_reason: Option<String>) {
        self.streaming = None;
        self.emit(ServerMsg::TurnDone { stop_reason });
    }

    pub fn report_error(&self, message: String) {
        self.emit(ServerMsg::Error { message });
    }

    pub fn notice(&self, text: String) {
        self.emit(ServerMsg::Notice { text });
    }

    fn is_busy(&self) -> bool {
        self.streaming.is_some()
    }

    fn history(&self) -> ServerMsg {
        let mut entries = self.session.display();
        if let Some(blocks) = self.streaming.as_ref().filter(|blocks| !blocks.is_empty()) {
            transcript::push_entry(&mut entries, Role::Assistant, blocks.clone());
        }
        ServerMsg::History {
            entries,
            busy: self.is_busy(),
        }
    }

    fn emit(&self, message: ServerMsg) {
        let _ = self.events.send(message);
    }
}

fn start_block(blocks: &mut Vec<Block>, kind: protocol::BlockKind) -> ServerMsg {
    blocks.push(Block::empty(kind));
    ServerMsg::BlockStart { kind }
}

fn append_delta(blocks: &mut [Block], text: String) -> ServerMsg {
    if let Some(block) = blocks.last_mut() {
        block.text.push_str(&text);
    }
    ServerMsg::Delta { text }
}

fn save_error(error: impl std::fmt::Display) -> String {
    format!("saving session: {error:#}")
}

#[cfg(test)]
pub fn drain(events: &mut broadcast::Receiver<ServerMsg>) -> Vec<ServerMsg> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

#[cfg(test)]
mod tests {
    use protocol::{BlockKind, Entry};

    use super::*;
    use crate::session::{StoreSpy, test_session};

    fn app_with(messages: Vec<Value>) -> (App, StoreSpy, mpsc::Receiver<()>) {
        let (session, store) = test_session(messages);
        let (wake, woken) = mpsc::channel(1);
        (App::new(session, wake), store, woken)
    }

    fn saving_ok(store: &StoreSpy) {
        store.save.returns.set_fn(|_| Ok(()));
    }

    fn busy_app() -> (App, StoreSpy, broadcast::Receiver<ServerMsg>) {
        let (app, store, _) = app_with(vec![]);
        saving_ok(&store);
        app.submit("go").unwrap();
        let events = app.lock().connect_client().events;
        (app, store, events)
    }

    fn history_of(app: &App) -> ServerMsg {
        app.lock().connect_client().history
    }

    #[test]
    fn submit_starts_turn_and_wakes_agent() {
        let (app, store, mut woken) = app_with(vec![]);
        saving_ok(&store);
        let mut events = app.lock().connect_client().events;
        app.submit("  hi  ").unwrap();
        assert_eq!(
            drain(&mut events),
            [ServerMsg::TurnStarted { text: "hi".into() }]
        );
        assert_eq!(
            app.lock().messages(),
            [json!({"role": "user", "content": "hi"})]
        );
        assert!(woken.try_recv().is_ok());
    }

    #[test]
    fn submit_ignores_blank_text() {
        let (app, _store, mut woken) = app_with(vec![]);
        app.submit("   ").unwrap();
        assert!(app.lock().messages().is_empty());
        assert!(woken.try_recv().is_err());
    }

    #[test]
    fn submit_rejected_while_busy() {
        let (app, _store, _) = busy_app();
        assert_eq!(
            app.submit("again"),
            Err("The agent is still working on the previous message.".into())
        );
    }

    #[test]
    fn submit_reports_save_failure() {
        let (app, store, mut woken) = app_with(vec![]);
        store.save.returns.set([Err(anyhow::anyhow!("disk full"))]);
        assert_eq!(app.submit("hi"), Err("saving session: disk full".into()));
        assert!(woken.try_recv().is_err());
    }

    #[test]
    fn failed_submit_leaves_no_message_behind() {
        let (app, store, _) = app_with(vec![]);
        store.save.returns.set([Err(anyhow::anyhow!("disk full"))]);
        let _ = app.submit("hi");
        assert!(app.lock().messages().is_empty());
        assert!(matches!(
            history_of(&app),
            ServerMsg::History { busy: false, .. }
        ));
    }

    #[test]
    fn history_of_idle_session() {
        let (app, _, _) = app_with(vec![json!({"role": "user", "content": "q"})]);
        assert_eq!(
            history_of(&app),
            ServerMsg::History {
                entries: vec![Entry {
                    role: Role::User,
                    blocks: vec![Block::text("q")]
                }],
                busy: false
            }
        );
    }

    #[test]
    fn history_includes_streaming_output() {
        let (app, _, _) = busy_app();
        app.lock()
            .apply_stream_event(StreamEvent::BlockStart(BlockKind::Text));
        app.lock()
            .apply_stream_event(StreamEvent::Delta("par".into()));
        let ServerMsg::History { entries, busy } = history_of(&app) else {
            panic!()
        };
        assert!(busy);
        assert_eq!(
            entries.last().unwrap(),
            &Entry {
                role: Role::Assistant,
                blocks: vec![Block::text("par")]
            }
        );
    }

    #[test]
    fn history_while_busy_without_output_has_no_empty_entry() {
        let (app, _, _) = busy_app();
        let ServerMsg::History { entries, busy } = history_of(&app) else {
            panic!()
        };
        assert!(busy);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn stream_events_are_broadcast() {
        let (app, _, mut events) = busy_app();
        app.lock()
            .apply_stream_event(StreamEvent::BlockStart(BlockKind::Thinking));
        app.lock()
            .apply_stream_event(StreamEvent::Delta("hm".into()));
        app.lock()
            .apply_stream_event(StreamEvent::Notice("n".into()));
        assert_eq!(
            drain(&mut events),
            [
                ServerMsg::BlockStart {
                    kind: BlockKind::Thinking
                },
                ServerMsg::Delta { text: "hm".into() },
                ServerMsg::Notice { text: "n".into() },
            ]
        );
    }

    #[test]
    fn delta_before_any_block_is_still_broadcast() {
        let (app, _, mut events) = busy_app();
        app.lock()
            .apply_stream_event(StreamEvent::Delta("x".into()));
        assert_eq!(drain(&mut events), [ServerMsg::Delta { text: "x".into() }]);
    }

    #[test]
    fn committing_output_moves_it_out_of_streaming() {
        let (app, _, _) = busy_app();
        app.lock()
            .apply_stream_event(StreamEvent::BlockStart(BlockKind::Text));
        app.lock()
            .apply_stream_event(StreamEvent::Delta("a".into()));
        app.lock()
            .commit_assistant_output(vec![json!({"type": "text", "text": "a"})]);
        let ServerMsg::History { entries, busy } = history_of(&app) else {
            panic!()
        };
        assert!(busy);
        assert_eq!(entries[1].blocks, [Block::text("a")]);
    }

    #[test]
    fn empty_output_is_not_committed() {
        let (app, _, _) = busy_app();
        app.lock().commit_assistant_output(vec![]);
        assert_eq!(app.lock().messages().len(), 1);
    }

    #[test]
    fn commit_failure_is_reported() {
        let (app, store, _) = app_with(vec![]);
        store.save.returns.set([Err(anyhow::anyhow!("disk full"))]);
        let mut events = app.lock().connect_client().events;
        assert!(!app.lock().commit(json!({})));
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Error {
                message: "saving session: disk full".into()
            }]
        );
    }

    #[test]
    fn finish_turn_makes_app_idle() {
        let (app, _, mut events) = busy_app();
        app.lock().finish_turn(Some("end_turn".into()));
        assert_eq!(
            drain(&mut events),
            [ServerMsg::TurnDone {
                stop_reason: Some("end_turn".into())
            }]
        );
        assert!(matches!(
            history_of(&app),
            ServerMsg::History { busy: false, .. }
        ));
    }

    #[test]
    fn new_client_replaces_previous() {
        let (app, _, _) = app_with(vec![]);
        let mut first = app.lock().connect_client();
        assert!(first.replaced.try_recv().is_err());
        let _second = app.lock().connect_client();
        assert!(first.replaced.try_recv().is_ok());
    }

    #[test]
    fn resync_gives_history_and_only_later_events() {
        let (app, _, _) = busy_app();
        app.lock().notice("before".into());
        let (history, mut events) = app.lock().resync();
        app.lock().notice("after".into());
        assert!(matches!(history, ServerMsg::History { busy: true, .. }));
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Notice {
                text: "after".into()
            }]
        );
    }

    #[test]
    fn resync_does_not_replace_the_client() {
        let (app, _, _) = app_with(vec![]);
        let mut first = app.lock().connect_client();
        let _ = app.lock().resync();
        assert!(first.replaced.try_recv().is_err());
    }

    #[test]
    fn lock_survives_a_panic_while_held() {
        let (app, _, _) = app_with(vec![]);
        let app = std::sync::Arc::new(app);
        let poisoner = app.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock();
            panic!("poison");
        })
        .join();
        assert!(app.lock().messages().is_empty());
    }

    #[test]
    fn report_error_and_notice_are_broadcast() {
        let (app, _, _) = app_with(vec![]);
        let mut events = app.lock().connect_client().events;
        app.lock().report_error("e".into());
        app.lock().notice("n".into());
        assert_eq!(
            drain(&mut events),
            [
                ServerMsg::Error {
                    message: "e".into()
                },
                ServerMsg::Notice { text: "n".into() }
            ]
        );
    }
}
