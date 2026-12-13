//! WebSocket frames as a client sends and receives them, over any byte stream. Messages arrive
//! whole: neither the Linux runner nor the chip splits one into fragments.

use alloc::vec;
use alloc::vec::Vec;

use embedded_io_async::{Read, Write};
use futures_util::{Sink, Stream};
use ui_protocol::ServerMsg;

use crate::platform::entropy::Entropy;

/// A runner first sends its whole conversation, which may not fit in the chip's RAM.
const MAX_MESSAGE_BYTES: usize = 16 * 1024;

const FIN: u8 = 0x80;
const MASKED: u8 = 0x80;
const OPCODE: u8 = 0x0f;
const LENGTH: u8 = 0x7f;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const LENGTH_16: u8 = 126;
const LENGTH_64: u8 = 127;
const SKIP_CHUNK: usize = 256;

pub fn sink<W: Write>(writer: W, entropy: &dyn Entropy) -> impl Sink<Vec<u8>, Error = W::Error> {
    futures_util::sink::unfold(writer, async move |mut writer, payload: Vec<u8>| {
        let frame = encode(&payload, entropy.random().to_be_bytes());
        writer.write_all(&frame).await.map(|()| writer)
    })
}

// The runner's first message is always its history, and asking only needs to see that it came:
// one too large to hold stands in as an empty one.
pub fn stream<R: Read>(reader: R) -> impl Stream<Item = Vec<u8>> {
    futures_util::stream::unfold((reader, true), async |(mut reader, first)| {
        let frame = match read_message(&mut reader).await? {
            Message::Binary(payload) => payload,
            Message::TooLarge if first => empty_history(),
            Message::TooLarge => {
                log::warn!("an agent sent a message over {MAX_MESSAGE_BYTES} bytes");
                return None;
            }
        };
        Some((frame, (reader, false)))
    })
}

fn empty_history() -> Vec<u8> {
    ServerMsg::History {
        entries: vec![],
        busy: true,
        queued: vec![],
    }
    .encode()
}

pub fn encode(payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = vec![FIN | BINARY];
    push_length(&mut frame, payload.len());
    frame.extend(mask);
    frame.extend(
        payload
            .iter()
            .zip(mask.iter().cycle())
            .map(|(byte, key)| byte ^ key),
    );
    frame
}

fn push_length(frame: &mut Vec<u8>, length: usize) {
    match u16::try_from(length) {
        Ok(short) if short < u16::from(LENGTH_16) => frame.push(MASKED | short as u8),
        Ok(medium) => {
            frame.push(MASKED | LENGTH_16);
            frame.extend(medium.to_be_bytes());
        }
        Err(_) => {
            frame.push(MASKED | LENGTH_64);
            frame.extend((length as u64).to_be_bytes());
        }
    }
}

#[derive(Debug, PartialEq)]
enum Message {
    Binary(Vec<u8>),
    TooLarge,
}

struct Header {
    fin: bool,
    opcode: u8,
    length: u64,
    mask: Option<[u8; 4]>,
}

// None once the connection closes or breaks; frames other than binary ones are skipped.
async fn read_message<R: Read>(reader: &mut R) -> Option<Message> {
    loop {
        let header = read_header(reader).await?;
        match header.opcode {
            CLOSE => return None,
            BINARY if !header.fin => {
                log::warn!("an agent sent a message in fragments");
                return None;
            }
            BINARY if header.length > MAX_MESSAGE_BYTES as u64 => {
                skip(reader, header.length).await?;
                return Some(Message::TooLarge);
            }
            BINARY => return read_payload(reader, &header).await.map(Message::Binary),
            _ => skip(reader, header.length).await?,
        }
    }
}

async fn read_header<R: Read>(reader: &mut R) -> Option<Header> {
    let [first, second] = read_array(reader).await?;
    let length = match second & LENGTH {
        LENGTH_16 => u64::from(u16::from_be_bytes(read_array(reader).await?)),
        LENGTH_64 => u64::from_be_bytes(read_array(reader).await?),
        short => u64::from(short),
    };
    let mask = match second & MASKED {
        0 => None,
        _ => Some(read_array(reader).await?),
    };
    Some(Header {
        fin: first & FIN != 0,
        opcode: first & OPCODE,
        length,
        mask,
    })
}

async fn read_array<R: Read, const N: usize>(reader: &mut R) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes).await.ok()?;
    Some(bytes)
}

async fn read_payload<R: Read>(reader: &mut R, header: &Header) -> Option<Vec<u8>> {
    let mut payload = vec![0; header.length as usize];
    reader.read_exact(&mut payload).await.ok()?;
    if let Some(mask) = header.mask {
        payload
            .iter_mut()
            .zip(mask.iter().cycle())
            .for_each(|(byte, key)| *byte ^= key);
    }
    Some(payload)
}

