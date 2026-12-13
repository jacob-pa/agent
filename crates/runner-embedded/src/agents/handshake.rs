use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::{anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use embedded_io_async::{Read, Write};

use super::url::PeerUrl;

const MAX_HEAD_BYTES: usize = 1024;
const MAX_HEADERS: usize = 16;
const SWITCHING_PROTOCOLS: u16 = 101;
const END_OF_HEAD: &[u8] = b"\r\n\r\n";

// Sec-WebSocket-Accept is not checked: a 101 already shows a WebSocket server took the upgrade,
// and checking it would cost the chip a SHA-1.
pub async fn upgrade<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    url: &PeerUrl,
    key: [u8; 16],
) -> anyhow::Result<()> {
    let request = request(url, key);
    writer
        .write_all(request.as_bytes())
        .await
        .map_err(|error| anyhow!("sending the WebSocket upgrade: {error:?}"))?;
    check(&read_head(reader).await?)
}

fn request(url: &PeerUrl, key: [u8; 16]) -> String {
    format!(
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        url.path,
        url.host,
        url.port,
        STANDARD.encode(key)
    )
}

// Byte by byte, so nothing after the head, such as the first frame, is read with it.
async fn read_head<R: Read>(reader: &mut R) -> anyhow::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(END_OF_HEAD) {
        if head.len() == MAX_HEAD_BYTES {
            bail!("its answer to the WebSocket upgrade is over {MAX_HEAD_BYTES} bytes");
        }
        let mut byte = [0];
        reader
            .read_exact(&mut byte)
            .await
            .map_err(|error| anyhow!("reading its answer to the WebSocket upgrade: {error:?}"))?;
        head.push(byte[0]);
    }
    Ok(head)
}

fn check(head: &[u8]) -> anyhow::Result<()> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    response
        .parse(head)
        .map_err(|error| anyhow!("its answer to the WebSocket upgrade is not HTTP: {error}"))?;
    match response.code {
        Some(SWITCHING_PROTOCOLS) => Ok(()),
        code => bail!(
            "it answered the WebSocket upgrade with HTTP {}",
            code.unwrap_or_default()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 16] = [7; 16];
    const ACCEPTED: &[u8] =
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";

    fn url() -> PeerUrl {
        PeerUrl::parse("ws://pi:7800/ws").unwrap()
    }

    async fn upgrade_answered(answer: &[u8]) -> (anyhow::Result<()>, String) {
        let mut reader = answer;
        let mut sent = Vec::new();
        let result = upgrade(&mut reader, &mut sent, &url(), KEY).await;
        (result, String::from_utf8(sent).unwrap())
    }

    #[tokio::test]
    async fn the_upgrade_asks_for_a_websocket_with_a_base64_key() {
        let (result, sent) = upgrade_answered(ACCEPTED).await;
        result.unwrap();
        assert_eq!(
            sent,
            "GET /ws HTTP/1.1\r\nHost: pi:7800\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: BwcHBwcHBwcHBwcHBwcHBw==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
    }

    #[tokio::test]
    async fn nothing_after_the_head_is_read() {
        let answer = [ACCEPTED, b"frame"].concat();
        let mut reader = answer.as_slice();
        upgrade(&mut reader, &mut Vec::new(), &url(), KEY)
            .await
            .unwrap();
        assert_eq!(reader, b"frame");
    }

    #[tokio::test]
    async fn a_refused_upgrade_gives_its_status() {
        let (result, _) = upgrade_answered(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "it answered the WebSocket upgrade with HTTP 403"
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_http_is_refused() {
        let (result, _) = upgrade_answered(b"SSH-2.0\r\n\r\n").await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("its answer to the WebSocket upgrade is not HTTP")
        );
    }

    #[tokio::test]
    async fn a_connection_closed_before_the_answer_ends_fails() {
        let (result, _) = upgrade_answered(b"HTTP/1.1 101 Switching").await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("reading its answer to the WebSocket upgrade")
        );
    }

    #[tokio::test]
    async fn an_answer_too_long_to_hold_is_refused() {
        let (result, _) = upgrade_answered(&[b'a'; MAX_HEAD_BYTES + 1]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "its answer to the WebSocket upgrade is over 1024 bytes"
        );
    }

    #[tokio::test]
    async fn a_request_that_cannot_be_sent_fails() {
        let mut full: &mut [u8] = &mut [0; 4];
        let mut reader = ACCEPTED;
        let error = upgrade(&mut reader, &mut full, &url(), KEY)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("sending the WebSocket upgrade")
        );
    }
}
