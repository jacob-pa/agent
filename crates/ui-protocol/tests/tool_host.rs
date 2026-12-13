use std::collections::{BTreeSet, VecDeque};

use ui_protocol::tool_host::executor::{Action, Executor};
use ui_protocol::tool_host::host::{Event, Host};
use ui_protocol::tool_host::{CallOutcome, HostMsg, RunnerMsg};

#[derive(Default)]
struct Link {
    host: Host,
    executor: Executor,
    to_executor: VecDeque<Vec<u8>>,
    to_host: VecDeque<Vec<u8>>,
    running: BTreeSet<u64>,
    cancelled: BTreeSet<u64>,
    finished: BTreeSet<u64>,
}

impl Link {
    fn call(&mut self) {
        let (_, message) = self.host.call("ping", "{}");
        self.to_executor.push_back(message.encode());
    }

    fn cancel(&mut self, rng: &mut Rng) {
        let live: Vec<u64> = (0..self.issued())
            .filter(|id| !self.finished.contains(id) && !self.cancelled.contains(id))
            .collect();
        if live.is_empty() {
            return;
        }
        let id = live[rng.below(live.len())];
        let message = self.host.cancel(id).expect("a live call can be cancelled");
        self.cancelled.insert(id);
        self.to_executor.push_back(message.encode());
    }

    fn issued(&self) -> u64 {
        self.host.in_flight() as u64 + self.finished.len() as u64 + self.cancelled.len() as u64
    }

    fn executor_reads(&mut self) {
        let Some(bytes) = self.to_executor.pop_front() else {
            return;
        };
        match self.executor.receive(HostMsg::decode(&bytes).unwrap()) {
            Action::Run { id, .. } => assert!(self.running.insert(id)),
            Action::Abort { id } => assert!(self.running.remove(&id)),
            Action::ListTools | Action::Refuse(_) | Action::Ignore => {}
        }
    }

    fn executor_finishes(&mut self, rng: &mut Rng) {
        let running: Vec<u64> = self.running.iter().copied().collect();
        if running.is_empty() {
            return;
        }
        let id = running[rng.below(running.len())];
        self.running.remove(&id);
        let outcome = CallOutcome::Output(format!("done {id}"));
        let sent = self.executor.finished(id, outcome).expect("running call");
        self.to_host.push_back(sent.encode());
    }

    fn host_reads(&mut self) {
        let Some(bytes) = self.to_host.pop_front() else {
            return;
        };
        let event = self.host.receive(RunnerMsg::decode(&bytes).unwrap());
        if let Event::Finished { id, outcome } = event {
            assert_eq!(outcome, CallOutcome::Output(format!("done {id}")));
            assert!(!self.cancelled.contains(&id), "a cancelled call finished");
            assert!(self.finished.insert(id), "a call finished twice");
        }
    }

    fn settle(&mut self, rng: &mut Rng) {
        while !self.to_executor.is_empty() {
            self.executor_reads();
        }
        while !self.running.is_empty() {
            self.executor_finishes(rng);
        }
        while !self.to_host.is_empty() {
            self.host_reads();
        }
    }
}

#[test]
fn random_calls_and_cancels_keep_host_and_executor_in_agreement() {
    for seed in 1..=1000 {
        let mut rng = Rng(seed);
        let mut link = Link::default();
        for _ in 0..60 {
            match rng.below(5) {
                0 => link.call(),
                1 => link.cancel(&mut rng),
                2 => link.executor_reads(),
                3 => link.executor_finishes(&mut rng),
                _ => link.host_reads(),
            }
        }
        link.settle(&mut rng);
        assert_eq!(link.host.in_flight(), 0, "seed {seed}");
        assert_eq!(link.executor.running(), 0, "seed {seed}");
    }
}

#[test]
fn a_dropped_link_fails_every_call_in_flight_on_both_sides() {
    let mut link = Link::default();
    link.call();
    link.call();
    link.executor_reads();
    assert_eq!(link.host.disconnected(), [0, 1]);
    link.executor.disconnected();
    assert_eq!(link.executor.running(), 0);
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % bound
    }
}
