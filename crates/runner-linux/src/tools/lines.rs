use std::io::{BufRead, Read};

use anyhow::bail;

const MAX_OUTPUT_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineWindow {
    pub offset: usize,
    pub limit: usize,
}

pub struct Page {
    pub lines: Vec<Vec<u8>>,
    pub cut_short: bool,
    pub more: bool,
}

impl Page {
    pub fn texts(&self) -> Vec<String> {
        let mut texts: Vec<String> = self.lines.iter().map(|line| text_of(line)).collect();
        if self.cut_short
            && let Some(last) = texts.last_mut()
        {
            last.push_str(" … (line cut short)");
        }
        texts
    }
}

pub fn read_window(mut reader: impl BufRead, window: LineWindow) -> anyhow::Result<String> {
    let skipped = skip_lines(&mut reader, window.offset - 1)?;
    let page = collect_lines(&mut reader, window.limit)?;
    if page.lines.is_empty() {
        return Ok(nothing_at(window.offset, skipped));
    }
    if page.lines.iter().any(|line| line.contains(&0)) {
        bail!("this is a binary file, not text");
    }
    Ok(render(window.offset, &page))
}

fn skip_lines(reader: &mut impl BufRead, count: usize) -> std::io::Result<usize> {
    for skipped in 0..count {
        if reader.skip_until(b'\n')? == 0 {
            return Ok(skipped);
        }
    }
    Ok(count)
}

pub fn collect_lines(reader: &mut impl BufRead, limit: usize) -> std::io::Result<Page> {
    let mut budget = MAX_OUTPUT_BYTES;
    let mut lines = Vec::new();
    while lines.len() < limit && budget > 0 {
        let mut line = Vec::new();
        let read = reader.by_ref().take(budget).read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        budget -= read as u64;
        lines.push(line);
    }
    let more = !reader.fill_buf()?.is_empty();
    let cut_short = more && lines.last().is_some_and(|line| !line.ends_with(b"\n"));
    Ok(Page {
        lines,
        cut_short,
        more,
    })
}

fn nothing_at(offset: usize, line_count: usize) -> String {
    match line_count {
        0 => "(empty)".into(),
        _ => format!("(nothing at line {offset}: there are only {line_count} lines)"),
    }
}

fn render(offset: usize, page: &Page) -> String {
    let mut output = String::new();
    for (number, text) in (offset..).zip(page.texts()) {
        output += &format!("{number:>6}\t{text}\n");
    }
    if page.more {
        let next = offset + page.lines.len();
        output += &format!("(more follows: continue at offset {next})\n");
    }
    output
}

fn text_of(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn read(text: &[u8], offset: usize, limit: usize) -> String {
        read_window(Cursor::new(text), LineWindow { offset, limit }).unwrap()
    }

    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    fn broken() -> std::io::BufReader<Broken> {
        std::io::BufReader::new(Broken)
    }

    fn read_broken(reader: impl BufRead, offset: usize) -> anyhow::Result<String> {
        read_window(reader, LineWindow { offset, limit: 1 })
    }

    #[test]
    fn read_error_while_skipping_is_returned() {
        assert!(read_broken(broken(), 3).is_err());
    }

    #[test]
    fn read_error_while_reading_a_line_is_returned() {
        assert!(read_broken(broken(), 1).is_err());
    }

    #[test]
    fn read_error_after_the_last_line_is_returned() {
        assert!(read_broken(Cursor::new(b"a\n").chain(broken()), 1).is_err());
    }

    #[test]
    fn numbers_every_line() {
        assert_eq!(read(b"a\nb\n", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn last_line_needs_no_newline() {
        assert_eq!(read(b"a\nb", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn starts_at_the_offset() {
        assert_eq!(read(b"a\nb\nc\n", 2, 10), "     2\tb\n     3\tc\n");
    }

    #[test]
    fn stops_at_the_limit_and_says_where_to_continue() {
        assert_eq!(
            read(b"a\nb\nc\n", 1, 2),
            "     1\ta\n     2\tb\n(more follows: continue at offset 3)\n"
        );
    }

    #[test]
    fn limit_reaching_the_end_says_nothing_more() {
        assert_eq!(read(b"a\nb\n", 1, 2), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn empty_input_says_so() {
        assert_eq!(read(b"", 1, 10), "(empty)");
    }

    #[test]
    fn offset_past_the_end_gives_the_line_count() {
        assert_eq!(
            read(b"a\nb\n", 5, 10),
            "(nothing at line 5: there are only 2 lines)"
        );
    }

    #[test]
    fn offset_just_past_the_end_gives_the_line_count() {
        assert_eq!(
            read(b"a\nb\n", 3, 10),
            "(nothing at line 3: there are only 2 lines)"
        );
    }

    #[test]
    fn carriage_returns_are_dropped() {
        assert_eq!(read(b"a\r\nb\r\n", 1, 10), "     1\ta\n     2\tb\n");
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        assert_eq!(read(b"a\xffb\n", 1, 10), "     1\ta\u{fffd}b\n");
    }

    #[test]
    fn binary_input_is_rejected() {
        let window = LineWindow {
            offset: 1,
            limit: 10,
        };
        let error = read_window(Cursor::new(b"a\0b\n"), window).unwrap_err();
        assert_eq!(error.to_string(), "this is a binary file, not text");
    }

    #[test]
    fn output_is_capped() {
        let text = format!("{}\n", "x".repeat(100)).repeat(10_000);
        let output = read(text.as_bytes(), 1, usize::MAX);
        assert!(
            output.ends_with("x … (line cut short)\n(more follows: continue at offset 2597)\n")
        );
    }

    #[test]
    fn an_overlong_line_is_cut_short() {
        let text = "x".repeat(MAX_OUTPUT_BYTES as usize + 10);
        let output = read(text.as_bytes(), 1, 10);
        assert!(output.ends_with("x … (line cut short)\n(more follows: continue at offset 2)\n"));
    }

    #[test]
    fn line_filling_the_budget_exactly_is_not_cut_short() {
        let mut text = "x".repeat(MAX_OUTPUT_BYTES as usize - 1);
        text += "\nnext\n";
        let output = read(text.as_bytes(), 1, 10);
        assert!(output.ends_with("x\n(more follows: continue at offset 2)\n"));
    }
}
