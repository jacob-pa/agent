//! The time of day, which the chip lacks: [`keep_synced`] asks an SNTP server in the background
//! and [`SntpClock`] adds the answer to the uptime. Once synced, a failed resync keeps the last
//! answer, since the uptime keeps counting.

pub mod sntp;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;

use runner::platform::clock::Clock;
use runner::platform::wall_clock::{TimeReading, WallClock};

use crate::elapsed::elapsed;

pub const SYNC_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
pub const RETRY_INTERVAL: Duration = Duration::from_secs(60);

#[cfg_attr(test, autospy::autospy)]
#[async_trait::async_trait(?Send)]
pub trait TimeServer {
    async fn exchange(&self, request: [u8; sntp::PACKET_BYTES]) -> Result<Vec<u8>, String>;
}

pub struct SntpClock {
    server: String,
    uptime: &'static dyn Clock,
    state: RefCell<SyncState>,
}

enum SyncState {
    Syncing,
    Synced {
        unix_micros_at_start: u64,
        at_uptime: Duration,
    },
    Failed(String),
}

pub async fn keep_synced(clock: &SntpClock, server: &dyn TimeServer) -> ! {
    loop {
        let wait = clock.sync(server).await;
        clock.uptime.sleep_until(clock.uptime.now() + wait).await;
    }
}

impl WallClock for SntpClock {
    fn read(&self) -> TimeReading {
        match &*self.state.borrow() {
            SyncState::Synced {
                unix_micros_at_start,
                at_uptime,
            } => self.known(*unix_micros_at_start, *at_uptime),
            SyncState::Syncing => {
                TimeReading::Unknown(format!("syncing with {} is in progress", self.server))
            }
            SyncState::Failed(error) => TimeReading::Unknown(format!(
                "syncing with {} failed ({error}); it is tried again every {}",
                self.server,
                elapsed(RETRY_INTERVAL.as_secs())
            )),
        }
    }
}

impl SntpClock {
    pub fn new(server: String, uptime: &'static dyn Clock) -> Self {
        Self {
            server,
            uptime,
            state: RefCell::new(SyncState::Syncing),
        }
    }

    pub async fn sync(&self, server: &dyn TimeServer) -> Duration {
        match self.ask(server).await {
            Ok(unix_micros_at_start) => {
                self.synced(unix_micros_at_start);
                SYNC_INTERVAL
            }
            Err(error) => {
                self.failed(error);
                RETRY_INTERVAL
            }
        }
    }

    async fn ask(&self, server: &dyn TimeServer) -> Result<u64, String> {
        let sent = self.uptime_micros();
        let origin = sent.to_be_bytes();
        let reply = server.exchange(sntp::request(origin)).await?;
        let received = self.uptime_micros();
        let times = sntp::parse_reply(&reply, origin)?;
        sntp::unix_micros_at_start(sent, times, received)
    }

    fn synced(&self, unix_micros_at_start: u64) {
        *self.state.borrow_mut() = SyncState::Synced {
            unix_micros_at_start,
            at_uptime: self.uptime.now(),
        };
    }

    fn failed(&self, error: String) {
        let mut state = self.state.borrow_mut();
        if !matches!(*state, SyncState::Synced { .. }) {
            *state = SyncState::Failed(error);
        }
    }

    fn known(&self, unix_micros_at_start: u64, at_uptime: Duration) -> TimeReading {
        let now = self.uptime.now();
        let since_sync = now.saturating_sub(at_uptime).as_secs();
        TimeReading::Known {
            unix_seconds: (unix_micros_at_start + self.uptime_micros()) / 1_000_000,
            source: format!("{}, synced {} ago", self.server, elapsed(since_sync)),
        }
    }

