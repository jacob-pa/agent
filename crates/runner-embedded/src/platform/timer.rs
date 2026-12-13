use alloc::boxed::Box;
use core::time::Duration;

use llm::platform::timer::Timer;

pub struct EmbassyTimer;

#[async_trait::async_trait(?Send)]
impl Timer for EmbassyTimer {
    async fn sleep(&self, duration: Duration) {
        embassy_time::Timer::after(embassy_duration(duration)).await;
    }
}

pub fn embassy_duration(duration: Duration) -> embassy_time::Duration {
    let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
    embassy_time::Duration::from_micros(micros)
}

#[cfg(test)]
mod tests {
    use embassy_time::Instant;

    use super::*;

    #[tokio::test]
    async fn sleeps_for_the_duration() {
        let started = Instant::now();
        EmbassyTimer.sleep(Duration::from_millis(20)).await;
        assert!(started.elapsed() >= embassy_time::Duration::from_millis(20));
    }

    #[test]
    fn converts_to_embassy_microseconds() {
        let converted = embassy_duration(Duration::from_millis(1500));
        assert_eq!(converted, embassy_time::Duration::from_micros(1_500_000));
    }

    #[test]
    fn a_duration_too_long_for_embassy_becomes_its_longest() {
        let converted = embassy_duration(Duration::MAX);
        assert_eq!(converted, embassy_time::Duration::from_micros(u64::MAX));
    }
}
