use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use anyhow::Context;

use crate::broadcast::{Broadcast, Receiver};
use crate::session::Session;
use crate::shutdown::{Ending, Shutdown};
use crate::wake_ups::{TooMany, WakeUp, WakeUps};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::signal::Signal;
use llm::conversation::{Content, Message};
use llm::model::{EventSink, StreamEvent};
use ui_protocol::delegations::{Delegations, Reply};
use ui_protocol::server::{Admission, ResetAdmission, Server};
use ui_protocol::{ClientMsg, Incoming, ServerMsg};

pub const EVENT_BACKLOG: usize = 4096;

type RawMutex = CriticalSectionRawMutex;

type Events = Broadcast<ServerMsg>;

pub struct Hub {
    shared: Mutex<RawMutex, HubState>,
    wake_agent: Signal<RawMutex, ()>,
    wake_up_requested: Signal<RawMutex, ()>,
}

impl Hub {
    pub fn start(session: Session, backlog: usize) -> &'static Self {
        let events = crate::leak(Events::new(backlog));
        crate::leak(Self {
            shared: Mutex::new(HubState::new(session, events)),
            wake_agent: Signal::new(),
            wake_up_requested: Signal::new(),
        })
    }

    pub async fn lock(&self) -> MutexGuard<'_, RawMutex, HubState> {
        self.shared.lock().await
    }

    pub async fn submit(&self, text: &str) -> anyhow::Result<()> {
        self.lock().await.admit(text).await?;
        self.wake_agent.signal(());
        Ok(())
    }

    pub async fn detach(&self) {
        self.lock().await.server.detach();
        self.wake_agent.signal(());
    }

    pub async fn reset(&self) -> anyhow::Result<()> {
        self.lock().await.request_reset().await?;
        self.wake_agent.signal(());
        Ok(())
    }

    pub async fn peer_message(&self, peer: &str, message: &ServerMsg) -> Vec<ClientMsg> {
        let mut state = self.lock().await;
        let step = state.delegations.receive(peer, message);
        state.deliver(step.reply);
        drop(state);
        self.wake_agent.signal(());
        step.send
    }

    pub async fn peer_lost(&self, peer: &str) {
        self.settle(|delegations| delegations.disconnected(peer))
            .await;
    }

    pub async fn peer_expired(&self, peer: &str) {
        self.settle(|delegations| delegations.expired(peer)).await;
    }

    pub async fn peer_unreachable(&self, peer: &str, error: &str) {
        let reason = alloc::format!("it could not be reached: {error}");
        self.settle(|delegations| delegations.fail(peer, &reason))
            .await;
    }

    async fn settle(&self, end: impl FnOnce(&mut Delegations) -> Option<Reply>) {
        let mut state = self.lock().await;
        let reply = end(&mut state.delegations);
        state.deliver(reply);
        drop(state);
        self.wake_agent.signal(());
    }

    pub async fn schedule_wake_up(&self, wake_up: WakeUp) -> Result<(), TooMany> {
        self.lock().await.wake_ups.schedule(wake_up)?;
        self.wake_up_requested.signal(());
        Ok(())
    }

    pub async fn next_wake_up_request(&self) -> WakeUp {
        loop {
            if let Some(wake_up) = self.lock().await.wake_ups.take_request() {
                return wake_up;
            }
            self.wake_up_requested.wait().await;
        }
    }

    pub async fn wake_up(&self, wake_up: &WakeUp) {
        let mut state = self.lock().await;
        state.wake_ups.fired();
        let text = crate::wake_ups::message(wake_up);
        let queued = state
            .server
            .queue(Incoming::from_peer(crate::wake_ups::SENDER, text));
        state.emit(queued);
        drop(state);
        self.wake_agent.signal(());
    }

    pub async fn pending_work(&self) -> Option<Work> {
        self.lock().await.pending_work()
    }

    // Ends early when the user sends a message, so a waiting agent can be steered rather than left to its peers' deadlines.
    pub async fn wait_for_answers(&self, peers: &[String]) -> Waited {
        loop {
            if let Some(waited) = self.lock().await.waited(peers) {
                return waited;
            }
            self.wake_agent.wait().await;
        }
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
    pub events: Receiver<'static, ServerMsg>,
    pub client_id: u64,
}

