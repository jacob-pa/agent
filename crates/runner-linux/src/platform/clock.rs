use std::time::Duration;

use async_trait::async_trait;
use runner::platform::clock::Clock;
use tokio::time::Instant;

pub struct TokioClock {
    started: Instant,
}

impl TokioClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

#[async_trait]
impl Clock for TokioClock {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    async fn sleep_until(&self, deadline: Duration) {
        tokio::time::sleep_until(self.started + deadline).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn time_is_measured_from_when_the_clock_started() {
        let clock = TokioClock::new();
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(clock.now(), Duration::from_secs(4));
    }

    #[tokio::test(start_paused = true)]
    async fn sleeps_until_the_deadline() {
        let clock = TokioClock::new();
        tokio::time::advance(Duration::from_secs(2)).await;
        clock.sleep_until(Duration::from_secs(5)).await;
        assert_eq!(clock.now(), Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_already_passed_does_not_wait() {
        let clock = TokioClock::new();
        tokio::time::advance(Duration::from_secs(9)).await;
        clock.sleep_until(Duration::from_secs(5)).await;
        assert_eq!(clock.now(), Duration::from_secs(9));
    }
}
