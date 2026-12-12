use ui_lib::chat::transcript::{Item, NoteKind};
use ui_protocol::{Block, BlockKind, Incoming, Pending};
use wasm_bindgen::JsValue;
use web_sys::{Document, Element};

use crate::page::View;

pub struct DomView {
    document: Document,
    log: Element,
    queued: Element,
    status: Element,
    items: Vec<Element>,
}

impl DomView {
    pub fn new(document: Document, log: Element, queued: Element, status: Element) -> Self {
        Self {
            document,
            log,
            queued,
            status,
            items: Vec::new(),
        }
    }

    fn element(&self, class_name: &str, text: &str) -> Result<Element, JsValue> {
        let element = self.document.create_element("div")?;
        element.set_class_name(class_name);
        element.set_text_content(Some(text));
        Ok(element)
    }

    fn append_element(
        &self,
        parent: &Element,
        class_name: &str,
        text: &str,
    ) -> Result<(), JsValue> {
        let child = self.element(class_name, text)?;
        parent.append_child(&child)?;
        Ok(())
    }

    fn try_add_item(&mut self, item: &Item) -> Result<(), JsValue> {
        let element = match item {
            Item::Message(incoming) => self.message(incoming)?,
            Item::Reply(blocks) => self.reply(blocks)?,
            Item::Note { kind, text } => self.element(note_class(*kind), text)?,
        };
        self.log.append_child(&element)?;
        self.items.push(element);
        Ok(())
    }

    fn message(&self, Incoming { text, from }: &Incoming) -> Result<Element, JsValue> {
        let entry = self.element(USER_CLASS, "")?;
        if let Some(label) = sender_label(from) {
            entry.set_class_name(REPLY_CLASS);
            self.append_element(&entry, SENDER_CLASS, &label)?;
        }
        self.append_element(&entry, block_class(BlockKind::Text), text)?;
        Ok(entry)
    }

    fn reply(&self, blocks: &[Block]) -> Result<Element, JsValue> {
        let entry = self.element(ASSISTANT_CLASS, "")?;
        for block in blocks {
            self.append_element(&entry, block_class(block.kind), &block.text)?;
        }
        Ok(entry)
    }

    fn try_add_block(&self, item: usize, kind: BlockKind) -> Result<(), JsValue> {
        let Some(entry) = self.items.get(item) else {
            return Ok(());
        };
        self.append_element(entry, block_class(kind), "")
    }

    fn try_append(&self, item: usize, text: &str) -> Result<(), JsValue> {
        let block = self.items.get(item).and_then(Element::last_element_child);
        match block {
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
}

// The chat logic has nowhere better to send a failed page update, so it goes to the console.
fn report(result: Result<(), JsValue>) {
    if let Err(error) = result {
        web_sys::console::error_2(&"updating the page failed:".into(), &error);
    }
}

impl View for DomView {
    fn show_items(&mut self, items: &[Item]) {
        self.log.set_inner_html("");
        self.items.clear();
        for item in items {
            self.add_item(item);
        }
    }

    fn add_item(&mut self, item: &Item) {
        report(self.try_add_item(item));
    }

    fn add_block(&mut self, item: usize, kind: BlockKind) {
        report(self.try_add_block(item, kind));
    }

    fn append(&mut self, item: usize, text: &str) {
        report(self.try_append(item, text));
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

const USER_CLASS: &str = "entry user";
const ASSISTANT_CLASS: &str = "entry assistant";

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

fn note_class(kind: NoteKind) -> &'static str {
    match kind {
        NoteKind::Notice => "note notice",
        NoteKind::Error => "note error",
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
    fn note_classes() {
        assert_eq!(note_class(NoteKind::Notice), "note notice");
        assert_eq!(note_class(NoteKind::Error), "note error");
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