#[derive(Debug, PartialEq)]
pub enum Waited {
    Answered,
    Interrupted { outstanding: Vec<String> },
}

#[derive(Debug, PartialEq)]
pub enum Work {
    Turn,
    Reset,
    Stop(Ending),
}

pub struct HubState {
    session: Session,
    server: Server,
    delegations: Delegations,
    shutdown: Option<Shutdown>,
    wake_ups: WakeUps,
    events: &'static Events,
}

impl HubState {
    fn new(session: Session, events: &'static Events) -> Self {
        Self {
            session,
            server: Server::default(),
            delegations: Delegations::default(),
            shutdown: None,
            wake_ups: WakeUps::default(),
            events,
        }
    }

    pub fn messages(&self) -> Vec<Message> {
        self.session.messages().to_vec()
    }

    pub fn connect_client(&mut self) -> Connected {
        let client_id = self.server.connect();
        self.events.send(ServerMsg::Replaced);
        Connected {
            history: self.history(),
            events: self.events.subscribe(),
            client_id,
        }
    }

    pub fn resync(&self, client_id: u64) -> Option<Connected> {
        self.server.is_current(client_id).then(|| Connected {
            history: self.history(),
            events: self.events.subscribe(),
            client_id,
        })
    }

    pub async fn admit(&mut self, text: &str) -> anyhow::Result<()> {
        match self.server.check_submit(text)? {
            Admission::Start(text) => self.begin_turn(text).await,
            Admission::Queue(text) => {
                let queued = self.server.queue(Incoming::user(text));
                self.emit(queued);
                Ok(())
            }
        }
    }

    pub fn has_message_next(&self) -> bool {
        self.server.has_message_next()
    }

    // A queued message joins the conversation even if saving it fails, like the agent's own output.
    pub async fn insert_queued(&mut self) -> anyhow::Result<()> {
        while let Some((incoming, inserted)) = self.server.take_queued() {
            let saved = self.session.push(message_for(incoming)).await;
            self.emit(inserted);
            saved.context("saving session")?;
        }
        Ok(())
    }

    pub fn delegate(
        &mut self,
        peer: &str,
        text: &str,
    ) -> Result<(), ui_protocol::delegations::Refusal> {
        self.delegations.ask(peer, text)
    }

    pub fn is_delegated(&self, peer: &str) -> bool {
        self.delegations.is_asked(peer)
    }

    pub fn has_pending_wake_ups(&self) -> bool {
        self.wake_ups.has_pending()
    }

    pub fn outstanding_among(&self, peers: &[String]) -> Vec<String> {
        let asked = peers.iter().filter(|peer| self.is_delegated(peer));
        asked.cloned().collect()
    }

    fn waited(&self, peers: &[String]) -> Option<Waited> {
        let outstanding = self.outstanding_among(peers);
        if outstanding.is_empty() {
            Some(Waited::Answered)
        } else if self.server.has_queued_from_user() {
            Some(Waited::Interrupted { outstanding })
        } else {
            None
        }
    }

    async fn request_reset(&mut self) -> anyhow::Result<()> {
        match self.server.check_reset()? {
            ResetAdmission::Now => self.clear().await,
            ResetAdmission::Queue => {
                let queued = self.server.queue_reset();
                self.emit(queued);
                Ok(())
            }
        }
    }

    pub async fn apply_queued_reset(&mut self) -> anyhow::Result<()> {
        if !self.server.take_reset() {
            return Ok(());
        }
        self.clear().await
    }

    // The history goes out even when clearing fails, so clients stop showing the reset as queued.
    async fn clear(&mut self) -> anyhow::Result<()> {
        let cleared = self.session.clear().await.context("clearing session");
        self.emit(self.history());
        cleared
    }

    fn deliver(&mut self, reply: Option<Reply>) {
        if let Some(Reply { peer, answer }) = reply {
            let text = crate::peer::reply_text(answer);
            let queued = self.server.queue(Incoming::from_peer(peer, text));
            self.emit(queued);
        }
    }

