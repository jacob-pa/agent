#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod agent;
pub mod broadcast;
pub mod clients;
pub mod config;
pub mod connection;
pub mod conversation;
pub mod hub;
pub mod model;
pub mod platform;
pub mod providers;
pub mod session;
#[cfg(test)]
mod test_log;
pub mod tools;
mod transcript;
pub mod transport;

pub use maybe_send::{MaybeSend, MaybeSync};

// Shared state lives as long as the process (or, on a device, until it resets), and `Arc` needs
// atomics the ESP32-C3 lacks, so it is leaked once at startup and never freed.
pub fn leak<T>(value: T) -> &'static T {
    alloc::boxed::Box::leak(alloc::boxed::Box::new(value))
}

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
