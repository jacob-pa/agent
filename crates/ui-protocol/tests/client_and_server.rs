use std::collections::VecDeque;

use ui_protocol::client::{Client, Phase};
use ui_protocol::server::{Admission, ResetAdmission, Server};
use ui_protocol::{
    Block, BlockKind, ClientMsg, Entry, Incoming, Pending, Role, ServerMsg, push_entry,
};

const RESET: &str = "<reset>";

#[test]
fn a_message_round_trips_into_the_same_transcript() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.agent(Agent::Block(BlockKind::Thinking));
    world.agent(Agent::Delta);
    world.agent(Agent::Block(BlockKind::Text));
    world.agent(Agent::Delta);
    world.agent(Agent::Finish);
    world.deliver_all(alice);
    world.check();
    assert_eq!(world.connections[alice].client.phase(), Phase::Idle);
    assert_eq!(world.saved.len(), 2);
}

#[test]
fn a_client_joining_mid_thinking_keeps_the_thinking_apart() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.agent(Agent::Block(BlockKind::Thinking));
    world.agent(Agent::Delta);
    let bob = world.connect();
    world.agent(Agent::Delta);
    world.deliver_all(bob);
    world.check();
    let streamed = &world.connections[bob].view[1].blocks[0];
    assert_eq!(streamed.kind, BlockKind::Thinking);
    assert_eq!(streamed.text, "x1x2");
}

#[test]
fn a_detached_runner_refuses_the_next_client() {
    let mut world = World::default();
    let sender = world.connect();
    world.deliver_all(sender);
    world.detach(sender);
    world.server_reads(sender);
    let next = world.connect();
    world.deliver_all(next);
    world.submit(next, "late");
    world.server_reads(next);
    world.deliver_all(next);
    world.check();
    assert_eq!(
        world.connections[next].received.last(),
        Some(&ServerMsg::Refused {
            message: "The runner is finishing its last turn and will then stop.".into()
        })
    );
    assert_eq!(world.connections[next].client.phase(), Phase::Idle);
}

#[test]
fn a_message_sent_mid_turn_waits_in_the_queue_then_joins_the_turn() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.agent(Agent::Block(BlockKind::Text));
    world.agent(Agent::Delta);
    world.deliver_all(alice);
    world.submit(alice, "also");
    world.server_reads(alice);
    world.deliver_all(alice);
    world.check();
    assert_eq!(
        world.connections[alice].client.queued(),
        [Pending::user("also")]
    );
    world.agent(Agent::TakeQueued);
    world.agent(Agent::Finish);
    world.deliver_all(alice);
    world.check();
    let texts: Vec<&str> = world
        .saved
        .iter()
        .map(|entry| entry.blocks[0].text.as_str())
        .collect();
    assert_eq!(texts, ["hi", "x1", "also"]);
}

#[test]
fn a_client_joining_while_messages_wait_sees_them_queued() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.submit(alice, "ignored while waiting");
    world.deliver_all(alice);
    world.submit(alice, "later");
    world.server_reads(alice);
    let bob = world.connect();
    world.deliver_all(bob);
    world.check();
    assert_eq!(
        world.connections[bob].client.queued(),
        [Pending::user("later")]
    );
}

#[test]
fn messages_left_queued_when_a_turn_stops_start_the_next_turn() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.deliver_all(alice);
    world.submit(alice, "next");
    world.server_reads(alice);
    world.agent(Agent::Finish);
    world.deliver_all(alice);
    world.check();
    assert!(!world.server.is_busy());
    world.submit(alice, "after");
    world.server_reads(alice);
    world.agent(Agent::TakeQueued);
    world.deliver_all(alice);
    world.check();
    assert!(world.connections[alice].client.is_busy());
    assert_eq!(world.entered, ["hi", "next", "after"]);
}

#[test]
fn a_reset_while_idle_clears_every_view_at_once() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.agent(Agent::Finish);
    world.deliver_all(alice);
    world.reset(alice);
    world.server_reads(alice);
    world.deliver_all(alice);
    world.check();
    assert!(world.saved.is_empty());
    assert!(world.connections[alice].view.is_empty());
}

