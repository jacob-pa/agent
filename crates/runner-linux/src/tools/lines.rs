use std::io::{BufRead, Read};

const MAX_OUTPUT_BYTES: u64 = 256 * 1024;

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

fn text_of(line: &[u8]) -> String {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

    fn page(text: &[u8], limit: usize) -> Page {
        collect_lines(&mut Cursor::new(text), limit).unwrap()
    }

    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn collects_lines_up_to_the_limit_and_says_more_follows() {
        let page = page(b"a\r\nb\nc\n", 2);
        assert_eq!(page.texts(), ["a", "b"]);
        assert!(page.more);
        assert!(!page.cut_short);
    }

    #[test]
    fn the_last_line_needs_no_newline() {
        let page = page(b"a\nb", 10);
        assert_eq!(page.texts(), ["a", "b"]);
        assert!(!page.more);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        assert_eq!(page(b"a\xffb\n", 10).texts(), ["a\u{fffd}b"]);
    }

    #[test]
    fn an_overlong_line_is_cut_short() {
        let text = "x".repeat(MAX_OUTPUT_BYTES as usize + 10);
        let page = page(text.as_bytes(), 10);
        assert!(page.cut_short);
        assert!(page.texts()[0].ends_with("x … (line cut short)"));
    }

    #[test]
    fn a_line_filling_the_budget_exactly_is_not_cut_short() {
        let mut text = "x".repeat(MAX_OUTPUT_BYTES as usize - 1);
        text += "\nnext\n";
        let page = page(text.as_bytes(), 10);
        assert!(page.more);
        assert!(!page.cut_short);
    }

    #[test]
    fn read_errors_are_returned() {
        assert!(collect_lines(&mut std::io::BufReader::new(Broken), 1).is_err());
        let mut after_a_line = std::io::BufReader::new(Cursor::new(b"a\n").chain(Broken));
        assert!(collect_lines(&mut after_a_line, 1).is_err());
    }
}
