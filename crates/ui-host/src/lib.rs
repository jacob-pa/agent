//! The host side of driven mode: the process that runs the agent loop and calls tools on
//! executors. [`link::ExecutorLink`] is one executor, reached over any futures transport of
//! `ui_protocol::tool_host` frames, and [`remote_tool`] turns its tools into tools of the local
//! agent, named `<executor>_<tool>`. It needs no runtime beyond futures, so a page can use it too.

pub mod link;
pub mod remote_tool;

pub use link::ExecutorLink;
