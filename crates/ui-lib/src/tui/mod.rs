//! The full-screen terminal chat: [`app::App`] holds what is shown and turns keys into commands,
//! [`transcript`] renders the conversation, and [`line_editor`] edits the line being typed. The
//! caller owns the terminal, the key events and the connection.

pub mod app;
pub mod line_editor;
pub mod transcript;
