use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use crate::client::Client;
use crate::reply::ReplyText;
use crate::{ClientMsg, Entry, Incoming, Pending, Role, ServerMsg};

#[derive(Debug, Default)]
pub struct Delegations {
    asked: BTreeMap<String, Delegation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub peer: String,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Replied { text: String, errors: Vec<String> },
    Failed(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub send: Vec<ClientMsg>,
    pub reply: Option<Reply>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Blank,
    AlreadyAsked,
}

impl Delegations {
    pub fn ask(&mut self, peer: &str, text: &str) -> Result<(), Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Blank);
        }
        if self.is_asked(peer) {
            return Err(Refusal::AlreadyAsked);
        }
        self.asked.insert(peer.into(), Delegation::new(text));
        Ok(())
    }

    pub fn is_asked(&self, peer: &str) -> bool {
        self.asked.contains_key(peer)
    }

    pub fn has_outstanding(&self) -> bool {
        !self.asked.is_empty()
    }

    pub fn receive(&mut self, peer: &str, message: &ServerMsg) -> Step {
        let Some(delegation) = self.asked.get_mut(peer) else {
            return Step::default();
        };
        match delegation.receive(message) {
            Progress::Wait => Step::default(),
            Progress::Send(message) => Step {
                send: vec![message],
                reply: None,
            },
            Progress::Answered(answer) => Step {
                send: Vec::new(),
                reply: Some(self.finish(peer, answer)),
            },
        }
    }

    pub fn disconnected(&mut self, peer: &str) -> Option<Reply> {
        self.fail(peer, "the connection to it was lost before it answered")
    }

    pub fn expired(&mut self, peer: &str) -> Option<Reply> {
        self.fail(peer, "it did not answer in time")
    }

    pub fn fail(&mut self, peer: &str, reason: &str) -> Option<Reply> {
        let failed = Answer::Failed(reason.into());
        self.is_asked(peer).then(|| self.finish(peer, failed))
    }

    fn finish(&mut self, peer: &str, answer: Answer) -> Reply {
        self.asked.remove(peer);
        Reply {
            peer: peer.into(),
            answer,
        }
    }
}

#[derive(Debug)]
struct Delegation {
    request: String,
    stage: Stage,
    client: Client,
    reply: ReplyText,
    errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Connecting,
    Resetting,
    Requested,
    Accepted,
    Answering,
}

enum Progress {
    Wait,
    Send(ClientMsg),
    Answered(Answer),
}

impl Delegation {
    fn new(request: &str) -> Self {
        Self {
            request: request.into(),
            stage: Stage::Connecting,
            client: Client::default(),
            reply: ReplyText::default(),
            errors: Vec::new(),
        }
    }

    fn receive(&mut self, message: &ServerMsg) -> Progress {
        self.client.receive(message);
        if *message == ServerMsg::Replaced {
            return failed("another client took it over");
        }
        match self.stage {
            Stage::Connecting => self.connecting(message),
            Stage::Resetting => self.resetting(message),
            Stage::Requested | Stage::Accepted => self.awaiting_entry(message),
            Stage::Answering => self.answering(message),
        }
    }

    fn connecting(&mut self, message: &ServerMsg) -> Progress {
        if !matches!(message, ServerMsg::History { .. }) {
            return Progress::Wait;
        }
        self.stage = Stage::Resetting;
        Progress::Send(ClientMsg::Reset)
    }

    // The runner answers a reset with an empty history; one resent from before it still holds the old conversation.
    fn resetting(&mut self, message: &ServerMsg) -> Progress {
        match message {
            ServerMsg::History {
                entries,
                busy: false,
                queued,
            } if entries.is_empty() && queued.is_empty() => self.request(),
            ServerMsg::Refused { message } => failed(message),
            _ => Progress::Wait,
        }
    }

    fn request(&mut self) -> Progress {
        self.stage = Stage::Requested;
        let text = self.request.clone();
        Progress::Send(ClientMsg::UserMessage { text })
    }

