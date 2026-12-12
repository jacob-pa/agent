//! The firmware's agent tools, its client for the [`agents`] it may ask, and its [`config`],
//! `no_std` with the socket and radio behind traits, so they build and test on the host. The firmware implements those traits and adds the
//! tools of each kit its config lists to the `Toolbox` in its `device_tools`. Use the network tools only on networks you own or may test.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod agents;
pub mod config;
mod elapsed;
pub mod files;
pub mod memory;
#[cfg(test)]
mod ram_flash;
pub mod time;
pub mod tools;
pub mod window;
