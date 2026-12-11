//! What the terminal chat and the web page share: the [`transcript`] they show, and the
//! [`editor`] for the text being typed where the UI has no text box of its own. Nothing here
//! draws; each UI renders it its own way.

pub mod editor;
pub mod transcript;
