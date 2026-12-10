use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::{Context, bail};

use crate::broadcast::{Broadcast, Receiver};
use crate::conversation::{Content, Message};
use crate::model::{EventSink, StopReason, StreamEvent};
use crate::session::Session;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::signal::Signal;
use ui_protocol::{Block, Role, ServerMsg};

pub const EVENT_BACKLOG: usize = 4096;

type RawMutex = CriticalSectionRawMutex;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Server(ServerMsg),
    ClientReplaced,
}

pub type Events = Broadcast<Event>;

pub struct Hub {
    shared: Mutex<RawMutex, HubState>,
    wake_agent: Signal<RawMutex, ()>,
}

impl Hub {
    pub fn new(session: Session, events: &'static Events) -> Self {
        Self {
            shared: Mutex::new(HubState::new(session, events)),
            wake_agent: Signal::new(),
        }
    }

    pub async fn lock(&self) -> MutexGuard<'_, RawMutex, HubState> {
        self.shared.lock().await
    }

    pub async fn submit(&self, text: &str) -> anyhow::Result<()> {
        if self.lock().await.begin_turn(text).await? == TurnRequest::Started {
            self.wake_agent.signal(());
        }
        Ok(())
    }

    pub async fn detach(&self) {
        self.lock().await.detached = true;
        self.wake_agent.signal(());
    }

    pub async fn next_work(&self) -> Work {
        loop {
            if let Some(work) = self.lock().await.pending_work() {
                return work;
            }
            self.wake_agent.wait().await;
        }
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl EventSink for Hub {
    async fn emit(&self, event: StreamEvent) {
        self.lock().await.apply_stream_event(event);
    }
}

pub struct Connected {
    pub history: ServerMsg,
    pub events: Receiver<'static, Event>,
    pub client_id: u64,
}

#[derive(Debug, PartialEq)]
pub struct Replaced;

#[derive(Debug, PartialEq)]
pub enum Work {
    Turn,
    Stop,
}

#[derive(Debug, PartialEq)]
pub enum TurnRequest {
    Started,
    IgnoredBlank,
}

pub struct HubState {
    session: Session,
    streaming: Option<Vec<Block>>,
    current_client: u64,
    detached: bool,
    events: &'static Events,
}

impl HubState {
    fn new(session: Session, events: &'static Events) -> Self {
        Self {
            session,
            streaming: None,
            current_client: 0,
            detached: false,
            events,
        }
    }

    pub fn messages(&self) -> Vec<Message> {
        self.session.messages().to_vec()
    }

    pub fn connect_client(&mut self) -> Connected {
        self.current_client += 1;
        self.events.send(Event::ClientReplaced);
        Connected {
            history: self.history(),
            events: self.events.subscribe(),
            client_id: self.current_client,
        }
    }

    pub fn resync(
        &self,
        client_id: u64,
    ) -> Result<(ServerMsg, Receiver<'static, Event>), Replaced> {
        if client_id != self.current_client {
            return Err(Replaced);
        }
        Ok((self.history(), self.events.subscribe()))
    }

    pub async fn begin_turn(&mut self, text: &str) -> anyhow::Result<TurnRequest> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(TurnRequest::IgnoredBlank);
        }
        if self.detached {
            bail!("The runner is finishing its last turn and will then stop.");
        }
        if self.is_busy() {
            bail!("The agent is still working on the previous message.");
        }
        self.session
            .push_or_undo(Message::user_text(text))
            .await
            .context("saving session")?;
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

    pub async fn commit_assistant_output(&mut self, content: Vec<Content>) -> anyhow::Result<()> {
        self.streaming = Some(Vec::new());
        if content.is_empty() {
            return Ok(());
        }
        self.commit(Message::assistant(content)).await
    }

    pub async fn commit(&mut self, message: Message) -> anyhow::Result<()> {
        self.session.push(message).await.context("saving session")
    }

    pub fn finish_turn(&mut self, stop_reason: Option<StopReason>) {
        self.streaming = None;
        self.emit(ServerMsg::TurnDone {
            stop_reason: stop_reason.as_ref().map(StopReason::name),
        });
    }

    pub fn report_error(&self, message: String) {
        self.emit(ServerMsg::Error { message });
    }

    pub fn notice(&self, text: String) {
        self.emit(ServerMsg::Notice { text });
    }

    // Only the agent asks, and only between turns, so a busy hub means a turn is waiting to run.
    fn pending_work(&self) -> Option<Work> {
        if self.is_busy() {
            Some(Work::Turn)
        } else if self.detached {
            Some(Work::Stop)
        } else {
            None
        }
    }

    fn is_busy(&self) -> bool {
        self.streaming.is_some()
    }

    fn history(&self) -> ServerMsg {
        let mut entries = self.session.entries();
        if let Some(blocks) = self.streaming.as_ref().filter(|blocks| !blocks.is_empty()) {
            crate::transcript::push_entry(&mut entries, Role::Assistant, blocks.clone());
        }
        ServerMsg::History {
            entries,
            busy: self.is_busy(),
        }
    }

    fn emit(&self, message: ServerMsg) {
        self.events.send(Event::Server(message));
    }
}

