use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use crate::{BlockKind, ClientMsg, Entry, Role, ServerMsg};

#[derive(Debug, Default)]
pub struct Client {
    phase: Phase,
    block: Option<BlockKind>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Connecting,
    Idle,
    Requested,
    Running,
    Replaced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Synced { entries: Vec<Entry>, busy: bool },
    TurnStarted { text: String },
    Refused { message: String },
    BlockStarted { kind: BlockKind },
    Delta { kind: BlockKind, text: String },
    TurnDone { stop_reason: Option<String> },
    Notice { text: String },
    Error { message: String },
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Blank,
    NotConnected,
    Busy,
    Replaced,
}

impl Client {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Requested | Phase::Running)
    }

    pub fn submit(&mut self, text: &str) -> Result<ClientMsg, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Blank);
        }
        self.check_ready()?;
        self.phase = Phase::Requested;
        Ok(ClientMsg::UserMessage { text: text.into() })
    }

    pub fn receive(&mut self, message: ServerMsg) -> Event {
        match message {
            ServerMsg::History { entries, busy } => self.synced(entries, busy),
            ServerMsg::TurnStarted { text } => self.turn_started(text),
            ServerMsg::BlockStart { kind } => self.block_started(kind),
            ServerMsg::Delta { text } => self.delta(text),
            ServerMsg::TurnDone { stop_reason } => self.turn_done(stop_reason),
            ServerMsg::Notice { text } => Event::Notice { text },
            ServerMsg::Error { message } => self.error(message),
            ServerMsg::Replaced => self.replaced(),
        }
    }

    pub fn disconnected(&mut self) {
        self.enter(Phase::Connecting);
        self.block = None;
    }

    fn check_ready(&self) -> Result<(), Refusal> {
        match self.phase {
            Phase::Idle => Ok(()),
            Phase::Connecting => Err(Refusal::NotConnected),
            Phase::Requested | Phase::Running => Err(Refusal::Busy),
            Phase::Replaced => Err(Refusal::Replaced),
        }
    }

    fn synced(&mut self, entries: Vec<Entry>, busy: bool) -> Event {
        self.enter(if busy { Phase::Running } else { Phase::Idle });
        self.block = streaming_block(&entries).filter(|_| busy);
        Event::Synced { entries, busy }
    }

    fn turn_started(&mut self, text: String) -> Event {
        self.enter(Phase::Running);
        self.block = None;
        Event::TurnStarted { text }
    }

    fn block_started(&mut self, kind: BlockKind) -> Event {
        self.block = Some(kind);
        Event::BlockStarted { kind }
    }

    // The runner always starts a block before its deltas; a stray delta is shown rather than lost.
    fn delta(&self, text: String) -> Event {
        let kind = self.block.unwrap_or(BlockKind::Text);
        Event::Delta { kind, text }
    }

    fn turn_done(&mut self, stop_reason: Option<String>) -> Event {
        self.enter(Phase::Idle);
        self.block = None;
        Event::TurnDone { stop_reason }
    }

    // An error mid-turn (say, a failed save) does not end the turn; only the answer to our own request does.
    fn error(&mut self, message: String) -> Event {
        if self.phase != Phase::Requested {
            return Event::Error { message };
        }
        self.phase = Phase::Idle;
        Event::Refused { message }
    }

    fn replaced(&mut self) -> Event {
        self.phase = Phase::Replaced;
        Event::Replaced
    }

    fn enter(&mut self, phase: Phase) {
        if self.phase != Phase::Replaced {
            self.phase = phase;
        }
    }
}

fn streaming_block(entries: &[Entry]) -> Option<BlockKind> {
    let entry = entries
        .last()
        .filter(|entry| entry.role == Role::Assistant)?;
    entry.blocks.last().map(|block| block.kind)
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Blank => "the message is empty",
            Self::NotConnected => "not connected to the runner yet",
            Self::Busy => "the agent is still working on the previous message",
            Self::Replaced => "another client took over the session",
        })
    }
}