    fn uptime_micros(&self) -> u64 {
        u64::try_from(self.uptime.now().as_micros()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::cell::Cell;
    use core::future::{Future, pending};
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use super::*;
    use sntp::tests::{UNIX_SECONDS, ntp, reply};

    struct FakeUptime {
        now: Cell<Duration>,
        sleeps: Cell<usize>,
        sleeps_before_hanging: usize,
    }

    #[async_trait::async_trait(?Send)]
    impl Clock for FakeUptime {
        fn now(&self) -> Duration {
            self.now.get()
        }

        async fn sleep_until(&self, deadline: Duration) {
            self.sleeps.set(self.sleeps.get() + 1);
            if self.sleeps.get() > self.sleeps_before_hanging {
                pending::<()>().await;
            }
            self.now.set(deadline);
        }
    }

    fn uptime_at(seconds: u64, sleeps_before_hanging: usize) -> &'static FakeUptime {
        runner::leak(FakeUptime {
            now: Cell::new(Duration::from_secs(seconds)),
            sleeps: Cell::new(0),
            sleeps_before_hanging,
        })
    }

    fn clock_on(uptime: &'static FakeUptime) -> SntpClock {
        SntpClock::new("pool.ntp.org".into(), uptime)
    }

    fn answering(server_unix_seconds: u64) -> TimeServerSpy {
        let server = TimeServerSpy::default();
        server.exchange.returns.set_fn(move |request| {
            let origin = request[40..].try_into().unwrap();
            let time = ntp(server_unix_seconds, false);
            Ok(reply(origin, time, time))
        });
        server
    }

    fn failing(error: &'static str) -> TimeServerSpy {
        let server = TimeServerSpy::default();
        server.exchange.returns.set_fn(move |_| Err(error.into()));
        server
    }

    fn unknown(why: &str) -> TimeReading {
        TimeReading::Unknown(why.into())
    }

    fn known(unix_seconds: u64, source: &str) -> TimeReading {
        TimeReading::Known {
            unix_seconds,
            source: source.into(),
        }
    }

    #[test]
    fn says_syncing_is_in_progress_before_the_first_answer() {
        let clock = clock_on(uptime_at(5, 0));
        assert_eq!(
            clock.read(),
            unknown("syncing with pool.ntp.org is in progress")
        );
    }

    #[tokio::test]
    async fn a_sync_sets_the_time_and_waits_hours_for_the_next() {
        let uptime = uptime_at(100, 0);
        let clock = clock_on(uptime);
        assert_eq!(clock.sync(&answering(UNIX_SECONDS)).await, SYNC_INTERVAL);
        assert_eq!(
            clock.read(),
            known(UNIX_SECONDS, "pool.ntp.org, synced 0 s ago")
        );
        uptime.now.set(Duration::from_secs(100 + 3_725));
        assert_eq!(
            clock.read(),
            known(
                UNIX_SECONDS + 3_725,
                "pool.ntp.org, synced 1 h 2 min 5 s ago"
            )
        );
    }

    #[tokio::test]
    async fn the_request_carries_the_uptime_as_its_origin() {
        let clock = clock_on(uptime_at(2, 0));
        let server = answering(UNIX_SECONDS);
        clock.sync(&server).await;
        let request = server.exchange.arguments.take().remove(0);
        assert_eq!(request[40..], 2_000_000u64.to_be_bytes());
    }

    #[tokio::test]
    async fn a_failed_first_sync_reports_its_error_and_retries_within_a_minute() {
        let clock = clock_on(uptime_at(5, 0));
        assert_eq!(clock.sync(&failing("no answer")).await, RETRY_INTERVAL);
        assert_eq!(
            clock.read(),
            unknown(
                "syncing with pool.ntp.org failed (no answer); it is tried again every 1 min 0 s"
            )
        );
    }

    #[tokio::test]
    async fn a_reply_that_cannot_be_used_is_a_failure() {
        let clock = clock_on(uptime_at(5, 0));
        let server = TimeServerSpy::default();
        server.exchange.returns.set([Ok(vec![0; 3])]);
        clock.sync(&server).await;
        assert_eq!(
            clock.read(),
            unknown(
                "syncing with pool.ntp.org failed (the reply is 3 bytes, too short for SNTP); \
                 it is tried again every 1 min 0 s"
            )
        );
    }

    #[tokio::test]
    async fn a_failed_resync_keeps_the_time_it_had() {
        let clock = clock_on(uptime_at(5, 0));
        clock.sync(&answering(UNIX_SECONDS)).await;
        assert_eq!(clock.sync(&failing("no answer")).await, RETRY_INTERVAL);
        assert_eq!(
            clock.read(),
            known(UNIX_SECONDS, "pool.ntp.org, synced 0 s ago")
        );
    }

    #[tokio::test]
    async fn a_later_sync_after_a_failure_sets_the_time() {
        let clock = clock_on(uptime_at(5, 0));
        clock.sync(&failing("no answer")).await;
        clock.sync(&answering(UNIX_SECONDS)).await;
        assert_eq!(
            clock.read(),
            known(UNIX_SECONDS, "pool.ntp.org, synced 0 s ago")
        );
    }

    #[test]
    fn an_uptime_too_long_for_microseconds_is_held_at_the_largest() {
        let uptime = uptime_at(0, 0);
        uptime.now.set(Duration::MAX);
        assert_eq!(clock_on(uptime).uptime_micros(), u64::MAX);
    }

    #[test]
    fn keeping_synced_retries_soon_after_a_failure_and_waits_long_after_a_sync() {
        let uptime = uptime_at(0, 2);
        let clock = clock_on(uptime);
        let server = TimeServerSpy::default();
        let time = ntp(UNIX_SECONDS, false);
        server.exchange.returns.set_fn(move |request| {
            let origin: [u8; 8] = request[40..].try_into().unwrap();
            match u64::from_be_bytes(origin) {
                0 => Err("no answer".into()),
                _ => Ok(reply(origin, time, time)),
            }
        });
        let mut keeping = pin!(keep_synced(&clock, &server));
        let poll = keeping
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        assert!(matches!(poll, Poll::Pending));
        assert_eq!(server.exchange.arguments.take().len(), 3);
        assert_eq!(uptime.now(), RETRY_INTERVAL + SYNC_INTERVAL);
        assert!(matches!(clock.read(), TimeReading::Known { .. }));
    }
}
