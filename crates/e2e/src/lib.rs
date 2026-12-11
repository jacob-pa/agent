//! End-to-end tests and the demo, run against the real binaries.
//!
//! The tests in `tests/` build the `runner` (with the `stub` feature), `ui-linux` and the wasm
//! page, and need `trunk` and `firefox` on the `PATH`. Most run the runner on `llm::stub`: a
//! `[stub]` section in the config names a JSON script of replies and a file the runner appends
//! every model call to. A scripted human then chats through `ui-linux chat` and the page in
//! headless Firefox ([`browser`], [`chat_page`]), and the test checks what each renders and what
//! the model was sent. [`fake_anthropic`] stands in for the Anthropic API where the HTTP path
//! matters, and [`team`] runs several runners as a tree of agents.
//!
//! [`demo`] and [`keyword_model`] are the demo behind `script/demo.sh`.

pub mod browser;
pub mod chat_page;
pub mod demo;
pub mod fake_anthropic;
pub mod keyword_model;
mod net;
pub mod system;
pub mod team;