#[test]
fn a_reset_mid_turn_waits_then_messages_after_it_start_afresh() {
    let mut world = World::default();
    let alice = world.connect();
    world.deliver_all(alice);
    world.submit(alice, "hi");
    world.server_reads(alice);
    world.deliver_all(alice);
    world.submit(alice, "before");
    world.server_reads(alice);
    world.deliver_all(alice);
    world.reset(alice);
    world.server_reads(alice);
    world.deliver_all(alice);
    world.submit(alice, "after");
    world.server_reads(alice);
    world.deliver_all(alice);
    world.check();
    assert_eq!(
        world.connections[alice].client.queued(),
        [
            Pending::user("before"),
            Pending::Reset,
            Pending::user("after")
        ]
    );
    world.agent(Agent::TakeQueued);
    world.agent_resets();
    world.agent(Agent::Finish);
    world.agent_resets();
    world.agent(Agent::TakeQueued);
    world.deliver_all(alice);
    world.check();
    assert_eq!(world.entered, ["hi", "before", RESET, "after"]);
    assert_eq!(world.connections[alice].view.len(), 1);
}

#[test]
fn a_reset_sent_to_a_detached_runner_is_refused() {
    let mut world = World::default();
    let sender = world.connect();
    world.deliver_all(sender);
    world.detach(sender);
    world.server_reads(sender);
    let next = world.connect();
    world.deliver_all(next);
    world.reset(next);
    world.server_reads(next);
    world.deliver_all(next);
    world.check();
    assert!(matches!(
        world.connections[next].received.last(),
        Some(ServerMsg::Refused { .. })
    ));
}

#[test]
fn a_replaced_client_learns_it_and_stays_replaced() {
    let mut world = World::default();
    let alice = world.connect();
    world.connect();
    world.deliver_all(alice);
    world.lag(alice);
    world.check();
    assert_eq!(world.connections[alice].client.phase(), Phase::Replaced);
}

#[test]
fn random_interleavings_keep_clients_and_server_in_agreement() {
    let (mut settled, mut settled_mid_turn, mut resets) = (0, 0, 0);
    for seed in 1..=1000 {
        let mut world = World::default();
        let mut rng = Rng(seed);
        for _ in 0..80 {
            let step = world.pick_step(&mut rng);
            world.steps.push(step);
            world.apply(step);
            let checked = world.check();
            settled += checked;
            if world.server.is_busy() {
                settled_mid_turn += checked;
            }
        }
        resets += world.resets;
    }
    assert!(settled > 9_000, "only {settled} settled checks");
    assert!(settled_mid_turn > 1_000, "only {settled_mid_turn} mid-turn");
    assert!(resets > 150, "only {resets} resets");
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Connect,
    Reconnect(usize),
    Submit(usize),
    Reset(usize),
    ServerReads(usize),
    Deliver(usize),
    Lag(usize),
    Detach(usize),
    Agent(Agent),
    AgentResets,
}

#[derive(Debug, Clone, Copy)]
enum Agent {
    Block(BlockKind),
    Delta,
    Save,
    TakeQueued,
    Finish,
    Error,
}

struct Connection {
    id: u64,
    client: Client,
    view: Vec<Entry>,
    received: Vec<ServerMsg>,
    to_client: VecDeque<ServerMsg>,
    to_server: VecDeque<ClientMsg>,
    closed_by_server: bool,
}

#[derive(Default)]
struct World {
    server: Server,
    saved: Vec<Entry>,
    unsaved: Vec<Block>,
    deltas: usize,
    submissions: usize,
    resets: usize,
    accepted: Vec<String>,
    entered: Vec<String>,
    connections: Vec<Connection>,
    steps: Vec<Step>,
}

impl World {
    fn apply(&mut self, step: Step) {
        match step {
            Step::Connect => drop(self.connect()),
            Step::Reconnect(index) => self.reconnect(index),
            Step::Submit(index) => self.submit_next(index),
            Step::Reset(index) => self.reset(index),
            Step::ServerReads(index) => self.server_reads(index),
            Step::Deliver(index) => self.deliver(index),
            Step::Lag(index) => self.lag(index),
            Step::Detach(index) => self.detach(index),
            Step::Agent(agent) => self.agent(agent),
            Step::AgentResets => self.agent_resets(),
        }
    }

    fn pick_step(&self, rng: &mut Rng) -> Step {
        let count = self.connections.len();
        if count == 0 {
            return Step::Connect;
        }
        let index = rng.below(count);
        match rng.below(23) {
            0 => Step::Connect,
            1 => Step::Reconnect(index),
            2 | 3 => Step::Submit(index),
            21 => Step::Reset(index),
            22 => Step::AgentResets,
            4..=6 => Step::ServerReads(index),
            7..=11 => Step::Deliver(index),
            12 => Step::Lag(index),
            13 if rng.below(4) == 0 => Step::Detach(index),
            14 => Step::Agent(Agent::Block(BlockKind::Thinking)),
            15 => Step::Agent(Agent::Block(BlockKind::Text)),
            16 => Step::Agent(Agent::Delta),
            17 => Step::Agent(Agent::Save),
            18 if rng.below(4) == 0 => Step::Agent(Agent::Finish),
            19 => Step::Agent(Agent::TakeQueued),
            _ => Step::Agent(Agent::Error),
        }
    }