async fn skip<R: Read>(reader: &mut R, length: u64) -> Option<()> {
    let mut chunk = [0; SKIP_CHUNK];
    let mut left = length;
    while left > 0 {
        let size = left.min(SKIP_CHUNK as u64) as usize;
        reader.read_exact(&mut chunk[..size]).await.ok()?;
        left -= size as u64;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use futures_util::{SinkExt, StreamExt};

    use super::*;

    const MASK: [u8; 4] = [1, 2, 3, 4];

    struct Fixed(u32);

    impl Entropy for Fixed {
        fn random(&self) -> u32 {
            self.0
        }
    }

    fn server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = encode(payload, [0; 4]);
        frame[0] = FIN | opcode;
        frame[1] &= !MASKED;
        frame.drain(frame.len() - payload.len() - 4..frame.len() - payload.len());
        frame
    }

    async fn messages(bytes: &[u8]) -> Vec<Vec<u8>> {
        stream(bytes).collect().await
    }

    #[test]
    fn a_short_frame_is_masked_with_its_length_in_one_byte() {
        assert_eq!(
            encode(&[0, 0, 0, 0, 9], MASK),
            [0x82, 0x85, 1, 2, 3, 4, 1, 2, 3, 4, 9 ^ 1]
        );
    }

    #[test]
    fn a_frame_of_126_bytes_or_more_has_a_16_bit_length() {
        let frame = encode(&[0; 126], MASK);
        assert_eq!(frame[..4], [0x82, 0x80 | 126, 0, 126]);
        assert_eq!(frame.len(), 4 + 4 + 126);
    }

    #[test]
    fn a_frame_over_65535_bytes_has_a_64_bit_length() {
        let frame = encode(&[0; 65536], MASK);
        assert_eq!(frame[..10], [0x82, 0x80 | 127, 0, 0, 0, 0, 0, 1, 0, 0]);
    }

    #[tokio::test]
    async fn the_sink_sends_each_message_in_a_frame_masked_from_the_entropy() {
        let mut sent = Vec::new();
        let entropy = Fixed(0x0102_0304);
        Box::pin(sink(&mut sent, &entropy))
            .send(vec![0; 5])
            .await
            .unwrap();
        assert_eq!(sent, encode(&[0; 5], MASK));
    }

    #[tokio::test]
    async fn binary_messages_are_received_and_other_frames_skipped() {
        let bytes = [
            server_frame(0x1, b"text"),
            server_frame(0x9, b"ping"),
            server_frame(BINARY, b"one"),
            server_frame(BINARY, &[7; 300]),
        ]
        .concat();
        assert_eq!(messages(&bytes).await, [b"one".to_vec(), vec![7; 300]]);
    }

    #[tokio::test]
    async fn a_masked_message_is_unmasked() {
        assert_eq!(messages(&encode(b"hello", MASK)).await, [b"hello".to_vec()]);
    }

    #[tokio::test]
    async fn a_close_frame_ends_the_messages() {
        let bytes = [server_frame(CLOSE, b""), server_frame(BINARY, b"late")].concat();
        assert!(messages(&bytes).await.is_empty());
    }

    #[tokio::test]
    async fn a_fragmented_message_ends_the_messages() {
        let mut fragment = server_frame(BINARY, b"part");
        fragment[0] &= !FIN;
        assert!(messages(&fragment).await.is_empty());
    }

    #[tokio::test]
    async fn a_connection_cut_mid_frame_ends_the_messages() {
        let frame = server_frame(BINARY, b"cut");
        for length in [1, 3, frame.len() - 1] {
            assert!(messages(&frame[..length]).await.is_empty());
        }
        let long = server_frame(BINARY, &[0; 70000]);
        assert!(messages(&long[..5]).await.is_empty());
        let too_large = server_frame(BINARY, &[0; MAX_MESSAGE_BYTES + 1]);
        assert!(messages(&too_large[..100]).await.is_empty());
    }

    #[tokio::test]
    async fn a_first_message_too_large_to_hold_stands_in_as_an_empty_history() {
        let bytes = [
            server_frame(BINARY, &[0; MAX_MESSAGE_BYTES + 1]),
            server_frame(BINARY, b"next"),
        ]
        .concat();
        assert_eq!(messages(&bytes).await, [empty_history(), b"next".to_vec()]);
        assert!(matches!(
            ServerMsg::decode(&empty_history()).unwrap(),
            ServerMsg::History { entries, busy: true, .. } if entries.is_empty()
        ));
    }

    #[tokio::test]
    async fn a_later_message_too_large_to_hold_ends_the_messages() {
        let bytes = [
            server_frame(BINARY, b"first"),
            server_frame(BINARY, &[0; 70000]),
            server_frame(BINARY, b"never"),
        ]
        .concat();
        assert_eq!(messages(&bytes).await, [b"first".to_vec()]);
    }
}
