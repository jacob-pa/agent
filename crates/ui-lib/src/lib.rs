//! Talks to a runner over any futures transport, keeping no state beyond the protocol's.
//!
//! [`async_client::AsyncClient`] drives `ui_protocol::client` over a `Sink` of client messages
//! and a `Stream` of server messages, so any transport fits. [`ask`] prints the reply to one
//! message, [`terminal`] renders the chat as terminal text for piped use, and [`chat`] is what
//! the full-screen terminal chat in `ui-linux` shares with the web page.

pub mod ask;
pub mod async_client;
pub mod chat;
pub mod terminal;
