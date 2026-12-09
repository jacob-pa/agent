use alloc::boxed::Box;
use core::time::Duration;

use runner::credentials::{AuthHeader, Credentials};
use runner::timer::Timer;

pub struct ApiKey(pub &'static str);

#[async_trait::async_trait(?Send)]
impl Credentials for ApiKey {
    async fn header(&self) -> anyhow::Result<AuthHeader> {
        Ok(AuthHeader::ApiKey(self.0.into()))
    }
}

pub struct EmbassyTimer;

#[async_trait::async_trait(?Send)]
impl Timer for EmbassyTimer {
    async fn sleep(&self, duration: Duration) {
        let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        embassy_time::Timer::after_micros(micros).await;
    }
}
