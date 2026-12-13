use alloc::collections::BTreeSet;
use alloc::string::String;

use crate::tool_host::{CallOutcome, HostMsg, RunnerMsg};

#[derive(Debug, Default)]
pub struct Executor {
    running: BTreeSet<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ListTools,
    Run {
        id: u64,
        name: String,
        input_json: String,
    },
    Abort {
        id: u64,
    },
    Refuse(RunnerMsg),
    Ignore,
}

impl Executor {
    pub fn receive(&mut self, message: HostMsg) -> Action {
        match message {
            HostMsg::ListTools => Action::ListTools,
            HostMsg::CallTool {
                id,
                name,
                input_json,
            } => self.start(id, name, input_json),
            HostMsg::CancelCall { id } => self.abort(id),
        }
    }

    pub fn finished(&mut self, id: u64, outcome: CallOutcome) -> Option<RunnerMsg> {
        self.running
            .remove(&id)
            .then_some(RunnerMsg::Result { id, outcome })
    }

    pub fn disconnected(&mut self) {
        self.running.clear();
    }

    pub fn is_running(&self, id: u64) -> bool {
        self.running.contains(&id)
    }

    pub fn running(&self) -> usize {
        self.running.len()
    }

    fn start(&mut self, id: u64, name: String, input_json: String) -> Action {
        if !self.running.insert(id) {
            let error = CallOutcome::Error(alloc::format!("call {id} is already running"));
            return Action::Refuse(RunnerMsg::Result { id, outcome: error });
        }
        Action::Run {
            id,
            name,
            input_json,
        }
    }

    fn abort(&mut self, id: u64) -> Action {
        if self.running.remove(&id) {
            Action::Abort { id }
        } else {
            Action::Ignore
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: u64) -> HostMsg {
        HostMsg::CallTool {
            id,
            name: "ping".into(),
            input_json: "{}".into(),
        }
    }

    fn run(id: u64) -> Action {
        Action::Run {
            id,
            name: "ping".into(),
            input_json: "{}".into(),
        }
    }

    #[test]
    fn listing_is_passed_on() {
        assert_eq!(
            Executor::default().receive(HostMsg::ListTools),
            Action::ListTools
        );
    }

    #[test]
    fn a_call_runs_and_its_result_is_sent_once() {
        let mut executor = Executor::default();
        assert_eq!(executor.receive(call(1)), run(1));
        let done = CallOutcome::Output("pong".into());
        assert_eq!(
            executor.finished(1, done.clone()),
            Some(RunnerMsg::Result {
                id: 1,
                outcome: done.clone()
            })
        );
        assert_eq!(executor.finished(1, done), None);
    }

    #[test]
    fn a_repeated_id_is_refused_with_an_error() {
        let mut executor = Executor::default();
        executor.receive(call(1));
        assert_eq!(
            executor.receive(call(1)),
            Action::Refuse(RunnerMsg::Result {
                id: 1,
                outcome: CallOutcome::Error("call 1 is already running".into())
            })
        );
        assert_eq!(executor.running(), 1);
    }

    #[test]
    fn cancelling_aborts_and_swallows_the_result() {
        let mut executor = Executor::default();
        executor.receive(call(2));
        assert_eq!(
            executor.receive(HostMsg::CancelCall { id: 2 }),
            Action::Abort { id: 2 }
        );
        assert_eq!(executor.finished(2, CallOutcome::Output("x".into())), None);
    }

    #[test]
    fn cancelling_an_unknown_call_is_ignored() {
        let action = Executor::default().receive(HostMsg::CancelCall { id: 3 });
        assert_eq!(action, Action::Ignore);
    }

    #[test]
    fn a_call_is_running_until_it_finishes_or_is_cancelled() {
        let mut executor = Executor::default();
        assert!(!executor.is_running(1));
        executor.receive(call(1));
        assert!(executor.is_running(1));
        executor.receive(HostMsg::CancelCall { id: 1 });
        assert!(!executor.is_running(1));
    }

    #[test]
    fn disconnecting_forgets_the_running_calls() {
        let mut executor = Executor::default();
        executor.receive(call(1));
        executor.disconnected();
        assert_eq!(executor.running(), 0);
    }
}