    async fn begin_turn(&mut self, text: &str) -> anyhow::Result<()> {
        self.session
            .push_or_undo(Message::user_text(text))
            .await
            .context("saving session")?;
        let started = self.server.start_turn(text);
        self.emit(started);
        Ok(())
    }

    pub fn apply_stream_event(&mut self, event: StreamEvent) {
        let message = match event {
            StreamEvent::BlockStart(kind) => self.server.block_started(kind),
            StreamEvent::Delta(text) => self.server.delta(text),
            StreamEvent::Notice(text) => ServerMsg::Notice { text },
        };
        self.emit(message);
    }

    pub async fn commit_assistant_output(&mut self, content: Vec<Content>) -> anyhow::Result<()> {
        self.server.output_saved();
        if content.is_empty() {
            return Ok(());
        }
        self.commit(Message::assistant(content)).await
    }

    pub async fn commit(&mut self, message: Message) -> anyhow::Result<()> {
        self.session.push(message).await.context("saving session")
    }

    pub fn finish_turn(&mut self) {
        let done = self.server.finish_turn();
        self.emit(done);
    }

    // Refusing new messages as a detach does means none arrives that the shutdown would then drop.
    pub fn shut_down(&mut self, shutdown: Shutdown) {
        self.shutdown = Some(shutdown);
        self.server.detach();
        self.notice(shutdown.to_string());
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.is_some()
    }

    pub fn report_error(&self, message: String) {
        self.emit(ServerMsg::Error { message });
    }

    pub fn notice(&self, text: String) {
        self.emit(ServerMsg::Notice { text });
    }

    // Only the agent asks, and only between turns, so a busy hub or a queued message means a turn is waiting to run.
    // A detached runner still waits for the replies and wake-ups it asked for, and reads them, before it stops.
    fn pending_work(&self) -> Option<Work> {
        if let Some(shutdown) = self.shutdown {
            Some(Work::Stop(Ending::Shutdown(shutdown)))
        } else if self.server.is_busy() || self.server.has_message_next() {
            Some(Work::Turn)
        } else if self.server.has_reset_next() {
            Some(Work::Reset)
        } else if self.server.is_detached() && !self.is_waiting_for_anything() {
            Some(Work::Stop(Ending::Detached))
        } else {
            None
        }
    }

    fn is_waiting_for_anything(&self) -> bool {
        self.delegations.has_outstanding() || self.wake_ups.has_pending()
    }

    fn history(&self) -> ServerMsg {
        self.server.history(self.session.entries())
    }

    fn emit(&self, message: ServerMsg) {
        self.events.send(message);
    }
}

fn message_for(incoming: Incoming) -> Message {
    if incoming.is_from_user() {
        Message::user_text(incoming.text)
    } else {
        Message::from_peer(incoming.from, incoming.text)
    }
}

#[cfg(test)]
pub fn test_hub(messages: Vec<Message>) -> (&'static Hub, crate::platform::store::StoreSpy) {
    let (session, store) = crate::session::test_session(messages);
    (Hub::start(session, EVENT_BACKLOG), store)
}

