#[derive(Debug, Default)]
pub struct Editor {
    chars: Vec<char>,
    cursor: usize,
}

impl Editor {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn rows(&self) -> usize {
        self.text().split('\n').count()
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, character: char) {
        self.chars.insert(self.cursor, character);
        self.cursor += 1;
    }

    pub fn newline(&mut self) {
        self.insert('\n');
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
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        let rest = self.chars[self.cursor..].iter();
        self.cursor += rest.take_while(|&&character| character != '\n').count();
    }

    // Text wider or taller than the box scrolls so that the cursor stays in sight.
    pub fn visible(&self, width: usize, height: usize) -> (Vec<String>, (usize, usize)) {
        let (row, column) = self.cursor_row_and_column();
        let first_row = (row + 1).saturating_sub(height);
        let first_column = (column + 1).saturating_sub(width);
        let text = self.text();
        let lines = text.split('\n').skip(first_row).take(height);
        let shown = lines.map(|line| line.chars().skip(first_column).take(width).collect());
        (shown.collect(), (column - first_column, row - first_row))
    }

    fn line_start(&self) -> usize {
        let mut before = self.chars[..self.cursor].iter();
        before
            .rposition(|&character| character == '\n')
            .map_or(0, |newline| newline + 1)
    }

    fn cursor_row_and_column(&self) -> (usize, usize) {
        let before = &self.chars[..self.cursor];
        let row = before
            .iter()
            .filter(|&&character| character == '\n')
            .count();
        (row, self.cursor - self.line_start())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Editor {
        let mut editor = Editor::default();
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

    fn shown(lines: &[&str], cursor: (usize, usize)) -> (Vec<String>, (usize, usize)) {
        (lines.iter().map(|line| line.to_string()).collect(), cursor)
    }

    #[test]
    fn a_newline_starts_a_new_row() {
        let mut editor = typed("ab");
        editor.newline();
        editor.insert('c');
        assert_eq!(editor.text(), "ab\nc");
        assert_eq!(editor.rows(), 2);
    }

    #[test]
    fn empty_text_is_one_row() {
        assert_eq!(Editor::default().rows(), 1);
    }

    #[test]
    fn home_and_end_stay_on_the_cursors_row() {
        let mut editor = typed("ab\ncd\nef");
        editor.left();
        editor.left();
        editor.left();
        editor.home();
        editor.insert('<');
        editor.end();
        editor.insert('>');
        assert_eq!(editor.text(), "ab\n<cd>\nef");
    }

    #[test]
    fn a_short_line_is_shown_whole() {
        assert_eq!(typed("abc").visible(10, 1), shown(&["abc"], (3, 0)));
    }

    #[test]
    fn a_long_line_scrolls_to_keep_the_cursor_in_sight() {
        let mut editor = typed("abcdef");
        assert_eq!(editor.visible(4, 1), shown(&["def"], (3, 0)));
        editor.home();
        assert_eq!(editor.visible(4, 1), shown(&["abcd"], (0, 0)));
    }

    #[test]
    fn rows_are_shown_with_the_cursor_on_its_row() {
        let editor = typed("ab\ncd");
        assert_eq!(editor.visible(10, 3), shown(&["ab", "cd"], (2, 1)));
    }

    #[test]
    fn many_rows_scroll_to_keep_the_cursor_in_sight() {
        let mut editor = typed("a\nb\nc");
        assert_eq!(editor.visible(10, 2), shown(&["b", "c"], (1, 1)));
        editor.left();
        editor.left();
        editor.left();
        editor.left();
        assert_eq!(editor.visible(10, 2), shown(&["a", "b"], (1, 0)));
    }
}
