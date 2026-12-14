//! The runner on a microcontroller, for any chip embassy-net runs on. It holds the agent's tools,
//! its client for the [`agents`] it may ask, its [`config`], the servers for chats and websites
//! and the [`firmware`] that starts them all; a chip's crate supplies only a
//! [`firmware::Board`] and the tasks embassy needs. It builds and tests on the host, the sockets on a real embassy-net
//! stack over a loopback driver. Use the network tools only on networks you own or may test.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod agents;
pub mod config;
mod elapsed;
pub mod executor;
pub mod files;
pub mod firmware;
#[cfg(test)]
mod loopback;
pub mod memory;
pub mod platform;
pub mod radio;
#[cfg(test)]
mod ram_flash;
pub mod secrets;
pub mod site;
pub mod time;
pub mod tools;
pub mod websocket;
pub mod window;
#[cfg(test)]
mod ws_client;
