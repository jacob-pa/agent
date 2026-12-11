use ui_protocol::{BlockKind, Entry, Incoming, Pending, Role};
use wasm_bindgen::JsValue;
use web_sys::{Document, Element};

use crate::page::{NoteKind, View};

pub struct DomView {
    document: Document,
    log: Element,
    queued: Element,
    status: Element,
    current_entry: Option<Element>,
    current_block: Option<Element>,
}

impl DomView {
    pub fn new(document: Document, log: Element, queued: Element, status: Element) -> Self {
        Self {
            document,
            log,
            queued,
            status,
            current_entry: None,
            current_block: None,
        }
    }

    fn element(&self, class_name: &str, text: &str) -> Result<Element, JsValue> {
        let element = self.document.create_element("div")?;
        element.set_class_name(class_name);
        element.set_text_content(Some(text));
        Ok(element)
    }

    fn append_entry(&self, role: Role) -> Result<Element, JsValue> {
        let entry = self.element(entry_class(role), "")?;
        self.log.append_child(&entry)?;
        Ok(entry)
    }

    fn current_or_new_assistant_entry(&mut self) -> Result<Element, JsValue> {
        let entry = match self.current_entry.take() {
            Some(entry) => entry,
            None => self.append_entry(Role::Assistant)?,
        };
        self.current_entry = Some(entry.clone());
        Ok(entry)
    }

    fn try_render_entry(&mut self, entry: &Entry) -> Result<(), JsValue> {
        let element = self.append_entry(entry.role)?;
        if let Some(label) = sender_label(&entry.from) {
            element.set_class_name(REPLY_CLASS);
            let sender = self.element(SENDER_CLASS, &label)?;
            element.append_child(&sender)?;
        }
        for block in &entry.blocks {
            let block = self.element(block_class(block.kind), &block.text)?;
            element.append_child(&block)?;
        }
        Ok(())
    }

    fn try_begin_assistant_block(&mut self, kind: BlockKind) -> Result<(), JsValue> {
        let entry = self.current_or_new_assistant_entry()?;
        let block = self.element(block_class(kind), "")?;
        entry.append_child(&block)?;
        self.current_block = Some(block);
        Ok(())
    }

    fn try_append_to_current_block(&self, text: &str) -> Result<(), JsValue> {
        match &self.current_block {
            Some(block) => block.insert_adjacent_text("beforeend", text),
            None => Ok(()),
        }
    }

    fn try_show_queued(&self, queued: &[Pending]) -> Result<(), JsValue> {
        self.queued.set_inner_html("");
        for pending in queued {
            let message = self.element(QUEUED_CLASS, &queued_text(pending))?;
            self.queued.append_child(&message)?;
        }
        Ok(())
    }

    fn try_add_note(&self, kind: NoteKind, text: &str) -> Result<(), JsValue> {
        let note = self.element(kind.class_name(), text)?;
        self.log.append_child(&note)?;
        Ok(())
    }
}

// The chat logic has nowhere better to send a failed page update, so it goes to the console.
fn report(result: Result<(), JsValue>) {
    if let Err(error) = result {
        web_sys::console::error_2(&"updating the page failed:".into(), &error);
    }
}

impl View for DomView {
    fn clear(&mut self) {
        self.log.set_inner_html("");
        self.end_current_entry();
    }

    fn render_entry(&mut self, entry: &Entry) {
        report(self.try_render_entry(entry));
    }

    fn begin_assistant_block(&mut self, kind: BlockKind) {
        report(self.try_begin_assistant_block(kind));
    }

    fn append_to_current_block(&mut self, text: &str) {
        report(self.try_append_to_current_block(text));
    }

    fn end_current_entry(&mut self) {
        self.current_entry = None;
        self.current_block = None;
    }

    fn resume_last_entry(&mut self) {
        self.current_entry = self.log.last_element_child();
        self.current_block = self
            .current_entry
            .as_ref()
            .and_then(Element::last_element_child);
    }

    fn add_note(&mut self, kind: NoteKind, text: &str) {
        report(self.try_add_note(kind, text));
    }

    fn show_queued(&mut self, queued: &[Pending]) {
        report(self.try_show_queued(queued));
    }

    fn set_status(&mut self, text: &str) {
        self.status.set_text_content(Some(text));
    }

    fn scroll_to_bottom(&mut self) {
        self.log.set_scroll_top(self.log.scroll_height());
    }
}

const QUEUED_CLASS: &str = "entry user queued";
const QUEUED_RESET: &str = "New session: the conversation clears once the agent finishes.";
const REPLY_CLASS: &str = "entry user reply";
const SENDER_CLASS: &str = "sender";

fn sender_label(from: &str) -> Option<String> {
    (!from.is_empty()).then(|| format!("Reply from {from}"))
}

// A queued reply is shown in full once the agent reads it, so while it waits only its sender is.
fn queued_text(pending: &Pending) -> String {
    match pending {
        Pending::Message(Incoming { text, from }) => {
            sender_label(from).unwrap_or_else(|| text.clone())
        }
        Pending::Reset => QUEUED_RESET.into(),
    }
}

fn entry_class(role: Role) -> &'static str {
    match role {
        Role::User => "entry user",
        Role::Assistant => "entry assistant",
    }
}

fn block_class(kind: BlockKind) -> &'static str {
    match kind {
        BlockKind::Text => "block text",
        BlockKind::Thinking => "block thinking",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_classes() {
        assert_eq!(entry_class(Role::User), "entry user");
        assert_eq!(entry_class(Role::Assistant), "entry assistant");
    }

    #[test]
    fn only_a_reply_is_labelled_with_its_sender() {
        assert_eq!(sender_label("helper").as_deref(), Some("Reply from helper"));
        assert_eq!(sender_label(""), None);
    }

    #[test]
    fn a_queued_message_shows_its_text_and_a_queued_reply_its_sender() {
        assert_eq!(queued_text(&Pending::user("hi")), "hi");
        assert_eq!(
            queued_text(&Pending::Message(Incoming::from_peer("helper", "long"))),
            "Reply from helper"
        );
    }

    #[test]
    fn a_queued_reset_says_what_will_happen() {
        assert_eq!(queued_text(&Pending::Reset), QUEUED_RESET);
    }

    #[test]
    fn block_classes() {
        assert_eq!(block_class(BlockKind::Text), "block text");
        assert_eq!(block_class(BlockKind::Thinking), "block thinking");
    }
}
