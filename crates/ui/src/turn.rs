use ui_protocol::ServerMsg;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TurnState {
    Idle,
    Requested,
    Running,
}

impl TurnState {
    // An error mid-turn (say, a failed save) does not end the turn; only the reply to our own request does.
    pub fn after(self, msg: &ServerMsg) -> Self {
        match msg {
            ServerMsg::History { busy: true, .. } | ServerMsg::TurnStarted { .. } => {
                TurnState::Running
            }
            ServerMsg::History { busy: false, .. } | ServerMsg::TurnDone { .. } => TurnState::Idle,
            ServerMsg::Error { .. } if self == TurnState::Requested => TurnState::Idle,
            _ => self,
        }
    }

    pub fn is_busy(self) -> bool {
        self != TurnState::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(message: &str) -> ServerMsg {
        ServerMsg::Error {
            message: message.into(),
        }
    }

    #[test]
    fn turn_runs_from_start_to_done() {
        let started = TurnState::Requested.after(&ServerMsg::TurnStarted { text: "hi".into() });
        assert_eq!(started, TurnState::Running);
        assert_eq!(
            started.after(&ServerMsg::TurnDone { stop_reason: None }),
            TurnState::Idle
        );
    }

    #[test]
    fn error_answering_our_request_ends_the_wait() {
        assert_eq!(
            TurnState::Requested.after(&error("disk full")),
            TurnState::Idle
        );
    }

    #[test]
    fn error_mid_turn_keeps_the_turn_running() {
        assert_eq!(
            TurnState::Running.after(&error("saving session")),
            TurnState::Running
        );
    }

    #[test]
    fn history_sets_the_turn_from_the_runner() {
        let history = |busy| ServerMsg::History {
            entries: vec![],
            busy,
        };
        assert_eq!(TurnState::Idle.after(&history(true)), TurnState::Running);
        assert_eq!(TurnState::Running.after(&history(false)), TurnState::Idle);
    }

    #[test]
    fn stream_output_leaves_the_turn_alone() {
        let delta = ServerMsg::Delta { text: "x".into() };
        assert_eq!(TurnState::Running.after(&delta), TurnState::Running);
        assert_eq!(
            TurnState::Running.after(&ServerMsg::Notice { text: "n".into() }),
            TurnState::Running
        );
    }

    #[test]
    fn only_idle_is_not_busy() {
        assert!(!TurnState::Idle.is_busy());
        assert!(TurnState::Requested.is_busy());
        assert!(TurnState::Running.is_busy());
    }

    #[test]
    fn replaced_leaves_the_turn_alone() {
        assert_eq!(
            TurnState::Running.after(&ServerMsg::Replaced),
            TurnState::Running
        );
    }
}
