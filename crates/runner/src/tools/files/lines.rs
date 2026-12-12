use alloc::format;
use alloc::string::String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineWindow {
    pub offset: usize,
    pub limit: usize,
}

pub fn render_window(text: &str, window: LineWindow, max_bytes: usize) -> String {
    let mut lines = text
        .split_inclusive('\n')
        .skip(window.offset - 1)
        .peekable();
    if lines.peek().is_none() {
        return nothing_at(window.offset, text.split_inclusive('\n').count());
    }
    let mut output = String::new();
    let mut budget = max_bytes;
    let mut number = window.offset;
    while let Some(line) = lines.next_if(|_| number - window.offset < window.limit && budget > 0) {
        let (shown, cut_short) = fit(line, budget);
        budget -= shown.len();
        output += &format!("{number:>6}\t{}", text_of(shown));
        output += if cut_short {
            " … (line cut short)\n"
        } else {
            "\n"
        };
        number += 1;
    }
    if lines.peek().is_some() {
        output += &format!("(more follows: continue at offset {number})\n");
    }
    output
}

fn fit(line: &str, budget: usize) -> (&str, bool) {
    if line.len() <= budget {
        return (line, false);
    }
    let mut end = budget;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    (&line[..end], true)
}

fn text_of(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn nothing_at(offset: usize, line_count: usize) -> String {
    match line_count {
        0 => "(empty)".into(),
        _ => format!("(nothing at line {offset}: there are only {line_count} lines)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, offset: usize, limit: usize) -> String {
        render_window(text, LineWindow { offset, limit }, 64)
    }

    #[test]
    fn numbers_every_line() {
        assert_eq!(read("a\nb\n", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn the_last_line_needs_no_newline() {
        assert_eq!(read("a\nb", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn starts_at_the_offset() {
        assert_eq!(read("a\nb\nc\n", 2, 10), "     2\tb\n     3\tc\n");
    }

    #[test]
    fn stops_at_the_limit_and_says_where_to_continue() {
        assert_eq!(
            read("a\nb\nc\n", 1, 2),
            "     1\ta\n     2\tb\n(more follows: continue at offset 3)\n"
        );
    }

    #[test]
    fn a_limit_reaching_the_end_says_nothing_more() {
        assert_eq!(read("a\nb\n", 1, 2), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn empty_text_says_so() {
        assert_eq!(read("", 1, 10), "(empty)");
    }

    #[test]
    fn an_offset_past_the_end_gives_the_line_count() {
        assert_eq!(
            read("a\nb\n", 3, 10),
            "(nothing at line 3: there are only 2 lines)"
        );
    }

    #[test]
    fn carriage_returns_are_dropped() {
        assert_eq!(read("a\r\nb\r\n", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn output_stops_at_the_byte_budget() {
        let text = "0123456789\n".repeat(10);
        assert_eq!(
            read(&text, 1, 100),
            format!(
                "{}     6\t012345678 … (line cut short)\n(more follows: continue at offset 7)\n",
                (1..=5)
                    .map(|n| format!("{n:>6}\t0123456789\n"))
                    .collect::<String>()
            )
        );
    }

    #[test]
    fn an_overlong_line_is_cut_on_a_character_boundary() {
        let text = "é".repeat(40);
        let output = render_window(
            &text,
            LineWindow {
                offset: 1,
                limit: 1,
            },
            5,
        );
        assert_eq!(output, "     1\téé … (line cut short)\n");
    }

    #[test]
    fn a_line_filling_the_budget_exactly_is_not_cut_short() {
        let output = render_window(
            "abcd\nnext\n",
            LineWindow {
                offset: 1,
                limit: 9,
            },
            5,
        );
        assert_eq!(
            output,
            "     1\tabcd\n(more follows: continue at offset 2)\n"
        );
    }
}