    // Like `ask`, the request is the newest message queued, so it has entered once the queue is empty.
    fn awaiting_entry(&mut self, message: &ServerMsg) -> Progress {
        match message {
            ServerMsg::Refused { message } => return failed(message),
            ServerMsg::TurnStarted { text }
            | ServerMsg::Queued(Pending::Message(Incoming { text, .. }))
                if *text == self.request =>
            {
                self.stage = Stage::Accepted
            }
            ServerMsg::History {
                entries, queued, ..
            } if self.was_taken(entries, queued) => self.stage = Stage::Accepted,
            _ => {}
        }
        if self.stage != Stage::Accepted || !self.client.queued().is_empty() {
            return Progress::Wait;
        }
        self.stage = Stage::Answering;
        match message {
            ServerMsg::History { .. } => self.answering(message),
            _ => Progress::Wait,
        }
    }

    // A client that falls behind misses the broadcast that took the request, and gets the history instead.
    fn was_taken(&self, entries: &[Entry], queued: &[Pending]) -> bool {
        let is_request = |entry: &Entry| {
            entry.role == Role::User && entry.blocks.iter().any(|block| block.text == self.request)
        };
        let is_queued = |pending: &Pending| {
            pending
                .message()
                .is_some_and(|incoming| incoming.text == self.request)
        };
        queued.iter().any(is_queued) || entries.iter().any(is_request)
    }

    fn answering(&mut self, message: &ServerMsg) -> Progress {
        match message {
            ServerMsg::BlockStart { kind } => _ = self.reply.block_started(*kind),
            ServerMsg::Delta { text } => _ = self.reply.delta(text),
            ServerMsg::Error { message } => self.errors.push(message.clone()),
            ServerMsg::History { entries, busy, .. } => {
                self.reply.resynced(entries);
                if !busy {
                    return self.answered();
                }
            }
            // A message from the user entering after the request starts the answer to that one,
            // but a reply from an agent this one asked is part of answering ours.
            ServerMsg::TurnDone => return self.answered(),
            ServerMsg::Inserted(incoming) if incoming.is_from_user() => return self.answered(),
            _ => {}
        }
        Progress::Wait
    }

    fn answered(&mut self) -> Progress {
        Progress::Answered(Answer::Replied {
            text: core::mem::take(&mut self.reply).into_text(),
            errors: core::mem::take(&mut self.errors),
        })
    }
}

fn failed(reason: &str) -> Progress {
    Progress::Answered(Answer::Failed(reason.to_string()))
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Blank => "the message is empty",
            Self::AlreadyAsked => "that agent is still working on an earlier request",
        })
    }
}

