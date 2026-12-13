use alloc::boxed::Box;
use core::time::Duration;

use embassy_time::Instant;
use runner::platform::clock::Clock;

use crate::platform::timer::embassy_duration;

pub struct EmbassyClock;

#[async_trait::async_trait(?Send)]
impl Clock for EmbassyClock {
    fn now(&self) -> Duration {
        Duration::from_micros(Instant::now().as_micros())
    }

    async fn sleep_until(&self, deadline: Duration) {
        let at = Instant::from_micros(0) + embassy_duration(deadline);
        embassy_time::Timer::at(at).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sleeps_until_the_deadline_it_was_given() {
        let deadline = EmbassyClock.now() + Duration::from_millis(20);
        EmbassyClock.sleep_until(deadline).await;
        assert!(EmbassyClock.now() >= deadline);
    }

    #[tokio::test]
    async fn a_deadline_already_passed_does_not_wait() {
        let started = EmbassyClock.now();
        EmbassyClock.sleep_until(Duration::ZERO).await;
        assert!(EmbassyClock.now() - started < Duration::from_secs(1));
    }
}
