#[derive(Debug, Default)]
pub struct LineEditor {
    chars: Vec<char>,
    cursor: usize,
}

impl LineEditor {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, character: char) {
        self.chars.insert(self.cursor, character);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.chars.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.chars.len());
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.chars.len();
    }

    // A line wider than the box scrolls so that the cursor stays in sight.
    pub fn visible(&self, width: usize) -> (String, usize) {
        let start = (self.cursor + 1).saturating_sub(width);
        let shown = self.chars.iter().skip(start).take(width).collect();
        (shown, self.cursor - start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> LineEditor {
        let mut editor = LineEditor::default();
        text.chars().for_each(|character| editor.insert(character));
        editor
    }

    #[test]
    fn typing_appends_at_the_cursor() {
        let mut editor = typed("hlo");
        editor.left();
        editor.left();
        editor.insert('e');
        editor.insert('l');
        assert_eq!(editor.text(), "hello");
    }

    #[test]
    fn backspace_removes_the_character_before_the_cursor() {
        let mut editor = typed("abc");
        editor.left();
        editor.backspace();
        assert_eq!(editor.text(), "ac");
    }

    #[test]
    fn backspace_at_the_start_does_nothing() {
        let mut editor = typed("ab");
        editor.home();
        editor.backspace();
        assert_eq!(editor.text(), "ab");
    }

    #[test]
    fn delete_removes_the_character_under_the_cursor() {
        let mut editor = typed("abc");
        editor.home();
        editor.delete();
        assert_eq!(editor.text(), "bc");
    }

    #[test]
    fn delete_at_the_end_does_nothing() {
        let mut editor = typed("ab");
        editor.delete();
        assert_eq!(editor.text(), "ab");
    }

    #[test]
    fn the_cursor_stays_within_the_text() {
        let mut editor = typed("ab");
        editor.right();
        editor.insert('c');
        editor.home();
        editor.left();
        editor.insert('_');
        assert_eq!(editor.text(), "_abc");
    }

    #[test]
    fn end_moves_the_cursor_after_the_last_character() {
        let mut editor = typed("ab");
        editor.home();
        editor.end();
        editor.insert('c');
        assert_eq!(editor.text(), "abc");
    }

    #[test]
    fn clearing_empties_the_line() {
        let mut editor = typed("ab");
        editor.clear();
        editor.insert('c');
        assert_eq!(editor.text(), "c");
    }

    #[test]
    fn non_ascii_characters_edit_as_one() {
        let mut editor = typed("héllo");
        editor.home();
        editor.right();
        editor.delete();
        assert_eq!(editor.text(), "hllo");
    }

    #[test]
    fn a_short_line_is_shown_whole() {
        assert_eq!(typed("abc").visible(10), ("abc".into(), 3));
    }

    #[test]
    fn a_long_line_scrolls_to_keep_the_cursor_in_sight() {
        let mut editor = typed("abcdef");
        assert_eq!(editor.visible(4), ("def".into(), 3));
        editor.home();
        assert_eq!(editor.visible(4), ("abcd".into(), 0));
    }
}