impl core::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use super::*;
    use crate::{Block, BlockKind};

    const PEER: &str = "helper";
    const REQUEST: &str = "do it";

    fn history(entries: Vec<Entry>, busy: bool, queued: Vec<&str>) -> ServerMsg {
        ServerMsg::History {
            entries,
            busy,
            queued: queued.into_iter().map(Pending::user).collect(),
        }
    }

    fn reset_history() -> ServerMsg {
        history(vec![], false, vec![])
    }

    fn old_history() -> ServerMsg {
        history(vec![entry(Role::User, "earlier")], false, vec![])
    }

    fn entry(role: Role, text: &str) -> Entry {
        Entry {
            from: Default::default(),
            role,
            blocks: vec![Block::text(text)],
        }
    }

    fn request() -> ClientMsg {
        ClientMsg::UserMessage {
            text: REQUEST.into(),
        }
    }

    fn turn_started(text: &str) -> ServerMsg {
        ServerMsg::TurnStarted { text: text.into() }
    }

    fn queued(text: &str) -> ServerMsg {
        ServerMsg::Queued(Pending::user(text))
    }

    fn text_block() -> ServerMsg {
        ServerMsg::BlockStart {
            kind: BlockKind::Text,
        }
    }

    fn delta(text: &str) -> ServerMsg {
        ServerMsg::Delta { text: text.into() }
    }

    fn sends(message: ClientMsg) -> Step {
        Step {
            send: vec![message],
            reply: None,
        }
    }

    fn replied(text: &str) -> Option<Reply> {
        replied_with_errors(text, &[])
    }

    fn replied_with_errors(text: &str, errors: &[&str]) -> Option<Reply> {
        Some(Reply {
            peer: PEER.into(),
            answer: Answer::Replied {
                text: text.into(),
                errors: errors.iter().map(|error| (*error).to_owned()).collect(),
            },
        })
    }

    fn failure(reason: &str) -> Option<Reply> {
        Some(Reply {
            peer: PEER.into(),
            answer: Answer::Failed(reason.into()),
        })
    }

    fn asked() -> Delegations {
        let mut delegations = Delegations::default();
        delegations.ask(PEER, REQUEST).unwrap();
        delegations
    }

    fn receive_all(delegations: &mut Delegations, messages: &[ServerMsg]) -> Vec<Step> {
        messages
            .iter()
            .map(|message| delegations.receive(PEER, message))
            .collect()
    }

    fn requested() -> Delegations {
        let mut delegations = asked();
        receive_all(&mut delegations, &[old_history(), reset_history()]);
        delegations
    }

    fn answering() -> Delegations {
        let mut delegations = requested();
        delegations.receive(PEER, &turn_started(REQUEST));
        delegations
    }

    fn last_reply(steps: Vec<Step>) -> Option<Reply> {
        steps.into_iter().last().unwrap().reply
    }

    #[test]
    fn a_request_resets_the_peer_then_asks_and_collects_the_reply() {
        let mut delegations = asked();
        let steps = receive_all(
            &mut delegations,
            &[
                old_history(),
                reset_history(),
                turn_started(REQUEST),
                text_block(),
                delta("done"),
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(
            steps,
            [
                sends(ClientMsg::Reset),
                sends(request()),
                Step::default(),
                Step::default(),
                Step::default(),
                Step {
                    send: vec![],
                    reply: replied("done")
                },
            ]
        );
        assert!(!delegations.has_outstanding());
    }

    #[test]
    fn a_request_is_trimmed() {
        let mut delegations = Delegations::default();
        delegations.ask(PEER, " do it \n").unwrap();
        receive_all(&mut delegations, &[old_history()]);
        assert_eq!(
            delegations.receive(PEER, &reset_history()),
            sends(request())
        );
    }

    #[test]
    fn a_blank_request_is_refused() {
        let mut delegations = Delegations::default();
        assert_eq!(delegations.ask(PEER, " \n"), Err(Refusal::Blank));
        assert!(!delegations.has_outstanding());
    }

    #[test]
    fn a_second_request_to_a_busy_peer_is_refused() {
        let mut delegations = asked();
        assert_eq!(delegations.ask(PEER, "more"), Err(Refusal::AlreadyAsked));
        assert_eq!(delegations.ask("other", "more"), Ok(()));
        assert!(delegations.is_asked("other"));
    }

    #[test]
    fn a_peer_can_be_asked_again_once_it_has_answered() {
        let mut delegations = answering();
        delegations.receive(PEER, &ServerMsg::TurnDone);
        assert!(!delegations.is_asked(PEER));
        assert_eq!(delegations.ask(PEER, "more"), Ok(()));
    }

    #[test]
    fn peers_are_followed_apart() {
        let mut delegations = asked();
        delegations.ask("other", REQUEST).unwrap();
        delegations.receive(PEER, &old_history());
        assert_eq!(
            delegations.receive("other", &old_history()),
            sends(ClientMsg::Reset)
        );
    }

    #[test]
    fn messages_from_a_peer_not_asked_are_ignored() {
        let mut delegations = Delegations::default();
        assert_eq!(delegations.receive(PEER, &old_history()), Step::default());
    }

    #[test]
    fn nothing_is_sent_before_the_history_arrives() {
        let mut delegations = asked();
        let notice = ServerMsg::Notice { text: "n".into() };
        assert_eq!(delegations.receive(PEER, &notice), Step::default());
        assert_eq!(
            delegations.receive(PEER, &old_history()),
            sends(ClientMsg::Reset)
        );
    }

    #[test]
    fn a_busy_peer_is_asked_once_its_queued_reset_clears_it() {
        let mut delegations = asked();
        let busy = history(vec![entry(Role::User, "earlier")], true, vec![]);
        let steps = receive_all(
            &mut delegations,
            &[
                busy,
                ServerMsg::Queued(Pending::Reset),
                ServerMsg::TurnDone,
                reset_history(),
            ],
        );
        assert_eq!(
            steps,
            [
                sends(ClientMsg::Reset),
                Step::default(),
                Step::default(),
                sends(request()),
            ]
        );
    }

    #[test]
    fn a_refused_reset_fails_the_request() {
        let mut delegations = asked();
        delegations.receive(PEER, &old_history());
        let refused = ServerMsg::Refused {
            message: "busy".into(),
        };
        assert_eq!(delegations.receive(PEER, &refused).reply, failure("busy"));
        assert!(!delegations.has_outstanding());
    }

    #[test]
    fn a_history_from_before_the_reset_is_not_its_answer() {
        let mut delegations = asked();
        delegations.receive(PEER, &old_history());
        let still_busy = history(vec![], true, vec![]);
        let still_queued = history(vec![], false, vec!["q"]);
        for message in [old_history(), still_busy, still_queued, delta("x")] {
            assert_eq!(delegations.receive(PEER, &message), Step::default());
        }
        assert_eq!(
            delegations.receive(PEER, &reset_history()),
            sends(request())
        );
    }

    #[test]
    fn a_refused_request_fails() {
        let mut delegations = requested();
        let refused = ServerMsg::Refused {
            message: "detached".into(),
        };
        assert_eq!(
            delegations.receive(PEER, &refused).reply,
            failure("detached")
        );
    }

    #[test]
    fn output_before_the_request_is_accepted_is_not_its_reply() {
        let mut delegations = requested();
        receive_all(
            &mut delegations,
            &[turn_started("someone else"), text_block(), delta("theirs")],
        );
        let steps = receive_all(
            &mut delegations,
            &[turn_started(REQUEST), delta("mine"), ServerMsg::TurnDone],
        );
        assert_eq!(last_reply(steps), replied("mine"));
    }

    #[test]
    fn a_queued_request_is_answered_once_it_enters() {
        let mut delegations = requested();
        let steps = receive_all(
            &mut delegations,
            &[
                queued(REQUEST),
                delta("earlier work"),
                ServerMsg::TurnDone,
                ServerMsg::Inserted(Incoming::user(REQUEST)),
                delta("mine"),
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(steps[2], Step::default());
        assert_eq!(last_reply(steps), replied("mine"));
    }

    #[test]
    fn a_resent_history_holding_the_request_mid_reply_carries_on() {
        let mut delegations = requested();
        let streaming = history(
            vec![entry(Role::User, REQUEST), entry(Role::Assistant, "Hel")],
            true,
            vec![],
        );
        assert_eq!(delegations.receive(PEER, &streaming), Step::default());
        let steps = receive_all(&mut delegations, &[delta("lo"), ServerMsg::TurnDone]);
        assert_eq!(last_reply(steps), replied("Hello"));
    }

    #[test]
    fn a_resent_history_after_the_reply_finished_gives_the_reply() {
        let mut delegations = requested();
        let finished = history(
            vec![entry(Role::User, REQUEST), entry(Role::Assistant, "Bye")],
            false,
            vec![],
        );
        assert_eq!(delegations.receive(PEER, &finished).reply, replied("Bye"));
    }

    #[test]
    fn a_resent_history_still_queueing_the_request_keeps_waiting() {
        let mut delegations = requested();
        let waiting = history(vec![], true, vec!["first", REQUEST]);
        assert_eq!(delegations.receive(PEER, &waiting), Step::default());
        let inserted = |text: &str| ServerMsg::Inserted(Incoming::user(text));
        let steps = receive_all(
            &mut delegations,
            &[
                inserted("first"),
                delta("theirs"),
                inserted(REQUEST),
                delta("mine"),
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(last_reply(steps), replied("mine"));
    }

    #[test]
    fn a_resent_history_without_the_request_keeps_waiting() {
        let mut delegations = requested();
        let other = history(vec![entry(Role::Assistant, "x")], true, vec![]);
        assert_eq!(delegations.receive(PEER, &other), Step::default());
        let steps = receive_all(
            &mut delegations,
            &[turn_started(REQUEST), ServerMsg::TurnDone],
        );
        assert_eq!(last_reply(steps), replied(""));
    }

    #[test]
    fn a_reply_keeps_text_and_errors_but_not_thinking_or_notices() {
        let mut delegations = answering();
        let steps = receive_all(
            &mut delegations,
            &[
                ServerMsg::BlockStart {
                    kind: BlockKind::Thinking,
                },
                delta("hmm"),
                text_block(),
                delta("part"),
                ServerMsg::Notice { text: "n".into() },
                ServerMsg::Error {
                    message: "api down".into(),
                },
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(
            last_reply(steps),
            replied_with_errors("part", &["api down"])
        );
    }

    #[test]
    fn a_reply_ends_when_a_later_message_enters() {
        let mut delegations = answering();
        let inserted = ServerMsg::Inserted(Incoming::user("later"));
        let steps = receive_all(&mut delegations, &[delta("mine"), inserted]);
        assert_eq!(last_reply(steps), replied("mine"));
    }

    #[test]
    fn a_reply_goes_on_past_the_answers_of_agents_it_asked() {
        let mut delegations = answering();
        let helper_answered = ServerMsg::Inserted(Incoming::from_peer("helper", "42"));
        let steps = receive_all(
            &mut delegations,
            &[
                text_block(),
                delta("asking"),
                helper_answered,
                text_block(),
                delta("it is 42"),
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(last_reply(steps), replied("asking\n\nit is 42"));
    }

    #[test]
    fn a_resync_mid_reply_fills_in_what_was_missed() {
        let mut delegations = answering();
        let streaming = history(
            vec![entry(Role::User, REQUEST), entry(Role::Assistant, "Hello")],
            true,
            vec![],
        );
        let steps = receive_all(
            &mut delegations,
            &[
                text_block(),
                delta("Hel"),
                streaming,
                delta("!"),
                ServerMsg::TurnDone,
            ],
        );
        assert_eq!(last_reply(steps), replied("Hello!"));
    }

    #[test]
    fn a_resync_after_the_reply_finished_ends_it() {
        let mut delegations = answering();
        let finished = history(
            vec![entry(Role::User, REQUEST), entry(Role::Assistant, "Done")],
            false,
            vec![],
        );
        assert_eq!(delegations.receive(PEER, &finished).reply, replied("Done"));
    }

    #[test]
    fn being_replaced_fails_the_request_at_any_stage() {
        for mut delegations in [asked(), requested(), answering()] {
            let step = delegations.receive(PEER, &ServerMsg::Replaced);
            assert_eq!(step.reply, failure("another client took it over"));
        }
    }

    #[test]
    fn a_lost_connection_fails_the_request() {
        let mut delegations = answering();
        assert_eq!(
            delegations.disconnected(PEER),
            failure("the connection to it was lost before it answered")
        );
        assert!(!delegations.has_outstanding());
        assert_eq!(delegations.disconnected(PEER), None);
    }

    #[test]
    fn a_request_past_its_deadline_fails() {
        let mut delegations = requested();
        assert_eq!(
            delegations.expired(PEER),
            failure("it did not answer in time")
        );
        assert_eq!(delegations.expired(PEER), None);
    }

    #[test]
    fn refusals_explain_themselves() {
        assert_eq!(Refusal::Blank.to_string(), "the message is empty");
        assert_eq!(
            Refusal::AlreadyAsked.to_string(),
            "that agent is still working on an earlier request"
        );
    }
}