fn start_block(blocks: &mut Vec<Block>, kind: ui_protocol::BlockKind) -> ServerMsg {
    blocks.push(Block::empty(kind));
    ServerMsg::BlockStart { kind }
}

fn append_delta(blocks: &mut [Block], text: String) -> ServerMsg {
    if let Some(block) = blocks.last_mut() {
        block.text.push_str(&text);
    }
    ServerMsg::Delta { text }
}

#[cfg(test)]
pub fn test_hub(messages: Vec<Message>) -> (&'static Hub, crate::platform::store::StoreSpy) {
    let (session, store) = crate::session::test_session(messages);
    let events = Box::leak(Box::new(Events::new(EVENT_BACKLOG)));
    (Box::leak(Box::new(Hub::new(session, events))), store)
}

#[cfg(test)]
pub fn drain(events: &mut Receiver<'static, Event>) -> Vec<ServerMsg> {
    std::iter::from_fn(|| events.try_recv())
        .filter_map(|event| match event {
            Ok(Event::Server(message)) => Some(message),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui_protocol::{BlockKind, Entry};

    use super::*;
    use crate::platform::store::StoreSpy;

    fn saving_ok(store: &StoreSpy) {
        store.append.returns.set_fn(|_| Ok(()));
    }

    async fn busy_hub() -> (&'static Hub, StoreSpy, Receiver<'static, Event>) {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        hub.submit("go").await.unwrap();
        let events = hub.lock().await.connect_client().events;
        (hub, store, events)
    }

    async fn history_of(hub: &Hub) -> ServerMsg {
        hub.lock().await.connect_client().history
    }

    async fn next_work_soon(hub: &'static Hub) -> Option<Work> {
        tokio::time::timeout(Duration::from_millis(10), hub.next_work())
            .await
            .ok()
    }

    #[tokio::test]
    async fn submit_starts_turn_and_wakes_agent() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let mut events = hub.lock().await.connect_client().events;
        hub.submit("  hi  ").await.unwrap();
        assert_eq!(
            drain(&mut events),
            [ServerMsg::TurnStarted { text: "hi".into() }]
        );
        assert_eq!(hub.lock().await.messages(), [Message::user_text("hi")]);
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
    }

    #[tokio::test]
    async fn submit_ignores_blank_text() {
        let (hub, _store) = test_hub(vec![]);
        hub.submit("   ").await.unwrap();
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(next_work_soon(hub).await, None);
    }

    #[tokio::test]
    async fn submit_rejected_while_busy() {
        let (hub, _store, _) = busy_hub().await;
        let error = hub.submit("again").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "The agent is still working on the previous message."
        );
    }

    #[tokio::test]
    async fn submit_reports_save_failure() {
        let (hub, store) = test_hub(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        let error = hub.submit("hi").await.unwrap_err();
        assert_eq!(format!("{error:#}"), "saving session: disk full");
        assert_eq!(next_work_soon(hub).await, None);
    }

    #[tokio::test]
    async fn failed_submit_leaves_no_message_behind() {
        let (hub, store) = test_hub(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        let _ = hub.submit("hi").await;
        assert!(hub.lock().await.messages().is_empty());
        assert!(matches!(
            history_of(hub).await,
            ServerMsg::History { busy: false, .. }
        ));
    }

    #[tokio::test]
    async fn detaching_while_idle_stops_the_agent() {
        let (hub, _) = test_hub(vec![]);
        hub.detach().await;
        assert_eq!(next_work_soon(hub).await, Some(Work::Stop));
    }

    #[tokio::test]
    async fn detaching_wakes_an_agent_waiting_for_work() {
        let (hub, _) = test_hub(vec![]);
        let waiting = tokio::spawn(hub.next_work());
        tokio::task::yield_now().await;
        hub.detach().await;
        assert_eq!(waiting.await.unwrap(), Work::Stop);
    }

    #[tokio::test]
    async fn turn_submitted_before_detaching_still_runs_first() {
        let (hub, _store, _) = busy_hub().await;
        hub.detach().await;
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
        hub.lock().await.finish_turn(None);
        assert_eq!(next_work_soon(hub).await, Some(Work::Stop));
    }

    #[tokio::test]
    async fn submit_refused_once_detached() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        hub.detach().await;
        let error = hub.submit("late").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "The runner is finishing its last turn and will then stop."
        );
        assert!(hub.lock().await.messages().is_empty());
    }

    #[tokio::test]
    async fn history_of_idle_session() {
        let (hub, _) = test_hub(vec![Message::user_text("q")]);
        assert_eq!(
            history_of(hub).await,
            ServerMsg::History {
                entries: vec![Entry {
                    role: Role::User,
                    blocks: vec![Block::text("q")]
                }],
                busy: false
            }
        );
    }

    #[tokio::test]
    async fn history_includes_streaming_output() {
        let (hub, _, _) = busy_hub().await;
        hub.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
        hub.emit(StreamEvent::Delta("par".into())).await;
        let ServerMsg::History { entries, busy } = history_of(hub).await else {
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

    #[tokio::test]
    async fn history_while_busy_without_output_has_no_empty_entry() {
        let (hub, _, _) = busy_hub().await;
        let ServerMsg::History { entries, busy } = history_of(hub).await else {
            panic!()
        };
        assert!(busy);
        assert_eq!(entries.len(), 1);
    }

    #[tokio::test]
    async fn stream_events_are_broadcast() {
        let (hub, _, mut events) = busy_hub().await;
        hub.emit(StreamEvent::BlockStart(BlockKind::Thinking)).await;
        hub.emit(StreamEvent::Delta("hm".into())).await;
        hub.emit(StreamEvent::Notice("n".into())).await;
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

    #[tokio::test]
    async fn delta_before_any_block_is_still_broadcast() {
        let (hub, _, mut events) = busy_hub().await;
        hub.emit(StreamEvent::Delta("x".into())).await;
        assert_eq!(drain(&mut events), [ServerMsg::Delta { text: "x".into() }]);
    }

    #[tokio::test]
    async fn committing_output_moves_it_out_of_streaming() {
        let (hub, _, _) = busy_hub().await;
        hub.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
        hub.emit(StreamEvent::Delta("a".into())).await;
        hub.lock()
            .await
            .commit_assistant_output(vec![Content::text("a")])
            .await
            .unwrap();
        let ServerMsg::History { entries, busy } = history_of(hub).await else {
            panic!()
        };
        assert!(busy);
        assert_eq!(entries[1].blocks, [Block::text("a")]);
    }

    #[tokio::test]
    async fn empty_output_is_not_committed() {
        let (hub, _, _) = busy_hub().await;
        hub.lock()
            .await
            .commit_assistant_output(vec![])
            .await
            .unwrap();
        assert_eq!(hub.lock().await.messages().len(), 1);
    }

    #[tokio::test]
    async fn commit_failure_is_returned() {
        let (hub, store) = test_hub(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        let error = hub
            .lock()
            .await
            .commit(Message::user(vec![]))
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "saving session: disk full");
    }

    #[tokio::test]
    async fn committing_failed_output_still_ends_the_streamed_block() {
        let (hub, store, _) = busy_hub().await;
        hub.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        let committed = hub
            .lock()
            .await
            .commit_assistant_output(vec![Content::text("a")])
            .await;
        assert!(committed.is_err());
        let ServerMsg::History { entries, .. } = history_of(hub).await else {
            panic!()
        };
        assert_eq!(entries[1].blocks, [Block::text("a")]);
    }

    #[tokio::test]
    async fn finish_turn_makes_hub_idle() {
        let (hub, _, mut events) = busy_hub().await;
        hub.lock().await.finish_turn(Some(StopReason::EndTurn));
        assert_eq!(
            drain(&mut events),
            [ServerMsg::TurnDone {
                stop_reason: Some("end_turn".into())
            }]
        );
        assert!(matches!(
            history_of(hub).await,
            ServerMsg::History { busy: false, .. }
        ));
    }

    #[tokio::test]
    async fn new_client_tells_earlier_clients_they_were_replaced() {
        let (hub, _) = test_hub(vec![]);
        let mut first = hub.lock().await.connect_client();
        assert_eq!(first.events.try_recv(), None);
        let _second = hub.lock().await.connect_client();
        assert_eq!(first.events.try_recv(), Some(Ok(Event::ClientReplaced)));
    }

    #[tokio::test]
    async fn new_client_does_not_see_its_own_replacement() {
        let (hub, _) = test_hub(vec![]);
        let mut client = hub.lock().await.connect_client();
        assert_eq!(client.events.try_recv(), None);
    }

    #[tokio::test]
    async fn resync_gives_history_and_only_later_events() {
        let (hub, _, _) = busy_hub().await;
        let client_id = hub.lock().await.connect_client().client_id;
        hub.lock().await.notice("before".into());
        let (history, mut events) = hub.lock().await.resync(client_id).unwrap();
        hub.lock().await.notice("after".into());
        assert!(matches!(history, ServerMsg::History { busy: true, .. }));
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Notice {
                text: "after".into()
            }]
        );
    }

    #[tokio::test]
    async fn resync_of_a_replaced_client_is_refused() {
        let (hub, _) = test_hub(vec![]);
        let first = hub.lock().await.connect_client().client_id;
        let _second = hub.lock().await.connect_client();
        assert!(matches!(hub.lock().await.resync(first), Err(Replaced)));
    }

    #[tokio::test]
    async fn report_error_and_notice_are_broadcast() {
        let (hub, _) = test_hub(vec![]);
        let mut events = hub.lock().await.connect_client().events;
        hub.lock().await.report_error("e".into());
        hub.lock().await.notice("n".into());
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
