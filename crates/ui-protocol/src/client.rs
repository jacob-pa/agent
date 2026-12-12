use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use crate::{ClientMsg, Pending, ServerMsg};

#[derive(Debug, Default)]
pub struct Client {
    phase: Phase,
    waiting: bool,
    queued: Vec<Pending>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Connecting,
    Idle,
    Running,
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Blank,
    NotConnected,
    Waiting,
    Replaced,
}

impl Client {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    pub fn is_busy(&self) -> bool {
        self.waiting || self.phase == Phase::Running
    }

    pub fn queued(&self) -> &[Pending] {
        &self.queued
    }

    pub fn submit(&mut self, text: &str) -> Result<ClientMsg, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Blank);
        }
        self.request(ClientMsg::UserMessage { text: text.into() })
    }

    // The runner answers with the empty history if it resets at once, or with `Queued` if it is busy.
    pub fn reset(&mut self) -> Result<ClientMsg, Refusal> {
        self.request(ClientMsg::Reset)
    }

    fn request(&mut self, message: ClientMsg) -> Result<ClientMsg, Refusal> {
        self.check_ready()?;
        self.waiting = true;
        Ok(message)
    }

    pub fn receive(&mut self, message: &ServerMsg) {
        match message {
            ServerMsg::History { busy, queued, .. } => self.synced(*busy, queued),
            ServerMsg::TurnStarted { .. } => self.turn_started(),
            ServerMsg::Queued(pending) => self.queue(pending),
            ServerMsg::Inserted(_) => self.inserted(),
            ServerMsg::Refused { .. } => self.waiting = false,
            ServerMsg::TurnDone => self.enter(Phase::Idle),
            ServerMsg::Replaced => self.replaced(),
            ServerMsg::BlockStart { .. }
            | ServerMsg::Delta { .. }
            | ServerMsg::Notice { .. }
            | ServerMsg::Error { .. } => {}
        }
    }

    pub fn disconnected(&mut self) {
        self.enter(Phase::Connecting);
        self.waiting = false;
    }

    fn check_ready(&self) -> Result<(), Refusal> {
        match self.phase {
            Phase::Connecting => Err(Refusal::NotConnected),
            Phase::Replaced => Err(Refusal::Replaced),
            Phase::Idle | Phase::Running if self.waiting => Err(Refusal::Waiting),
            Phase::Idle | Phase::Running => Ok(()),
        }
    }

    // A resent history holds any request of ours the runner took, so nothing is left waiting.
    fn synced(&mut self, busy: bool, queued: &[Pending]) {
        self.enter(if busy { Phase::Running } else { Phase::Idle });
        self.waiting = false;
        self.queued = queued.to_vec();
    }

    fn turn_started(&mut self) {
        self.enter(Phase::Running);
        self.waiting = false;
    }

    fn queue(&mut self, pending: &Pending) {
        self.queued.push(pending.clone());
        self.waiting = false;
    }

    fn inserted(&mut self) {
        if !self.queued.is_empty() {
            self.queued.remove(0);
        }
        self.enter(Phase::Running);
    }

    fn replaced(&mut self) {
        self.phase = Phase::Replaced;
        self.waiting = false;
    }

    fn enter(&mut self, phase: Phase) {
        if self.phase != Phase::Replaced {
            self.phase = phase;
        }
    }
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Blank => "the message is empty",
            Self::NotConnected => "not connected to the runner yet",
            Self::Waiting => "the runner has not yet taken the previous message",
            Self::Replaced => "another client took over the session",
        })
    }
}