#[cfg(test)]
pub fn drain(events: &mut Receiver<'static, ServerMsg>) -> Vec<ServerMsg> {
    std::iter::from_fn(|| events.try_recv())
        .filter_map(Result::ok)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui_protocol::{Block, BlockKind, Entry, Pending, Role};

    use super::*;
    use crate::platform::store::StoreSpy;

    fn saving_ok(store: &StoreSpy) {
        store.append.returns.set_fn(|_| Ok(()));
    }

    async fn busy_hub() -> (&'static Hub, StoreSpy, Receiver<'static, ServerMsg>) {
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
    async fn submit_refuses_blank_text() {
        let (hub, _store) = test_hub(vec![]);
        let error = hub.submit("   ").await.unwrap_err();
        assert_eq!(error.to_string(), "The message is empty.");
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(next_work_soon(hub).await, None);
    }

    #[tokio::test]
    async fn submit_while_busy_queues_the_message_unsaved() {
        let (hub, _store, mut events) = busy_hub().await;
        hub.submit(" again ").await.unwrap();
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Queued(Pending::user("again"))]
        );
        assert_eq!(hub.lock().await.messages().len(), 1);
        let ServerMsg::History { queued, .. } = history_of(hub).await else {
            panic!()
        };
        assert_eq!(queued, [Pending::user("again")]);
    }

    #[tokio::test]
    async fn queued_messages_are_inserted_in_order_and_saved() {
        let (hub, _store, mut events) = busy_hub().await;
        hub.submit("a").await.unwrap();
        hub.submit("b").await.unwrap();
        drain(&mut events);
        hub.lock().await.insert_queued().await.unwrap();
        assert_eq!(
            drain(&mut events),
            [
                ServerMsg::Inserted(Incoming::user("a")),
                ServerMsg::Inserted(Incoming::user("b"))
            ]
        );
        let texts = [
            Message::user_text("go"),
            Message::user_text("a"),
            Message::user_text("b"),
        ];
        assert_eq!(hub.lock().await.messages(), texts);
        assert!(!hub.lock().await.has_message_next());
    }

    #[tokio::test]
    async fn a_queued_message_that_fails_to_save_still_joins_the_conversation() {
        let (hub, store, mut events) = busy_hub().await;
        hub.submit("a").await.unwrap();
        drain(&mut events);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        let error = hub.lock().await.insert_queued().await.unwrap_err();
        assert_eq!(format!("{error:#}"), "saving session: disk full");
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Inserted(Incoming::user("a"))]
        );
        assert_eq!(hub.lock().await.messages().len(), 2);
    }

    #[tokio::test]
    async fn messages_left_queued_after_a_turn_are_work() {
        let (hub, _store, _) = busy_hub().await;
        hub.submit("next").await.unwrap();
        hub.lock().await.finish_turn();
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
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

    async fn delegated_hub() -> (&'static Hub, Receiver<'static, ServerMsg>) {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let events = hub.lock().await.connect_client().events;
        hub.lock().await.delegate("helper", "do it").unwrap();
        (hub, events)
    }

    fn reply(text: &str) -> ServerMsg {
        ServerMsg::Queued(Pending::Message(Incoming::from_peer("helper", text)))
    }

    #[tokio::test]
    async fn a_detached_runner_waits_for_the_replies_it_asked_for() {
        let (hub, _) = delegated_hub().await;
        hub.detach().await;
        assert_eq!(next_work_soon(hub).await, None);
        hub.peer_lost("helper").await;
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
        hub.lock().await.insert_queued().await.unwrap();
        hub.lock().await.finish_turn();
        assert_eq!(
            next_work_soon(hub).await,
            Some(Work::Stop(Ending::Detached))
        );
    }

    #[tokio::test]
    async fn a_reply_wakes_an_agent_waiting_for_work() {
        let (hub, _) = delegated_hub().await;
        let waiting = tokio::spawn(hub.next_work());
        tokio::task::yield_now().await;
        hub.peer_expired("helper").await;
        assert_eq!(waiting.await.unwrap(), Work::Turn);
    }

    fn wake_up(note: &str) -> WakeUp {
        WakeUp {
            after: Duration::from_secs(30),
            note: note.into(),
        }
    }

    #[tokio::test]
    async fn a_wake_up_is_requested_once_and_pending_until_it_fires() {
        let (hub, _) = test_hub(vec![]);
        hub.schedule_wake_up(wake_up("look again")).await.unwrap();
        assert!(hub.lock().await.has_pending_wake_ups());
        assert_eq!(hub.next_wake_up_request().await, wake_up("look again"));
        let again = tokio::time::timeout(Duration::from_millis(10), hub.next_wake_up_request());
        assert!(again.await.is_err());
        hub.wake_up(&wake_up("look again")).await;
        assert!(!hub.lock().await.has_pending_wake_ups());
    }

    #[tokio::test]
    async fn a_wake_up_request_wakes_whoever_waits_for_one() {
        let (hub, _) = test_hub(vec![]);
        let waiting = tokio::spawn(hub.next_wake_up_request());
        tokio::task::yield_now().await;
        hub.schedule_wake_up(wake_up("now")).await.unwrap();
        assert_eq!(waiting.await.unwrap(), wake_up("now"));
    }

    #[tokio::test]
    async fn too_many_wake_ups_are_refused() {
        let (hub, _) = test_hub(vec![]);
        for _ in 0..crate::wake_ups::MAX_PENDING {
            hub.schedule_wake_up(wake_up("")).await.unwrap();
        }
        let refused = hub.schedule_wake_up(wake_up("")).await;
        assert_eq!(refused, Err(TooMany));
    }

    #[tokio::test]
    async fn a_fired_wake_up_is_queued_from_the_timer_and_wakes_the_agent() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        let mut events = hub.lock().await.connect_client().events;
        hub.schedule_wake_up(wake_up("look again")).await.unwrap();
        let waiting = tokio::spawn(hub.next_work());
        tokio::task::yield_now().await;
        hub.wake_up(&wake_up("look again")).await;
        assert_eq!(waiting.await.unwrap(), Work::Turn);
        let text = crate::wake_ups::message(&wake_up("look again"));
        let from_timer = Incoming::from_peer(crate::wake_ups::SENDER, text);
        assert_eq!(
            drain(&mut events),
            [ServerMsg::Queued(Pending::Message(from_timer))]
        );
    }

    #[tokio::test]
    async fn a_detached_runner_waits_for_its_wake_ups() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        hub.schedule_wake_up(wake_up("later")).await.unwrap();
        hub.detach().await;
        assert_eq!(next_work_soon(hub).await, None);
        hub.wake_up(&wake_up("later")).await;
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
        hub.lock().await.insert_queued().await.unwrap();
        hub.lock().await.finish_turn();
        assert_eq!(
            next_work_soon(hub).await,
            Some(Work::Stop(Ending::Detached))
        );
    }

    #[tokio::test]
    async fn pending_work_is_reported_without_waiting() {
        let (hub, store) = test_hub(vec![]);
        saving_ok(&store);
        assert_eq!(hub.pending_work().await, None);
        hub.submit("go").await.unwrap();
        assert_eq!(hub.pending_work().await, Some(Work::Turn));
    }

    #[tokio::test]
    async fn a_peer_that_cannot_be_reached_fails_the_request() {
        let (hub, mut events) = delegated_hub().await;
        hub.peer_unreachable("helper", "connection refused").await;
        assert_eq!(
            drain(&mut events),
            [reply(
                "[Your request failed: it could not be reached: connection refused.]"
            )]
        );
        assert!(!hub.lock().await.is_delegated("helper"));
    }

    #[tokio::test]
    async fn the_same_peer_cannot_be_asked_twice_at_once() {
        let (hub, _) = delegated_hub().await;
        let refused = hub.lock().await.delegate("helper", "more");
        assert_eq!(
            refused,
            Err(ui_protocol::delegations::Refusal::AlreadyAsked)
        );
    }

    #[tokio::test]
    async fn messages_from_the_peer_are_answered_with_what_to_send_it() {
        let (hub, mut events) = delegated_hub().await;
        let history = ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        };
        assert_eq!(
            hub.peer_message("helper", &history).await,
            [ClientMsg::Reset]
        );
        assert!(drain(&mut events).is_empty());
    }

    #[tokio::test]
    async fn an_inserted_reply_is_saved_marked_with_its_sender() {
        let (hub, mut events) = delegated_hub().await;
        hub.peer_lost("helper").await;
        hub.lock().await.insert_queued().await.unwrap();
        let text = "[Your request failed: the connection to it was lost before it answered.]";
        assert_eq!(
            hub.lock().await.messages(),
            [Message::from_peer("helper", text)]
        );
        let inserted = ServerMsg::Inserted(Incoming::from_peer("helper", text));
        assert_eq!(drain(&mut events), [reply(text), inserted]);
    }

    fn names(peers: &[&str]) -> Vec<String> {
        peers.iter().map(|&peer| peer.into()).collect()
    }

    async fn wait_soon(hub: &'static Hub, peers: &[&str]) -> Option<Waited> {
        let peers = names(peers);
        tokio::time::timeout(Duration::from_millis(10), hub.wait_for_answers(&peers))
            .await
            .ok()
    }

    #[tokio::test]
    async fn only_peers_still_asked_are_outstanding() {
        let (hub, _) = delegated_hub().await;
        let outstanding = hub
            .lock()
            .await
            .outstanding_among(&names(&["other", "helper"]));
        assert_eq!(outstanding, ["helper"]);
    }

    #[tokio::test]
    async fn waiting_for_peers_not_asked_ends_at_once() {
        let (hub, _) = delegated_hub().await;
        assert_eq!(wait_soon(hub, &["other"]).await, Some(Waited::Answered));
    }

    #[tokio::test]
    async fn waiting_ends_when_the_peer_answers_and_not_before() {
        let (hub, _) = delegated_hub().await;
        assert_eq!(wait_soon(hub, &["helper"]).await, None);
        let peers = names(&["helper"]);
        let waiting = tokio::spawn(async move { hub.wait_for_answers(&peers).await });
        tokio::task::yield_now().await;
        hub.peer_expired("helper").await;
        assert_eq!(waiting.await.unwrap(), Waited::Answered);
    }

    #[tokio::test]
    async fn a_message_from_the_user_interrupts_the_wait() {
        let (hub, _) = delegated_hub().await;
        hub.submit("go").await.unwrap();
        hub.submit("stop").await.unwrap();
        let interrupted = Waited::Interrupted {
            outstanding: names(&["helper"]),
        };
        assert_eq!(wait_soon(hub, &["helper"]).await, Some(interrupted));
    }

    #[tokio::test]
    async fn shutting_down_stops_the_agent_before_the_turn_or_queue() {
        let (hub, _store, mut events) = busy_hub().await;
        hub.submit("next").await.unwrap();
        drain(&mut events);
        hub.lock().await.shut_down(Shutdown::Stop);
        assert!(hub.lock().await.is_shutting_down());
        let stopped = Work::Stop(Ending::Shutdown(Shutdown::Stop));
        assert_eq!(next_work_soon(hub).await, Some(stopped));
        let notice = ServerMsg::Notice {
            text: "Shutting down.".into(),
        };
        assert_eq!(drain(&mut events), [notice]);
    }

    #[tokio::test]
    async fn shutting_down_refuses_new_messages() {
        let (hub, _) = test_hub(vec![]);
        hub.lock().await.shut_down(Shutdown::Stop);
        assert!(hub.submit("late").await.is_err());
        assert!(hub.lock().await.messages().is_empty());
    }

    #[tokio::test]
    async fn a_hub_starts_without_shutting_down() {
        let (hub, _) = test_hub(vec![]);
        assert!(!hub.lock().await.is_shutting_down());
    }

    #[tokio::test]
    async fn a_reset_from_the_user_interrupts_the_wait() {
        let (hub, _) = delegated_hub().await;
        hub.submit("go").await.unwrap();
        hub.reset().await.unwrap();
        let interrupted = Waited::Interrupted {
            outstanding: names(&["helper"]),
        };
        assert_eq!(wait_soon(hub, &["helper"]).await, Some(interrupted));
    }

    fn empty_history() -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        }
    }

    #[tokio::test]
    async fn a_reset_while_idle_clears_the_conversation_at_once() {
        let (hub, store) = test_hub(vec![Message::user_text("old")]);
        store.clear.returns.set([Ok(())]);
        let mut events = hub.lock().await.connect_client().events;
        hub.reset().await.unwrap();
        assert_eq!(drain(&mut events), [empty_history()]);
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(next_work_soon(hub).await, None);
    }

    #[tokio::test]
    async fn a_reset_while_busy_waits_for_the_turn_to_end() {
        let (hub, _store, mut events) = busy_hub().await;
        hub.reset().await.unwrap();
        assert_eq!(drain(&mut events), [ServerMsg::Queued(Pending::Reset)]);
        assert_eq!(hub.lock().await.messages().len(), 1);
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
        hub.lock().await.finish_turn();
        assert_eq!(next_work_soon(hub).await, Some(Work::Reset));
    }

    #[tokio::test]
    async fn a_queued_reset_clears_the_conversation_and_lets_later_messages_through() {
        let (hub, store, mut events) = busy_hub().await;
        store.clear.returns.set([Ok(())]);
        hub.reset().await.unwrap();
        hub.submit("after").await.unwrap();
        hub.lock().await.finish_turn();
        drain(&mut events);
        hub.lock().await.apply_queued_reset().await.unwrap();
        let history = ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![Pending::user("after")],
        };
        assert_eq!(drain(&mut events), [history]);
        assert!(hub.lock().await.messages().is_empty());
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
    }

    #[tokio::test]
    async fn applying_with_no_reset_ready_does_nothing() {
        let (hub, _store, mut events) = busy_hub().await;
        hub.reset().await.unwrap();
        drain(&mut events);
        hub.lock().await.apply_queued_reset().await.unwrap();
        assert!(drain(&mut events).is_empty());
        assert_eq!(hub.lock().await.messages().len(), 1);
    }

    #[tokio::test]
    async fn a_queued_reset_that_cannot_clear_still_leaves_the_queue() {
        let (hub, store, mut events) = busy_hub().await;
        store.clear.returns.set([Err(anyhow::anyhow!("read-only"))]);
        hub.reset().await.unwrap();
        hub.lock().await.finish_turn();
        drain(&mut events);
        let error = hub.lock().await.apply_queued_reset().await.unwrap_err();
        assert_eq!(format!("{error:#}"), "clearing session: read-only");
        let ServerMsg::History {
            entries, queued, ..
        } = &drain(&mut events)[0]
        else {
            panic!("the history goes out")
        };
        assert_eq!(entries.len(), 1);
        assert!(queued.is_empty());
        assert_eq!(next_work_soon(hub).await, None);
    }

    #[tokio::test]
    async fn a_reset_once_detached_is_refused() {
        let (hub, _) = test_hub(vec![]);
        hub.detach().await;
        let error = hub.reset().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "The runner is finishing its last turn and will then stop."
        );
    }

    #[tokio::test]
    async fn detaching_while_idle_stops_the_agent() {
        let (hub, _) = test_hub(vec![]);
        hub.detach().await;
        assert_eq!(
            next_work_soon(hub).await,
            Some(Work::Stop(Ending::Detached))
        );
    }

    #[tokio::test]
    async fn detaching_wakes_an_agent_waiting_for_work() {
        let (hub, _) = test_hub(vec![]);
        let waiting = tokio::spawn(hub.next_work());
        tokio::task::yield_now().await;
        hub.detach().await;
        assert_eq!(waiting.await.unwrap(), Work::Stop(Ending::Detached));
    }

    #[tokio::test]
    async fn turn_submitted_before_detaching_still_runs_first() {
        let (hub, _store, _) = busy_hub().await;
        hub.detach().await;
        assert_eq!(next_work_soon(hub).await, Some(Work::Turn));
        hub.lock().await.finish_turn();
        assert_eq!(
            next_work_soon(hub).await,
            Some(Work::Stop(Ending::Detached))
        );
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
                    from: Default::default(),
                    role: Role::User,
                    blocks: vec![Block::text("q")]
                }],
                busy: false,
                queued: vec![],
            }
        );
    }

    #[tokio::test]
    async fn history_includes_streaming_output() {
        let (hub, _, _) = busy_hub().await;
        hub.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
        hub.emit(StreamEvent::Delta("par".into())).await;
        let ServerMsg::History { entries, busy, .. } = history_of(hub).await else {
            panic!()
        };
        assert!(busy);
        assert_eq!(
            entries.last().unwrap(),
            &Entry {
                from: Default::default(),
                role: Role::Assistant,
                blocks: vec![Block::text("par")]
            }
        );
    }

    #[tokio::test]
    async fn history_while_busy_without_output_has_no_empty_entry() {
        let (hub, _, _) = busy_hub().await;
        let ServerMsg::History { entries, busy, .. } = history_of(hub).await else {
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
        let ServerMsg::History { entries, busy, .. } = history_of(hub).await else {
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
        hub.lock().await.finish_turn();
        assert_eq!(drain(&mut events), [ServerMsg::TurnDone]);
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
        assert_eq!(first.events.try_recv(), Some(Ok(ServerMsg::Replaced)));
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
        let mut resynced = hub.lock().await.resync(client_id).unwrap();
        hub.lock().await.notice("after".into());
        assert_eq!(resynced.client_id, client_id);
        assert!(matches!(
            resynced.history,
            ServerMsg::History { busy: true, .. }
        ));
        assert_eq!(
            drain(&mut resynced.events),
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
        assert!(hub.lock().await.resync(first).is_none());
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
