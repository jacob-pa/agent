use alloc::boxed::Box;
use core::time::Duration;

// Times are measured from when the clock started, so the core needs no calendar or epoch.
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Clock: crate::MaybeSend + crate::MaybeSync {
    fn now(&self) -> Duration;
    async fn sleep_until(&self, deadline: Duration);
}
