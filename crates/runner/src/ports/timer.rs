use alloc::boxed::Box;
use core::time::Duration;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Timer: crate::MaybeSend + crate::MaybeSync {
    async fn sleep(&self, duration: Duration);
}