    fn connect(&mut self) -> usize {
        self.connections.push(Connection {
            id: 0,
            client: Client::default(),
            view: Vec::new(),
            received: Vec::new(),
            to_client: VecDeque::new(),
            to_server: VecDeque::new(),
            closed_by_server: false,
        });
        let index = self.connections.len() - 1;
        self.open(index);
        index
    }

    fn reconnect(&mut self, index: usize) {
        let connection = &mut self.connections[index];
        connection.client.disconnected();
        connection.to_client.clear();
        connection.to_server.clear();
        connection.closed_by_server = false;
        self.open(index);
    }

    fn open(&mut self, index: usize) {
        for (other, connection) in self.connections.iter_mut().enumerate() {
            if other != index {
                connection.close_with(ServerMsg::Replaced);
            }
        }
        let history = self.server.history(self.saved.clone());
        let connection = &mut self.connections[index];
        connection.id = self.server.connect();
        connection.closed_by_server = false;
        connection.to_client.push_back(history);
    }

    fn submit_next(&mut self, index: usize) {
        self.submissions += 1;
        let text = format!("m{}", self.submissions);
        self.submit(index, &text);
    }

    fn submit(&mut self, index: usize, text: &str) {
        let connection = &mut self.connections[index];
        if let Ok(message) = connection.client.submit(text) {
            connection.to_server.push_back(message);
        }
    }

    fn reset(&mut self, index: usize) {
        let connection = &mut self.connections[index];
        if let Ok(message) = connection.client.reset() {
            connection.to_server.push_back(message);
        }
    }

    fn detach(&mut self, index: usize) {
        self.connections[index]
            .to_server
            .push_back(ClientMsg::Detach);
    }

    fn server_reads(&mut self, index: usize) {
        let connection = &mut self.connections[index];
        let Some(message) = connection.to_server.pop_front() else {
            return;
        };
        if connection.closed_by_server {
            return;
        }
        match message {
            ClientMsg::UserMessage { text } => self.server_takes(index, &text),
            ClientMsg::Detach => {
                self.server.detach();
                self.connections[index].closed_by_server = true;
            }
            ClientMsg::Reset => self.server_resets(index),
        }
    }

    fn server_resets(&mut self, index: usize) {
        match self.server.check_reset() {
            Ok(ResetAdmission::Now) => {
                self.accepted.push(RESET.into());
                self.clear();
            }
            Ok(ResetAdmission::Queue) => {
                self.accepted.push(RESET.into());
                let queued = self.server.queue_reset();
                self.broadcast(queued);
            }
            Err(refusal) => {
                let message = refusal.to_string();
                self.connections[index]
                    .to_client
                    .push_back(ServerMsg::Refused { message });
            }
        }
    }

    fn clear(&mut self) {
        self.resets += 1;
        self.saved.clear();
        self.entered.push(RESET.into());
        let history = self.server.history(Vec::new());
        self.broadcast(history);
    }

    fn server_takes(&mut self, index: usize, text: &str) {
        match self.server.check_submit(text) {
            Ok(Admission::Start(text)) => {
                self.accepted.push(text.into());
                self.enter(text);
                let started = self.server.start_turn(text);
                self.broadcast(started);
            }
            Ok(Admission::Queue(text)) => {
                self.accepted.push(text.into());
                let queued = self.server.queue(Incoming::user(text));
                self.broadcast(queued);
            }
            Err(refusal) => {
                let message = refusal.to_string();
                self.connections[index]
                    .to_client
                    .push_back(ServerMsg::Refused { message });
            }
        }
    }

    // The agent acts during a turn, or starts one from messages a stopped turn left queued.
    // It only adds text to a block it started, and takes queued messages between model calls.
    fn agent(&mut self, agent: Agent) {
        let starts_from_queue =
            matches!(agent, Agent::TakeQueued) && self.server.has_message_next();
        if !self.server.is_busy() && !starts_from_queue {
            return;
        }
        match agent {
            Agent::Block(kind) => {
                self.unsaved.push(Block::empty(kind));
                let started = self.server.block_started(kind);
                self.broadcast(started);
            }
            Agent::Delta => self.agent_delta(),
            Agent::Save => self.save(),
            Agent::TakeQueued => self.take_queued(),
            Agent::Finish => {
                self.save();
                let done = self.server.finish_turn();
                self.broadcast(done);
            }
            Agent::Error => self.broadcast(ServerMsg::Error {
                message: "saving session".into(),
            }),
        }
    }

