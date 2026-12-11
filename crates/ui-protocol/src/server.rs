use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use crate::{Block, BlockKind, Entry, Incoming, Pending, Role, ServerMsg};

#[derive(Debug, Default)]
pub struct Server {
    streaming: Option<Vec<Block>>,
    queue: VecDeque<Pending>,
    detached: bool,
    current_client: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Blank,
    Detached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission<'a> {
    Start(&'a str),
    Queue(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetAdmission {
    Now,
    Queue,
}

impl Server {
    pub fn is_busy(&self) -> bool {
        self.streaming.is_some()
    }

    pub fn has_queued(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn has_message_next(&self) -> bool {
        matches!(self.queue.front(), Some(Pending::Message(_)))
    }

    pub fn has_reset_next(&self) -> bool {
        self.queue.front() == Some(&Pending::Reset)
    }

    pub fn has_queued_from_user(&self) -> bool {
        self.queue.iter().any(Pending::is_from_user)
    }

    pub fn is_detached(&self) -> bool {
        self.detached
    }

    pub fn connect(&mut self) -> u64 {
        self.current_client += 1;
        self.current_client
    }

    pub fn is_current(&self, client: u64) -> bool {
        client == self.current_client
    }

    // Checking is apart from starting so the runner can save the message in between, and start no turn it failed to save.
    // While anything is queued a new message queues behind it, so messages are read in the order they came.
    pub fn check_submit<'a>(&self, text: &'a str) -> Result<Admission<'a>, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Blank);
        }
        if self.detached {
            return Err(Refusal::Detached);
        }
        if self.is_busy() || self.has_queued() {
            return Ok(Admission::Queue(text));
        }
        Ok(Admission::Start(text))
    }

    // Replies from other agents are queued too, even once detached: the runner waits for them before it stops.
    pub fn queue(&mut self, incoming: Incoming) -> ServerMsg {
        self.push(Pending::Message(incoming))
    }

    pub fn queue_reset(&mut self) -> ServerMsg {
        self.push(Pending::Reset)
    }

    fn push(&mut self, pending: Pending) -> ServerMsg {
        self.queue.push_back(pending.clone());
        ServerMsg::Queued(pending)
    }

    // The runner saves the returned message into the conversation; if no turn is running, this starts one.
    // A queued reset holds back the messages behind it, so they start the new conversation.
    pub fn take_queued(&mut self) -> Option<(Incoming, ServerMsg)> {
        let Some(Pending::Message(incoming)) = self.queue.front().cloned() else {
            return None;
        };
        self.queue.pop_front();
        self.streaming.get_or_insert_with(Vec::new);
        let inserted = ServerMsg::Inserted(incoming.clone());
        Some((incoming, inserted))
    }

    // Resetting mid-turn would pull the conversation out from under the agent, so a busy runner queues the reset.
    pub fn check_reset(&self) -> Result<ResetAdmission, Refusal> {
        if self.detached {
            return Err(Refusal::Detached);
        }
        if self.is_busy() || self.has_queued() {
            return Ok(ResetAdmission::Queue);
        }
        Ok(ResetAdmission::Now)
    }

    // The runner clears the conversation when this returns true.
    pub fn take_reset(&mut self) -> bool {
        let ready = !self.is_busy() && self.has_reset_next();
        if ready {
            self.queue.pop_front();
        }
        ready
    }

    pub fn start_turn(&mut self, text: &str) -> ServerMsg {
        self.streaming = Some(Vec::new());
        ServerMsg::TurnStarted { text: text.into() }
    }

    pub fn block_started(&mut self, kind: BlockKind) -> ServerMsg {
        if let Some(blocks) = &mut self.streaming {
            blocks.push(Block::empty(kind));
        }
        ServerMsg::BlockStart { kind }
    }

    pub fn delta(&mut self, text: String) -> ServerMsg {
        if let Some(block) = self.streaming.as_mut().and_then(|blocks| blocks.last_mut()) {
            block.text.push_str(&text);
        }
        ServerMsg::Delta { text }
    }

    pub fn output_saved(&mut self) {
        if let Some(blocks) = &mut self.streaming {
            blocks.clear();
        }
    }

    pub fn finish_turn(&mut self) -> ServerMsg {
        self.streaming = None;
        ServerMsg::TurnDone
    }

    pub fn detach(&mut self) {
        self.detached = true;
    }

    pub fn history(&self, mut saved: Vec<Entry>) -> ServerMsg {
        if let Some(blocks) = self.streaming.as_ref().filter(|blocks| !blocks.is_empty()) {
            crate::push_entry(&mut saved, Role::Assistant, blocks.clone());
        }
        ServerMsg::History {
            entries: saved,
            busy: self.is_busy(),
            queued: self.queue.iter().cloned().collect(),
        }
    }
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Blank => "The message is empty.",
            Self::Detached => "The runner is finishing its last turn and will then stop.",
        })
    }
}

