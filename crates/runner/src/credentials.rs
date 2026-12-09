use alloc::boxed::Box;
use alloc::string::String;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Credentials: crate::MaybeSend + crate::MaybeSync {
    async fn header(&self) -> anyhow::Result<AuthHeader>;
}

// Each provider decides which HTTP header carries the secret.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthHeader {
    ApiKey(String),
    Bearer(String),
}