    fn agent_delta(&mut self) {
        let Some(block) = self.unsaved.last_mut() else {
            return;
        };
        self.deltas += 1;
        let text = format!("x{}", self.deltas);
        block.text.push_str(&text);
        let delta = self.server.delta(text);
        self.broadcast(delta);
    }

    fn save(&mut self) {
        let blocks = std::mem::take(&mut self.unsaved);
        if !blocks.is_empty() {
            push_entry(&mut self.saved, Role::Assistant, blocks);
        }
        self.server.output_saved();
    }

    fn take_queued(&mut self) {
        self.save();
        while let Some((incoming, inserted)) = self.server.take_queued() {
            self.enter(&incoming.text);
            self.broadcast(inserted);
        }
    }

    // Between turns, the agent applies a reset that reached the front of the queue.
    fn agent_resets(&mut self) {
        if self.server.take_reset() {
            self.clear();
        }
    }

    fn enter(&mut self, text: &str) {
        push_entry(&mut self.saved, Role::User, vec![Block::text(text)]);
        self.entered.push(text.into());
    }

    fn broadcast(&mut self, message: ServerMsg) {
        for connection in self.connections.iter_mut() {
            if !connection.closed_by_server {
                connection.to_client.push_back(message.clone());
            }
        }
    }

    // A client that falls behind loses what was queued for it and is sent the history again.
    fn lag(&mut self, index: usize) {
        let history = self.server.history(self.saved.clone());
        let current = self.server.is_current(self.connections[index].id);
        let connection = &mut self.connections[index];
        if connection.closed_by_server {
            return;
        }
        connection.to_client.clear();
        match current {
            true => connection.to_client.push_back(history),
            false => connection.close_with(ServerMsg::Replaced),
        }
    }

    fn deliver(&mut self, index: usize) {
        let steps = format!("{:?}", self.steps);
        let connection = &mut self.connections[index];
        if let Some(message) = connection.to_client.pop_front() {
            connection.client.receive(&message);
            show(&mut connection.view, &message, &steps);
            connection.received.push(message);
        }
    }

    fn deliver_all(&mut self, index: usize) {
        while !self.connections[index].to_client.is_empty() {
            self.deliver(index);
        }
    }

    fn check(&self) -> usize {
        let history = self.server.history(self.saved.clone());
        let ServerMsg::History {
            entries,
            busy,
            queued,
        } = history
        else {
            unreachable!("the server answers history with History")
        };
        let in_order = self.accepted.starts_with(&self.entered);
        assert!(
            in_order,
            "messages read out of order after {:?}",
            self.steps
        );
        let mut settled = 0;
        for connection in &self.connections {
            if connection.is_settled() {
                settled += 1;
                assert_eq!(connection.view, entries, "view after {:?}", self.steps);
                let client_queue = connection.client.queued();
                assert_eq!(client_queue, queued, "queue after {:?}", self.steps);
                assert_eq!(
                    connection.client.is_busy(),
                    busy,
                    "busy after {:?}",
                    self.steps
                );
            }
            if connection.told_it_was_replaced() {
                assert_eq!(
                    connection.client.phase(),
                    Phase::Replaced,
                    "after {:?}",
                    self.steps
                );
            }
        }
        settled
    }
}

impl Connection {
    fn close_with(&mut self, last: ServerMsg) {
        if !self.closed_by_server {
            self.to_client.push_back(last);
            self.closed_by_server = true;
        }
    }

    fn is_settled(&self) -> bool {
        let synced = !matches!(self.client.phase(), Phase::Connecting | Phase::Replaced);
        synced && !self.closed_by_server && self.to_client.is_empty() && self.to_server.is_empty()
    }

    fn told_it_was_replaced(&self) -> bool {
        self.received.contains(&ServerMsg::Replaced)
    }
}

fn show(view: &mut Vec<Entry>, message: &ServerMsg, steps: &str) {
    match message {
        ServerMsg::History { entries, .. } => *view = entries.clone(),
        ServerMsg::TurnStarted { text } | ServerMsg::Inserted(Incoming { text, .. }) => {
            push_entry(view, Role::User, vec![Block::text(text)])
        }
        ServerMsg::BlockStart { kind } => {
            push_entry(view, Role::Assistant, vec![Block::empty(*kind)])
        }
        ServerMsg::Delta { text } => {
            let block = view.last_mut().and_then(|entry| entry.blocks.last_mut());
            let block = block.unwrap_or_else(|| panic!("a delta with no block after {steps}"));
            block.text.push_str(text);
        }
        _ => {}
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}
