#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod agent;
pub mod broadcast;
pub mod clients;
pub mod config;
pub mod connection;
pub mod hub;
pub mod peer;
pub mod platform;
pub mod session;
#[cfg(test)]
mod test_clock;
#[cfg(test)]
mod test_log;
pub mod tools;
mod transcript;
pub mod wake_ups;

pub use llm::{MaybeSend, MaybeSync};

// Shared state lives as long as the process (or, on a device, until it resets), and `Arc` needs
// atomics the ESP32-C3 lacks, so it is leaked once at startup and never freed.
pub fn leak<T>(value: T) -> &'static T {
    alloc::boxed::Box::leak(alloc::boxed::Box::new(value))
}
