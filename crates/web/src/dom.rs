use protocol::{BlockKind, Entry, Role};
use web_sys::{Document, Element};

use crate::chat::{NoteKind, View};

pub struct DomView {
    document: Document,
    log: Element,
    status: Element,
    current_entry: Option<Element>,
    current_block: Option<Element>,
}

impl DomView {
    pub fn new(document: Document, log: Element, status: Element) -> Self {
        Self {
            document,
            log,
            status,
            current_entry: None,
            current_block: None,
        }
    }

    fn element(&self, class_name: &str, text: &str) -> Element {
        let element = self.document.create_element("div").unwrap();
        element.set_class_name(class_name);
        element.set_text_content(Some(text));
        element
    }

    fn append_entry(&self, role: Role) -> Element {
        let entry = self.element(entry_class(role), "");
        self.log.append_child(&entry).unwrap();
        entry
    }

    fn current_or_new_assistant_entry(&mut self) -> Element {
        let entry = self
            .current_entry
            .take()
            .unwrap_or_else(|| self.append_entry(Role::Assistant));
        self.current_entry = Some(entry.clone());
        entry
    }
}

impl View for DomView {
    fn clear(&mut self) {
        self.log.set_inner_html("");
        self.end_current_entry();
    }

    fn render_entry(&mut self, entry: &Entry) {
        let element = self.append_entry(entry.role);
        for block in &entry.blocks {
            element
                .append_child(&self.element(block_class(block.kind), &block.text))
                .unwrap();
        }
    }

    fn begin_assistant_block(&mut self, kind: BlockKind) {
        let entry = self.current_or_new_assistant_entry();
        let block = self.element(block_class(kind), "");
        entry.append_child(&block).unwrap();
        self.current_block = Some(block);
    }

    fn append_to_current_block(&mut self, text: &str) {
        if let Some(block) = &self.current_block {
            block.insert_adjacent_text("beforeend", text).unwrap();
        }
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
        self.log
            .append_child(&self.element(kind.class_name(), text))
            .unwrap();
    }

    fn set_status(&mut self, text: &str) {
        self.status.set_text_content(Some(text));
    }

    fn scroll_to_bottom(&mut self) {
        self.log.set_scroll_top(self.log.scroll_height());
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
    fn block_classes() {
        assert_eq!(block_class(BlockKind::Text), "block text");
        assert_eq!(block_class(BlockKind::Thinking), "block thinking");
    }
}
