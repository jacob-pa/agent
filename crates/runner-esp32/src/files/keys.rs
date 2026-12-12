//! How a file is laid out in the map. Its header, under the path itself, holds its size and its
//! generation; each 1 KiB chunk sits under the path, a separator, the generation and the chunk's
//! number. A path holds no control characters, so the separator cannot occur in it. A rewrite
//! stores its chunks under the other generation before it replaces the header, so a power cut
//! midway leaves the old file whole, and the chunks no header points to are swept up later.

use alloc::format;
use alloc::string::String;

pub const CHUNK_BYTES: usize = 1024;
const SEPARATOR: char = '\u{1}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub generation: u8,
    pub bytes: usize,
}

impl Header {
    pub fn encode(self) -> [u8; 5] {
        let [a, b, c, d] = (self.bytes as u32).to_le_bytes();
        [self.generation, a, b, c, d]
    }

    pub fn decode(value: &[u8]) -> Option<Self> {
        let [generation @ (0 | 1), a, b, c, d] = *value else {
            return None;
        };
        let bytes = u32::from_le_bytes([a, b, c, d]) as usize;
        Some(Self { generation, bytes })
    }

    pub fn next_generation(previous: Option<Self>) -> u8 {
        previous.map_or(0, |header| 1 - header.generation)
    }

    pub fn chunks(self) -> usize {
        self.bytes.div_ceil(CHUNK_BYTES)
    }

    pub fn owns(self, chunk: &Chunk) -> bool {
        chunk.generation == self.generation && chunk.index < self.chunks()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Chunk<'k> {
    pub path: &'k str,
    pub generation: u8,
    pub index: usize,
}

pub fn chunk_key(path: &str, generation: u8, index: usize) -> String {
    format!("{path}{SEPARATOR}{generation}{index}")
}

/// `None` for a header's key, which is a plain path.
pub fn chunk_of(key: &str) -> Option<Chunk<'_>> {
    let (path, rest) = key.split_once(SEPARATOR)?;
    let generation = rest.get(..1)?.parse().ok()?;
    let index = rest.get(1..)?.parse().ok()?;
    Some(Chunk {
        path,
        generation,
        index,
    })
}

pub fn is_chunk_key(key: &str) -> bool {
    key.contains(SEPARATOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_round_trips() {
        let header = Header {
            generation: 1,
            bytes: 70_000,
        };
        assert_eq!(Header::decode(&header.encode()), Some(header));
    }

    #[test]
    fn a_header_of_the_wrong_size_or_generation_is_refused() {
        assert_eq!(Header::decode(&[0, 1, 0, 0]), None);
        assert_eq!(Header::decode(&[2, 1, 0, 0, 0]), None);
    }

    #[test]
    fn generations_alternate_from_zero() {
        let header = |generation| Header {
            generation,
            bytes: 0,
        };
        assert_eq!(Header::next_generation(None), 0);
        assert_eq!(Header::next_generation(Some(header(0))), 1);
        assert_eq!(Header::next_generation(Some(header(1))), 0);
    }

    #[test]
    fn counts_whole_chunks() {
        let chunks = |bytes| {
            Header {
                generation: 0,
                bytes,
            }
            .chunks()
        };
        assert_eq!(chunks(0), 0);
        assert_eq!(chunks(1), 1);
        assert_eq!(chunks(CHUNK_BYTES), 1);
        assert_eq!(chunks(CHUNK_BYTES + 1), 2);
    }

    #[test]
    fn a_header_owns_its_generations_chunks_only() {
        let header = Header {
            generation: 1,
            bytes: CHUNK_BYTES + 1,
        };
        let chunk = |generation, index| Chunk {
            path: "a",
            generation,
            index,
        };
        assert!(header.owns(&chunk(1, 1)));
        assert!(!header.owns(&chunk(1, 2)));
        assert!(!header.owns(&chunk(0, 0)));
    }

    #[test]
    fn a_chunk_key_round_trips() {
        let key = chunk_key("site/a b.html", 1, 12);
        assert!(is_chunk_key(&key));
        assert_eq!(
            chunk_of(&key),
            Some(Chunk {
                path: "site/a b.html",
                generation: 1,
                index: 12
            })
        );
    }

    #[test]
    fn a_header_key_is_not_a_chunk() {
        assert!(!is_chunk_key("site/index.html"));
        assert_eq!(chunk_of("site/index.html"), None);
    }

    #[test]
    fn a_damaged_chunk_key_is_not_a_chunk() {
        for key in ["a\u{1}", "a\u{1}x1", "a\u{1}1", "a\u{1}1x", "a\u{1}é"] {
            assert_eq!(chunk_of(key), None, "{key:?}");
        }
    }
}
