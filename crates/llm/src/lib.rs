//! The interface to the model and the providers behind it, `no_std` + `alloc` so the ESP32
//! firmware can use it too.
//!
//! The runner calls a [`model::Model`] over the provider-neutral types in [`conversation`]. The
//! session is stored in those types, so changing `provider` in the config and restarting keeps
//! the conversation. Data only one provider understands, such as thinking signatures, stays with
//! its block and is sent back only to that provider.
//!
//! Each module in [`providers`] translates to and from one API, and [`Transport`] holds the
//! retries and SSE parsing they share. HTTP, credentials and timers are traits in [`platform`]
//! that each binary implements. The `stub` feature adds `stub::StubModel`, which replies from a
//! script and records every call, for the end-to-end tests.
//!
//! To add a provider, add a module to [`providers`] with a type that implements `Model` and a
//! `PROFILE` naming its default API base, credential variables, CA certificate variable and how
//! to build the model. Then add a variant to [`providers::Provider`] that returns that `PROFILE`,
//! and list the provider in `package/agent.toml`.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod config;
pub mod conversation;
mod decoding;
pub mod model;
pub mod platform;
pub mod providers;
#[cfg(any(test, feature = "stub"))]
pub mod stub;
#[cfg(test)]
mod test_log;
mod transport;

pub use maybe_send::{MaybeSend, MaybeSync};
pub use providers::build_model;
pub use transport::Transport;

// Single-threaded embedded executors hold types that are not Send, such as network stacks, so
// the platform traits only demand Send and Sync when the `send` feature asks for them.
#[cfg(feature = "send")]
mod maybe_send {
    pub trait MaybeSend: Send {}
    impl<T: Send + ?Sized> MaybeSend for T {}

    pub trait MaybeSync: Sync {}
    impl<T: Sync + ?Sized> MaybeSync for T {}
}

#[cfg(not(feature = "send"))]
mod maybe_send {
    pub trait MaybeSend {}
    impl<T: ?Sized> MaybeSend for T {}

    pub trait MaybeSync {}
    impl<T: ?Sized> MaybeSync for T {}
}
