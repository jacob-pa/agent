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
