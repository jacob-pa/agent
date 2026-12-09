use alloc::boxed::Box;
use core::time::Duration;

use runner::platform::timer::Timer;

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
