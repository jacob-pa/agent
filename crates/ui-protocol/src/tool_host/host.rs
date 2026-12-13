use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use crate::tool_host::{CallOutcome, HostMsg, RunnerMsg, ToolInfo};

#[derive(Debug, Default)]
pub struct Host {
    next_id: u64,
    in_flight: BTreeSet<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Tools(Vec<ToolInfo>),
    Finished { id: u64, outcome: CallOutcome },
    Ignored,
}

impl Host {
    pub fn list_tools(&self) -> HostMsg {
        HostMsg::ListTools
    }

    pub fn call(&mut self, name: &str, input_json: &str) -> (u64, HostMsg) {
        let id = self.next_id;
        self.next_id += 1;
        self.in_flight.insert(id);
        let message = HostMsg::CallTool {
            id,
            name: String::from(name),
            input_json: String::from(input_json),
        };
        (id, message)
    }

    pub fn cancel(&mut self, id: u64) -> Option<HostMsg> {
        self.in_flight
            .remove(&id)
            .then_some(HostMsg::CancelCall { id })
    }

    pub fn receive(&mut self, message: RunnerMsg) -> Event {
        match message {
            RunnerMsg::Tools(tools) => Event::Tools(tools),
            RunnerMsg::Result { id, outcome } if self.in_flight.remove(&id) => {
                Event::Finished { id, outcome }
            }
            RunnerMsg::Result { .. } => Event::Ignored,
        }
    }

    pub fn disconnected(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.in_flight).into_iter().collect()
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.len()
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn output(id: u64) -> RunnerMsg {
        RunnerMsg::Result {
            id,
            outcome: CallOutcome::Output("ok".into()),
        }
    }

    #[test]
    fn listing_asks_for_the_tools() {
        assert_eq!(Host::default().list_tools(), HostMsg::ListTools);
    }

    #[test]
    fn calls_get_increasing_ids() {
        let mut host = Host::default();
        let (first, message) = host.call("get_time", "{}");
        let (second, _) = host.call("ping", "{}");
        assert_eq!((first, second), (0, 1));
        assert_eq!(
            message,
            HostMsg::CallTool {
                id: 0,
                name: "get_time".into(),
                input_json: "{}".into()
            }
        );
        assert_eq!(host.in_flight(), 2);
    }

    #[test]
    fn a_result_finishes_its_call_once() {
        let mut host = Host::default();
        let (id, _) = host.call("get_time", "{}");
        assert_eq!(
            host.receive(output(id)),
            Event::Finished {
                id,
                outcome: CallOutcome::Output("ok".into())
            }
        );
        assert_eq!(host.receive(output(id)), Event::Ignored);
        assert_eq!(host.in_flight(), 0);
    }

    #[test]
    fn a_result_for_an_unknown_call_is_ignored() {
        assert_eq!(Host::default().receive(output(9)), Event::Ignored);
    }

    #[test]
    fn the_tool_list_is_passed_on() {
        let tools = vec![ToolInfo {
            name: "ping".into(),
            description: String::new(),
            input_schema_json: "{}".into(),
        }];
        let event = Host::default().receive(RunnerMsg::Tools(tools.clone()));
        assert_eq!(event, Event::Tools(tools));
    }

    #[test]
    fn cancelling_sends_once_and_drops_the_late_result() {
        let mut host = Host::default();
        let (id, _) = host.call("sniff_stations", "{}");
        assert_eq!(host.cancel(id), Some(HostMsg::CancelCall { id }));
        assert_eq!(host.cancel(id), None);
        assert_eq!(host.receive(output(id)), Event::Ignored);
    }

    #[test]
    fn cancelling_an_unknown_call_sends_nothing() {
        assert_eq!(Host::default().cancel(5), None);
    }

    #[test]
    fn disconnecting_returns_the_calls_in_flight_and_keeps_ids_unique() {
        let mut host = Host::default();
        host.call("a", "{}");
        host.call("b", "{}");
        assert_eq!(host.disconnected(), [0, 1]);
        assert_eq!(host.in_flight(), 0);
        assert_eq!(host.call("c", "{}").0, 2);
    }
}
