use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::ensure;

// A single event is a few kilobytes at most, so a longer one means the stream is broken, and
// buffering it further would only exhaust the memory of a small device.
const MAX_EVENT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    data: String,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> anyhow::Result<Vec<String>> {
        self.buffer.extend_from_slice(chunk);
        let mut payloads = Vec::new();
        while let Some(line) = self.next_line() {
            payloads.extend(self.consume_line(&line));
        }
        ensure!(
            self.buffer.len() + self.data.len() <= MAX_EVENT_BYTES,
            "a server-sent event exceeded {MAX_EVENT_BYTES} bytes"
        );
        Ok(payloads)
    }

    fn next_line(&mut self) -> Option<String> {
        let end = self.buffer.iter().position(|&byte| byte == b'\n')?;
        let line: Vec<u8> = self.buffer.drain(..=end).collect();
        Some(
            String::from_utf8_lossy(&line)
                .trim_end_matches(['\n', '\r'])
                .to_owned(),
        )
    }

    fn consume_line(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            return self.take_payload();
        }
        if let Some(data) = line.strip_prefix("data:") {
            self.append_data(data.strip_prefix(' ').unwrap_or(data));
        }
        None
    }

    fn take_payload(&mut self) -> Option<String> {
        (!self.data.is_empty()).then(|| core::mem::take(&mut self.data))
    }

    fn append_data(&mut self, data: &str) {
        if !self.data.is_empty() {
            self.data.push('\n');
        }
        self.data.push_str(data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(raw: &str) -> Vec<String> {
        SseParser::default().push(raw.as_bytes()).unwrap()
    }

    #[test]
    fn single_event() {
        assert_eq!(parse_all("data: {}\n\n"), ["{}"]);
    }

    #[test]
    fn event_and_id_lines_are_skipped() {
        assert_eq!(parse_all("event: x\nid: 1\n: comment\ndata: a\n\n"), ["a"]);
    }

    #[test]
    fn multiple_data_lines_join_with_newline() {
        assert_eq!(parse_all("data: a\ndata: b\n\n"), ["a\nb"]);
    }

    #[test]
    fn data_without_space_after_colon() {
        assert_eq!(parse_all("data:a\n\n"), ["a"]);
    }

    #[test]
    fn crlf_line_endings() {
        assert_eq!(parse_all("data: a\r\n\r\n"), ["a"]);
    }

    #[test]
    fn blank_lines_without_data_emit_nothing() {
        assert!(parse_all("\n\nevent: ping\n\n").is_empty());
    }

    #[test]
    fn incomplete_event_waits_for_terminator() {
        let mut parser = SseParser::default();
        assert!(parser.push(b"data: a\n").unwrap().is_empty());
        assert_eq!(parser.push(b"\n").unwrap(), ["a"]);
    }

    #[test]
    fn reassembles_lines_split_across_chunks() {
        let mut parser = SseParser::default();
        let payloads: Vec<String> = b"data: hello\n\ndata: world\n\n"
            .chunks(3)
            .flat_map(|chunk| parser.push(chunk).unwrap())
            .collect();
        assert_eq!(payloads, ["hello", "world"]);
    }

    #[test]
    fn oversized_event_is_an_error() {
        let mut parser = SseParser::default();
        let error = parser.push(&vec![b'x'; MAX_EVENT_BYTES + 1]).unwrap_err();
        assert!(error.to_string().contains("exceeded"));
    }

    #[test]
    fn oversized_multi_line_payload_is_an_error() {
        let line = format!("data: {}\n", "x".repeat(MAX_EVENT_BYTES / 2));
        let mut parser = SseParser::default();
        assert!(parser.push(line.repeat(3).as_bytes()).is_err());
    }
}
