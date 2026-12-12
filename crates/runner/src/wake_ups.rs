use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::pending;
use core::time::Duration;

use embassy_futures::select::{Either, select};

use crate::hub::Hub;
use crate::platform::clock::Clock;

pub const MAX_PENDING: usize = 8;
pub const SENDER: &str = "timer";

#[derive(Clone, Debug, PartialEq)]
pub struct WakeUp {
    pub after: Duration,
    pub note: String,
}

#[derive(Default)]
pub struct WakeUps {
    requested: VecDeque<WakeUp>,
    pending: usize,
}

#[derive(Debug, PartialEq)]
pub struct TooMany;

pub async fn keep(hub: &'static Hub, clock: &dyn Clock) -> ! {
    let mut due: Vec<(Duration, WakeUp)> = Vec::new();
    loop {
        match select(hub.next_wake_up_request(), next_due(clock, &due)).await {
            Either::First(wake_up) => due.push((clock.now() + wake_up.after, wake_up)),
            Either::Second(index) => hub.wake_up(&due.swap_remove(index).1).await,
        }
    }
}

async fn next_due(clock: &dyn Clock, due: &[(Duration, WakeUp)]) -> usize {
    let earliest = due
        .iter()
        .enumerate()
        .min_by_key(|(_, (deadline, _))| deadline);
    match earliest {
        Some((index, (deadline, _))) => {
            clock.sleep_until(*deadline).await;
            index
        }
        None => pending().await,
    }
}

pub fn message(wake_up: &WakeUp) -> String {
    format!(
        "[The wake-up you set {} seconds ago]\n{}",
        wake_up.after.as_secs(),
        wake_up.note
    )
}

impl WakeUps {
    pub fn schedule(&mut self, wake_up: WakeUp) -> Result<(), TooMany> {
        if self.pending >= MAX_PENDING {
            return Err(TooMany);
        }
        self.pending += 1;
        self.requested.push_back(wake_up);
        Ok(())
    }

    pub fn take_request(&mut self) -> Option<WakeUp> {
        self.requested.pop_front()
    }

    pub fn fired(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }

    pub fn has_pending(&self) -> bool {
        self.pending > 0
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::vec;
    use alloc::vec::Vec;

    use ui_protocol::{Incoming, Pending, ServerMsg};

    use super::*;
    use crate::hub::{drain, test_hub};
    use crate::test_clock::TokioClock;

    fn wake_up(seconds: u64, note: &str) -> WakeUp {
        WakeUp {
            after: Duration::from_secs(seconds),
            note: note.into(),
        }
    }

    fn queued(wake_up: &WakeUp) -> ServerMsg {
        ServerMsg::Queued(Pending::Message(Incoming::from_peer(
            SENDER,
            message(wake_up),
        )))
    }

    #[test]
    fn nothing_is_pending_at_first() {
        let mut wake_ups = WakeUps::default();
        assert!(!wake_ups.has_pending());
        assert_eq!(wake_ups.take_request(), None);
    }

    #[test]
    fn scheduled_wake_ups_are_requested_in_order_and_pending_until_fired() {
        let mut wake_ups = WakeUps::default();
        wake_ups.schedule(wake_up(1, "a")).unwrap();
        wake_ups.schedule(wake_up(2, "b")).unwrap();
        assert_eq!(wake_ups.take_request(), Some(wake_up(1, "a")));
        assert_eq!(wake_ups.take_request(), Some(wake_up(2, "b")));
        wake_ups.fired();
        assert!(wake_ups.has_pending());
        wake_ups.fired();
        assert!(!wake_ups.has_pending());
    }

    #[test]
    fn no_more_than_the_limit_may_be_pending() {
        let mut wake_ups = WakeUps::default();
        for _ in 0..MAX_PENDING {
            wake_ups.schedule(wake_up(1, "")).unwrap();
        }
        assert_eq!(wake_ups.schedule(wake_up(1, "")), Err(TooMany));
        wake_ups.fired();
        assert_eq!(wake_ups.schedule(wake_up(1, "")), Ok(()));
    }

    #[test]
    fn firing_with_nothing_pending_stays_at_zero() {
        let mut wake_ups = WakeUps::default();
        wake_ups.fired();
        assert!(!wake_ups.has_pending());
    }

    #[test]
    fn the_message_says_how_long_ago_it_was_set_and_carries_the_note() {
        assert_eq!(
            message(&wake_up(90, "check the oven")),
            "[The wake-up you set 90 seconds ago]\ncheck the oven"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn wake_ups_fire_in_order_of_when_they_are_due() {
        let (hub, store) = test_hub(vec![]);
        store.append.returns.set_fn(|_| Ok(()));
        let mut events = hub.lock().await.connect_client().events;
        let keeping = tokio::spawn(keep(hub, Box::leak(Box::new(TokioClock::new()))));
        let (late, early) = (wake_up(60, "late"), wake_up(10, "early"));
        hub.schedule_wake_up(late.clone()).await.unwrap();
        hub.schedule_wake_up(early.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(11)).await;
        assert_eq!(drain(&mut events), [queued(&early)]);
        tokio::time::sleep(Duration::from_secs(50)).await;
        assert_eq!(drain(&mut events), [queued(&late)]);
        assert!(!hub.lock().await.has_pending_wake_ups());
        keeping.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_wake_up_set_while_others_wait_still_fires() {
        let (hub, store) = test_hub(vec![]);
        store.append.returns.set_fn(|_| Ok(()));
        let mut events = hub.lock().await.connect_client().events;
        let keeping = tokio::spawn(keep(hub, Box::leak(Box::new(TokioClock::new()))));
        hub.schedule_wake_up(wake_up(100, "long")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        let short = wake_up(1, "short");
        hub.schedule_wake_up(short.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let fired: Vec<ServerMsg> = drain(&mut events);
        assert_eq!(fired, [queued(&short)]);
        keeping.abort();
    }
}
