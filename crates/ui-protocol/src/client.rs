use core::fmt::{Display, Formatter};

use crate::{ClientMsg, ServerMsg};

#[derive(Debug, Default)]
pub struct Client {
    phase: Phase,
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

    pub fn receive(&mut self, message: &ServerMsg) {
        match message {
            ServerMsg::History { busy: true, .. } | ServerMsg::TurnStarted { .. } => {
                self.enter(Phase::Running)
            }
            ServerMsg::History { busy: false, .. } | ServerMsg::TurnDone => self.enter(Phase::Idle),
            ServerMsg::Error { .. } => self.refused(),
            ServerMsg::Replaced => self.phase = Phase::Replaced,
            ServerMsg::BlockStart { .. } | ServerMsg::Delta { .. } | ServerMsg::Notice { .. } => {}
        }
    }

    pub fn disconnected(&mut self) {
        self.enter(Phase::Connecting);
    }

    fn check_ready(&self) -> Result<(), Refusal> {
        match self.phase {
            Phase::Idle => Ok(()),
            Phase::Connecting => Err(Refusal::NotConnected),
            Phase::Requested | Phase::Running => Err(Refusal::Busy),
            Phase::Replaced => Err(Refusal::Replaced),
        }
    }

    // An error mid-turn (say, a failed save) does not end the turn; only the answer to our own request does.
    fn refused(&mut self) {
        if self.phase == Phase::Requested {
            self.phase = Phase::Idle;
        }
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
            Self::Busy => "the agent is still working on the previous message",
            Self::Replaced => "another client took over the session",
        })
    }
}

impl core::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::BlockKind;

    fn history(busy: bool) -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy,
        }
    }

    fn error() -> ServerMsg {
        ServerMsg::Error {
            message: "e".into(),
        }
    }

    fn after(mut client: Client, messages: &[ServerMsg]) -> Client {
        messages.iter().for_each(|message| client.receive(message));
        client
    }

    fn idle() -> Client {
        after(Client::default(), &[history(false)])
    }

    fn requested() -> Client {
        let mut client = idle();
        client.submit("hi").unwrap();
        client
    }

    fn running() -> Client {
        after(requested(), &[ServerMsg::TurnStarted { text: "hi".into() }])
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
    fn history_syncs_idle_or_running() {
        assert_eq!(idle().phase(), Phase::Idle);
        let synced_busy = after(Client::default(), &[history(true)]);
        assert_eq!(synced_busy.phase(), Phase::Running);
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
        assert_eq!(running().phase(), Phase::Running);
        let done = after(running(), &[ServerMsg::TurnDone]);
        assert_eq!(done.phase(), Phase::Idle);
    }

    #[test]
    fn error_answering_our_request_is_a_refusal() {
        assert_eq!(after(requested(), &[error()]).phase(), Phase::Idle);
    }

    #[test]
    fn error_mid_turn_keeps_the_turn_running() {
        assert_eq!(after(running(), &[error()]).phase(), Phase::Running);
    }

    #[test]
    fn error_after_replacement_keeps_it_replaced() {
        assert_eq!(after(replaced(), &[error()]).phase(), Phase::Replaced);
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
    fn replacement_is_final() {
        let messages = [ServerMsg::Replaced, history(true), ServerMsg::TurnDone];
        let mut client = after(running(), &messages);
        client.disconnected();
        assert_eq!(client.phase(), Phase::Replaced);
    }

    #[test]
    fn disconnecting_waits_for_fresh_history() {
        let mut client = running();
        client.disconnected();
        assert_eq!(client.phase(), Phase::Connecting);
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