impl core::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Block;

    fn history(entries: Vec<Entry>, busy: bool) -> ServerMsg {
        ServerMsg::History { entries, busy }
    }

    fn idle() -> Client {
        let mut client = Client::default();
        client.receive(history(vec![], false));
        client
    }

    fn requested() -> Client {
        let mut client = idle();
        client.submit("hi").unwrap();
        client
    }

    fn running() -> Client {
        let mut client = requested();
        client.receive(ServerMsg::TurnStarted { text: "hi".into() });
        client
    }

    fn replaced() -> Client {
        let mut client = idle();
        client.receive(ServerMsg::Replaced);
        client
    }

    fn delta(client: &mut Client, text: &str) -> Event {
        client.receive(ServerMsg::Delta { text: text.into() })
    }

    fn assistant(blocks: Vec<Block>) -> Entry {
        Entry {
            role: Role::Assistant,
            blocks,
        }
    }

    fn thinking(text: &str) -> Block {
        Block {
            kind: BlockKind::Thinking,
            text: text.into(),
        }
    }

    #[test]
    fn starts_connecting_and_refuses_to_submit() {
        let mut client = Client::default();
        assert_eq!(client.phase(), Phase::Connecting);
        assert_eq!(client.submit("hi"), Err(Refusal::NotConnected));
    }

    #[test]
    fn history_syncs_idle_or_running() {
        assert_eq!(idle().phase(), Phase::Idle);
        let mut client = Client::default();
        let event = client.receive(history(vec![], true));
        assert_eq!(
            event,
            Event::Synced {
                entries: vec![],
                busy: true
            }
        );
        assert_eq!(client.phase(), Phase::Running);
    }

    #[test]
    fn submitting_trims_the_text_and_waits_for_the_runner() {
        let mut client = idle();
        let message = client.submit("  hi \n");
        assert_eq!(message, Ok(ClientMsg::UserMessage { text: "hi".into() }));
        assert_eq!(client.phase(), Phase::Requested);
    }

    #[test]
    fn blank_text_is_refused_without_changing_phase() {
        let mut client = idle();
        assert_eq!(client.submit(" \n"), Err(Refusal::Blank));
        assert_eq!(client.phase(), Phase::Idle);
    }

    #[test]
    fn busy_clients_refuse_to_submit() {
        assert_eq!(requested().submit("again"), Err(Refusal::Busy));
        assert_eq!(running().submit("again"), Err(Refusal::Busy));
    }

    #[test]
    fn replaced_client_refuses_to_submit() {
        assert_eq!(replaced().submit("hi"), Err(Refusal::Replaced));
    }

    #[test]
    fn a_turn_runs_from_start_to_done() {
        let mut client = requested();
        let started = client.receive(ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(started, Event::TurnStarted { text: "hi".into() });
        assert_eq!(client.phase(), Phase::Running);
        let done = client.receive(ServerMsg::TurnDone {
            stop_reason: Some("end_turn".into()),
        });
        assert_eq!(
            done,
            Event::TurnDone {
                stop_reason: Some("end_turn".into())
            }
        );
        assert_eq!(client.phase(), Phase::Idle);
    }

    #[test]
    fn error_answering_our_request_is_a_refusal() {
        let mut client = requested();
        let event = client.receive(ServerMsg::Error {
            message: "busy".into(),
        });
        assert_eq!(
            event,
            Event::Refused {
                message: "busy".into()
            }
        );
        assert_eq!(client.phase(), Phase::Idle);
    }

    #[test]
    fn error_mid_turn_keeps_the_turn_running() {
        let mut client = running();
        let event = client.receive(ServerMsg::Error {
            message: "saving session".into(),
        });
        assert_eq!(
            event,
            Event::Error {
                message: "saving session".into()
            }
        );
        assert_eq!(client.phase(), Phase::Running);
    }

    #[test]
    fn deltas_carry_the_kind_of_their_block() {
        let mut client = running();
        let started = client.receive(ServerMsg::BlockStart {
            kind: BlockKind::Thinking,
        });
        assert_eq!(
            started,
            Event::BlockStarted {
                kind: BlockKind::Thinking
            }
        );
        assert_eq!(
            delta(&mut client, "hmm"),
            Event::Delta {
                kind: BlockKind::Thinking,
                text: "hmm".into()
            }
        );
    }

    #[test]
    fn a_delta_before_any_block_counts_as_text() {
        assert_eq!(
            delta(&mut running(), "x"),
            Event::Delta {
                kind: BlockKind::Text,
                text: "x".into()
            }
        );
    }

    #[test]
    fn a_new_turn_forgets_the_last_block() {
        let mut client = running();
        client.receive(ServerMsg::BlockStart {
            kind: BlockKind::Thinking,
        });
        client.receive(ServerMsg::TurnStarted {
            text: "next".into(),
        });
        assert!(matches!(
            delta(&mut client, "x"),
            Event::Delta {
                kind: BlockKind::Text,
                ..
            }
        ));
    }

    #[test]
    fn busy_history_resumes_the_streaming_block() {
        let mut client = Client::default();
        client.receive(history(vec![assistant(vec![thinking("thi")])], true));
        assert!(matches!(
            delta(&mut client, "nking"),
            Event::Delta {
                kind: BlockKind::Thinking,
                ..
            }
        ));
    }

    #[test]
    fn idle_history_resumes_no_block() {
        let mut client = Client::default();
        client.receive(history(vec![assistant(vec![thinking("done")])], false));
        assert!(matches!(
            delta(&mut client, "x"),
            Event::Delta {
                kind: BlockKind::Text,
                ..
            }
        ));
    }

    #[test]
    fn busy_history_ending_with_the_user_resumes_no_block() {
        let user = Entry {
            role: Role::User,
            blocks: vec![Block::text("hi")],
        };
        let mut client = Client::default();
        client.receive(history(vec![user], true));
        assert!(matches!(
            delta(&mut client, "x"),
            Event::Delta {
                kind: BlockKind::Text,
                ..
            }
        ));
    }

    #[test]
    fn notices_pass_through() {
        let event = running().receive(ServerMsg::Notice {
            text: "retrying".into(),
        });
        assert_eq!(
            event,
            Event::Notice {
                text: "retrying".into()
            }
        );
    }

    #[test]
    fn replacement_is_final() {
        let mut client = running();
        assert_eq!(client.receive(ServerMsg::Replaced), Event::Replaced);
        client.receive(history(vec![], false));
        client.receive(ServerMsg::TurnDone { stop_reason: None });
        client.disconnected();
        assert_eq!(client.phase(), Phase::Replaced);
    }

    #[test]
    fn a_replaced_client_does_not_refuse_on_errors() {
        let mut client = replaced();
        let event = client.receive(ServerMsg::Error {
            message: "e".into(),
        });
        assert_eq!(
            event,
            Event::Error {
                message: "e".into()
            }
        );
    }

    #[test]
    fn disconnecting_waits_for_fresh_history() {
        let mut client = running();
        client.receive(ServerMsg::BlockStart {
            kind: BlockKind::Thinking,
        });
        client.disconnected();
        assert_eq!(client.phase(), Phase::Connecting);
        assert!(!client.is_busy());
        assert!(matches!(
            delta(&mut client, "x"),
            Event::Delta {
                kind: BlockKind::Text,
                ..
            }
        ));
    }

    #[test]
    fn only_requested_and_running_are_busy() {
        assert!(!Client::default().is_busy());
        assert!(!idle().is_busy());
        assert!(requested().is_busy());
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
            text(Refusal::Busy),
            "the agent is still working on the previous message"
        );
        assert_eq!(
            text(Refusal::Replaced),
            "another client took over the session"
        );
    }
}