impl core::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::{BlockKind, Incoming};

    fn texts(queued: &[Pending]) -> Vec<&str> {
        queued
            .iter()
            .map(|pending| {
                pending
                    .message()
                    .map_or("<reset>", |incoming| &incoming.text)
            })
            .collect()
    }

    fn history(busy: bool, queued: &[&str]) -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy,
            queued: queued.iter().copied().map(Pending::user).collect(),
        }
    }

    fn queued(text: &str) -> ServerMsg {
        ServerMsg::Queued(Pending::user(text))
    }

    fn inserted(text: &str) -> ServerMsg {
        ServerMsg::Inserted(Incoming::user(text))
    }

    fn after(mut client: Client, messages: &[ServerMsg]) -> Client {
        messages.iter().for_each(|message| client.receive(message));
        client
    }

    fn idle() -> Client {
        after(Client::default(), &[history(false, &[])])
    }

    fn waiting(client: Client) -> Client {
        let mut client = client;
        client.submit("hi").unwrap();
        client
    }

    fn running() -> Client {
        after(
            waiting(idle()),
            &[ServerMsg::TurnStarted { text: "hi".into() }],
        )
    }

    fn replaced() -> Client {
        after(idle(), &[ServerMsg::Replaced])
    }

    #[test]
    fn starts_connecting_and_refuses_to_submit() {
        let mut client = Client::default();
        assert_eq!(client.phase(), Phase::Connecting);
        assert_eq!(client.submit("hi"), Err(Refusal::NotConnected));
    }

    #[test]
    fn history_syncs_idle_or_running_with_the_queue() {
        assert_eq!(idle().phase(), Phase::Idle);
        let synced_busy = after(Client::default(), &[history(true, &["a", "b"])]);
        assert_eq!(synced_busy.phase(), Phase::Running);
        assert_eq!(texts(synced_busy.queued()), ["a", "b"]);
    }

    #[test]
    fn submitting_trims_the_text_and_waits_for_an_answer() {
        let mut client = idle();
        let message = client.submit("  hi \n");
        assert_eq!(message, Ok(ClientMsg::UserMessage { text: "hi".into() }));
        assert!(client.is_waiting());
        assert_eq!(client.phase(), Phase::Idle);
    }

    #[test]
    fn blank_text_is_refused_without_waiting() {
        let mut client = idle();
        assert_eq!(client.submit(" \n"), Err(Refusal::Blank));
        assert!(!client.is_waiting());
    }

    #[test]
    fn a_running_turn_does_not_stop_a_submission() {
        let mut client = running();
        assert!(client.submit("more").is_ok());
        assert!(client.is_waiting());
    }

    #[test]
    fn one_request_waits_for_its_answer_before_the_next() {
        assert_eq!(waiting(idle()).submit("again"), Err(Refusal::Waiting));
        assert_eq!(waiting(running()).submit("again"), Err(Refusal::Waiting));
    }

    #[test]
    fn a_reset_is_a_request_that_waits_for_its_answer() {
        let mut client = running();
        assert_eq!(client.reset(), Ok(ClientMsg::Reset));
        assert!(client.is_waiting());
        assert_eq!(client.reset(), Err(Refusal::Waiting));
        assert_eq!(client.submit("more"), Err(Refusal::Waiting));
    }

    #[test]
    fn a_reset_is_refused_before_connecting_and_once_replaced() {
        assert_eq!(Client::default().reset(), Err(Refusal::NotConnected));
        assert_eq!(replaced().reset(), Err(Refusal::Replaced));
    }

    #[test]
    fn a_queued_reset_answers_the_request_and_joins_the_queue() {
        let mut client = running();
        client.reset().unwrap();
        let client = after(client, &[ServerMsg::Queued(Pending::Reset)]);
        assert!(!client.is_waiting());
        assert_eq!(texts(client.queued()), ["<reset>"]);
    }

    #[test]
    fn the_empty_history_after_a_reset_answers_it() {
        let mut client = idle();
        client.reset().unwrap();
        let client = after(client, &[history(false, &[])]);
        assert!(!client.is_waiting());
        assert!(client.queued().is_empty());
    }

    #[test]
    fn replaced_client_refuses_to_submit() {
        assert_eq!(replaced().submit("hi"), Err(Refusal::Replaced));
    }

    #[test]
    fn a_started_turn_answers_the_request() {
        let client = running();
        assert_eq!(client.phase(), Phase::Running);
        assert!(!client.is_waiting());
    }

    #[test]
    fn a_queued_message_answers_the_request_and_joins_the_queue() {
        let client = after(waiting(running()), &[queued("more")]);
        assert!(!client.is_waiting());
        assert_eq!(texts(client.queued()), ["more"]);
        assert_eq!(client.phase(), Phase::Running);
    }

    #[test]
    fn an_inserted_message_leaves_the_queue() {
        let client = after(running(), &[queued("a"), queued("b"), inserted("a")]);
        assert_eq!(texts(client.queued()), ["b"]);
    }

    #[test]
    fn an_inserted_message_can_start_a_turn() {
        let done = after(running(), &[queued("a"), ServerMsg::TurnDone]);
        assert_eq!(done.phase(), Phase::Idle);
        let started = after(done, &[inserted("a")]);
        assert_eq!(started.phase(), Phase::Running);
        assert!(started.queued().is_empty());
    }

    #[test]
    fn an_insertion_with_nothing_queued_still_runs_the_turn() {
        assert_eq!(after(idle(), &[inserted("a")]).phase(), Phase::Running);
    }

    #[test]
    fn a_turn_runs_from_start_to_done() {
        let done = after(running(), &[ServerMsg::TurnDone]);
        assert_eq!(done.phase(), Phase::Idle);
        assert!(!done.is_busy());
    }

    #[test]
    fn a_refusal_ends_the_wait_but_not_the_turn() {
        let refused = ServerMsg::Refused {
            message: "r".into(),
        };
        let client = after(waiting(running()), &[refused]);
        assert!(!client.is_waiting());
        assert_eq!(client.phase(), Phase::Running);
    }

    #[test]
    fn an_error_while_waiting_is_not_an_answer() {
        let error = ServerMsg::Error {
            message: "saving session".into(),
        };
        assert!(after(waiting(running()), &[error]).is_waiting());
    }

    #[test]
    fn a_resent_history_ends_the_wait() {
        let client = after(waiting(running()), &[history(true, &["hi"])]);
        assert!(!client.is_waiting());
        assert_eq!(texts(client.queued()), ["hi"]);
    }

    #[test]
    fn streamed_output_and_notices_change_nothing() {
        let streamed = [
            ServerMsg::BlockStart {
                kind: BlockKind::Text,
            },
            ServerMsg::Delta { text: "x".into() },
            ServerMsg::Notice { text: "n".into() },
        ];
        assert_eq!(after(running(), &streamed).phase(), Phase::Running);
    }

    #[test]
    fn replacement_is_final_and_ends_the_wait() {
        let messages = [ServerMsg::Replaced, history(true, &[]), ServerMsg::TurnDone];
        let mut client = after(waiting(running()), &messages);
        client.disconnected();
        assert_eq!(client.phase(), Phase::Replaced);
        assert!(!client.is_waiting());
    }

    #[test]
    fn disconnecting_waits_for_fresh_history() {
        let mut client = waiting(running());
        client.disconnected();
        assert_eq!(client.phase(), Phase::Connecting);
        assert!(!client.is_waiting());
    }

    #[test]
    fn busy_means_waiting_or_running() {
        assert!(!Client::default().is_busy());
        assert!(!idle().is_busy());
        assert!(waiting(idle()).is_busy());
        assert!(running().is_busy());
        assert!(!replaced().is_busy());
    }

    #[test]
    fn refusals_explain_themselves() {
        let text = |refusal: Refusal| alloc::string::ToString::to_string(&refusal);
        assert_eq!(text(Refusal::Blank), "the message is empty");
        assert_eq!(
            text(Refusal::NotConnected),
            "not connected to the runner yet"
        );
        assert_eq!(
            text(Refusal::Waiting),
            "the runner has not yet taken the previous message"
        );
        assert_eq!(
            text(Refusal::Replaced),
            "another client took over the session"
        );
    }
}