impl core::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;

    fn busy() -> Server {
        let mut server = Server::default();
        server.start_turn("go");
        server
    }

    fn entry(role: Role, blocks: Vec<Block>) -> Entry {
        Entry {
            from: Default::default(),
            role,
            blocks,
        }
    }

    fn history(server: &Server, saved: Vec<Entry>) -> (Vec<Entry>, bool) {
        let ServerMsg::History { entries, busy, .. } = server.history(saved) else {
            unreachable!("history always answers with History")
        };
        (entries, busy)
    }

    fn queued(server: &Server) -> Vec<Pending> {
        let ServerMsg::History { queued, .. } = server.history(vec![]) else {
            unreachable!("history always answers with History")
        };
        queued
    }

    #[test]
    fn a_reply_from_another_agent_queues_even_once_detached() {
        let mut server = Server::default();
        server.detach();
        let reply = Incoming::from_peer("helper", "done");
        assert_eq!(
            server.queue(reply.clone()),
            ServerMsg::Queued(Pending::Message(reply.clone()))
        );
        assert_eq!(server.take_queued().unwrap().0, reply);
    }

    #[test]
    fn a_reply_from_another_agent_is_not_queued_from_the_user() {
        let mut server = Server::default();
        server.queue(Incoming::from_peer("helper", "done"));
        assert!(!server.has_queued_from_user());
    }

    #[test]
    fn a_message_or_a_reset_from_the_user_is_queued_from_the_user() {
        let mut server = Server::default();
        server.queue(Incoming::user("stop"));
        assert!(server.has_queued_from_user());
        let mut server = Server::default();
        server.queue_reset();
        assert!(server.has_queued_from_user());
    }

    #[test]
    fn a_reset_goes_ahead_at_once_only_while_idle_with_nothing_queued() {
        let mut server = Server::default();
        assert_eq!(server.check_reset(), Ok(ResetAdmission::Now));
        server.queue(Incoming::user("q"));
        assert_eq!(server.check_reset(), Ok(ResetAdmission::Queue));
        server.take_queued();
        assert_eq!(server.check_reset(), Ok(ResetAdmission::Queue));
        server.finish_turn();
        assert_eq!(server.check_reset(), Ok(ResetAdmission::Now));
    }

    #[test]
    fn a_reset_once_detached_is_refused() {
        let mut server = Server::default();
        server.detach();
        assert_eq!(server.check_reset(), Err(Refusal::Detached));
    }

    #[test]
    fn queueing_a_reset_announces_it_and_lists_it() {
        let mut server = busy();
        assert_eq!(server.queue_reset(), ServerMsg::Queued(Pending::Reset));
        assert_eq!(queued(&server), [Pending::Reset]);
        assert!(server.has_reset_next());
        assert!(!server.has_message_next());
    }

    #[test]
    fn messages_queued_before_a_reset_are_taken_but_not_those_after() {
        let mut server = busy();
        server.queue(Incoming::user("before"));
        server.queue_reset();
        server.queue(Incoming::user("after"));
        assert_eq!(server.take_queued().unwrap().0, Incoming::user("before"));
        assert_eq!(server.take_queued(), None);
        assert_eq!(queued(&server), [Pending::Reset, Pending::user("after")]);
    }

    #[test]
    fn a_queued_reset_waits_for_the_turn_to_end() {
        let mut server = busy();
        server.queue_reset();
        assert!(!server.take_reset());
        server.finish_turn();
        assert!(server.take_reset());
        assert!(!server.has_queued());
    }

    #[test]
    fn a_reset_is_not_taken_while_a_message_is_ahead_of_it() {
        let mut server = busy();
        server.queue(Incoming::user("before"));
        server.queue_reset();
        server.finish_turn();
        assert!(!server.take_reset());
        assert!(server.has_message_next());
    }

    #[test]
    fn messages_behind_a_taken_reset_come_next() {
        let mut server = busy();
        server.queue_reset();
        server.queue(Incoming::user("after"));
        server.finish_turn();
        server.take_reset();
        assert!(server.has_message_next());
        assert_eq!(server.take_queued().unwrap().0, Incoming::user("after"));
    }

    #[test]
    fn starts_idle_and_attached() {
        let server = Server::default();
        assert!(!server.is_busy());
        assert!(!server.is_detached());
    }

    #[test]
    fn submissions_are_trimmed() {
        assert_eq!(
            Server::default().check_submit("  hi \n"),
            Ok(Admission::Start("hi"))
        );
    }

    #[test]
    fn blank_submissions_are_refused() {
        assert_eq!(Server::default().check_submit(" \n"), Err(Refusal::Blank));
        assert_eq!(busy().check_submit(" "), Err(Refusal::Blank));
    }

    #[test]
    fn submissions_while_busy_are_queued() {
        assert_eq!(busy().check_submit("again"), Ok(Admission::Queue("again")));
    }

    #[test]
    fn submissions_behind_a_queue_are_queued_even_when_idle() {
        let mut server = busy();
        server.queue(Incoming::user("first"));
        server.finish_turn();
        assert_eq!(server.check_submit("next"), Ok(Admission::Queue("next")));
    }

    #[test]
    fn queueing_announces_the_message_and_keeps_it_in_order() {
        let mut server = busy();
        assert_eq!(
            server.queue(Incoming::user("a")),
            ServerMsg::Queued(Pending::user("a"))
        );
        server.queue(Incoming::user("b"));
        assert!(server.has_queued());
        assert_eq!(queued(&server), [Pending::user("a"), Pending::user("b")]);
    }

    #[test]
    fn queued_messages_are_taken_first_in_first_out() {
        let mut server = busy();
        server.queue(Incoming::user("a"));
        server.queue(Incoming::user("b"));
        let taken = server.take_queued();
        assert_eq!(
            taken,
            Some((
                Incoming::user("a"),
                ServerMsg::Inserted(Incoming::user("a"))
            ))
        );
        assert_eq!(queued(&server), [Pending::user("b")]);
        assert!(server.take_queued().is_some());
        assert_eq!(server.take_queued(), None);
        assert!(!server.has_queued());
    }

    #[test]
    fn taking_a_queued_message_while_idle_starts_a_turn() {
        let mut server = busy();
        server.queue(Incoming::user("a"));
        server.finish_turn();
        assert!(!server.is_busy());
        server.take_queued();
        assert!(server.is_busy());
    }

    #[test]
    fn taking_a_queued_message_mid_turn_keeps_the_streamed_output() {
        let mut server = busy();
        server.block_started(BlockKind::Text);
        server.queue(Incoming::user("a"));
        server.take_queued();
        let (entries, _) = history(&server, vec![]);
        assert_eq!(entries[0].blocks, [Block::empty(BlockKind::Text)]);
    }

    #[test]
    fn submissions_once_detached_are_refused() {
        let mut server = busy();
        server.detach();
        assert!(server.is_detached());
        assert_eq!(server.check_submit("late"), Err(Refusal::Detached));
    }

    #[test]
    fn a_turn_runs_from_start_to_done() {
        let mut server = Server::default();
        let started = server.start_turn("hi");
        assert_eq!(started, ServerMsg::TurnStarted { text: "hi".into() });
        assert!(server.is_busy());
        assert_eq!(server.finish_turn(), ServerMsg::TurnDone);
        assert!(!server.is_busy());
    }

    #[test]
    fn streamed_output_is_announced() {
        let mut server = busy();
        assert_eq!(
            server.block_started(BlockKind::Thinking),
            ServerMsg::BlockStart {
                kind: BlockKind::Thinking
            }
        );
        assert_eq!(
            server.delta("hm".into()),
            ServerMsg::Delta { text: "hm".into() }
        );
    }

    #[test]
    fn history_of_an_idle_server_is_what_was_saved() {
        let saved = vec![entry(Role::User, vec![Block::text("q")])];
        assert_eq!(history(&Server::default(), saved.clone()), (saved, false));
    }

    #[test]
    fn history_mid_turn_includes_the_streamed_output() {
        let mut server = busy();
        server.block_started(BlockKind::Thinking);
        server.delta("hm".into());
        server.block_started(BlockKind::Text);
        server.delta("Hel".into());
        server.delta("lo".into());
        let (entries, busy) = history(&server, vec![entry(Role::User, vec![Block::text("go")])]);
        assert!(busy);
        let streamed = vec![
            Block {
                kind: BlockKind::Thinking,
                text: "hm".into(),
            },
            Block::text("Hello"),
        ];
        assert_eq!(entries[1], entry(Role::Assistant, streamed));
    }

    #[test]
    fn history_mid_turn_without_output_adds_no_entry() {
        let saved = vec![entry(Role::User, vec![Block::text("go")])];
        assert_eq!(history(&busy(), saved.clone()), (saved, true));
    }

    #[test]
    fn saved_output_leaves_the_streamed_blocks() {
        let mut server = busy();
        server.block_started(BlockKind::Text);
        server.delta("a".into());
        server.output_saved();
        assert!(server.is_busy());
        let saved = vec![entry(Role::Assistant, vec![Block::text("a")])];
        assert_eq!(history(&server, saved.clone()), (saved, true));
    }

    #[test]
    fn output_streamed_after_a_save_joins_the_saved_reply() {
        let mut server = busy();
        server.output_saved();
        server.block_started(BlockKind::Text);
        server.delta("b".into());
        let saved = vec![entry(Role::Assistant, vec![Block::text("a")])];
        let (entries, _) = history(&server, saved);
        assert_eq!(
            entries,
            [entry(
                Role::Assistant,
                vec![Block::text("a"), Block::text("b")]
            )]
        );
    }

    #[test]
    fn output_outside_a_turn_is_announced_but_not_kept() {
        let mut server = Server::default();
        server.block_started(BlockKind::Text);
        server.delta("x".into());
        server.output_saved();
        assert!(!server.is_busy());
        assert_eq!(history(&server, vec![]), (vec![], false));
    }

    #[test]
    fn a_delta_before_any_block_is_announced_but_not_kept() {
        let mut server = busy();
        assert_eq!(
            server.delta("x".into()),
            ServerMsg::Delta { text: "x".into() }
        );
        assert_eq!(history(&server, vec![]), (vec![], true));
    }

    #[test]
    fn each_client_replaces_the_last() {
        let mut server = Server::default();
        let first = server.connect();
        assert!(server.is_current(first));
        let second = server.connect();
        assert!(!server.is_current(first));
        assert!(server.is_current(second));
    }

    #[test]
    fn refusals_explain_themselves() {
        assert_eq!(Refusal::Blank.to_string(), "The message is empty.");
        assert_eq!(
            Refusal::Detached.to_string(),
            "The runner is finishing its last turn and will then stop."
        );
    }
}
