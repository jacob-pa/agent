//! The agent itself, `no_std` + `alloc` so it runs on the ESP32-C3 as well as on Linux.
//!
//! [`agent::Agent`] owns the session and runs the loop: it calls the model, runs every tool call
//! the reply asks for, sends all the results back in one message, and repeats until the model
//! stops. [`Hub`] is what clients, other agents and wake-ups talk to. It serves one client at
//! a time: a new one takes over and is sent the history, including a reply still streaming.
//! Messages that arrive mid-turn are queued and read before the next model call. Storage, the
//! clock and power saving are traits in [`platform`] that each binary implements.
//!
//! To add a tool, implement [`tools::Tool`]: a name, a description for the model, an `Input` type
//! that derives `Deserialize` and `JsonSchema`, and an async `run` that takes it. The model's input
//! is untrusted: it is parsed into `Input`, refusing unknown fields, before `run` sees it, and the
//! schema the model is shown is generated from the same type. Then add it to the `Toolbox` the
//! binary hands to `Agent::new`. Tools every platform offers live in [`tools`].
//!
//! The C3 has no atomic compare-and-swap, so shared state is leaked into `&'static` references
//! by [`leak`] instead of living in an `Arc`, and locks come from `embassy-sync`. Its network
//! stack is not `Send`, so the firmware turns off the default `send` feature, which drops the
//! `Send` bounds from the platform traits.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod agent;
mod broadcast;
pub mod calendar;
pub mod clients;
pub mod config;
pub mod connection;
pub mod executor;
mod hub;
pub mod peer;
pub mod platform;
pub mod session;
pub mod shutdown;
pub mod sites;
#[cfg(test)]
mod test_clock;
#[cfg(test)]
mod test_log;
pub mod tools;
mod transcript;
mod wake_ups;

pub use broadcast::Receiver;
pub use hub::{EVENT_BACKLOG, Hub};
pub use llm::{MaybeSend, MaybeSync};

// Shared state lives as long as the process (or, on a device, until it resets), and `Arc` needs
// atomics the ESP32-C3 lacks, so it is leaked once at startup and never freed.
pub fn leak<T>(value: T) -> &'static T {
    alloc::boxed::Box::leak(alloc::boxed::Box::new(value))
}
