use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use anyhow::Context;
use futures_util::{Stream, StreamExt};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpFailure {
    pub status: u16,
    pub retry_after: Option<Duration>,
    pub body: String,
}

#[derive(Debug)]
pub enum HttpReply {
    Delivered(anyhow::Result<()>),
    Failed(HttpFailure),
}

#[derive(Debug, Clone, PartialEq)]
pub enum SendError {
    Transient(String),
    Fatal(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    More,
    Done,
}

// A successful body is pushed into the sink rather than returned, so a platform can keep its
// connection and buffers on its own stack while the response streams.
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Http: crate::MaybeSend + crate::MaybeSync {
    async fn post(
        &self,
        request: &HttpRequest,
        body: &mut dyn BodySink,
    ) -> Result<HttpReply, SendError>;
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait BodySink: crate::MaybeSend {
    async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<Reading>;
}

pub async fn deliver<C, E>(
    chunks: impl Stream<Item = Result<C, E>>,
    sink: &mut dyn BodySink,
) -> anyhow::Result<()>
where
    C: AsRef<[u8]>,
    E: core::error::Error + Send + Sync + 'static,
{
    let mut chunks = core::pin::pin!(chunks);
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.context("reading response stream")?;
        if sink.chunk(chunk.as_ref()).await? == Reading::Done {
            break;
        }
    }
    Ok(())
}

pub fn parse_retry_after(value: &[u8]) -> Option<Duration> {
    let seconds = core::str::from_utf8(value).ok()?.trim().parse().ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use std::io;

    use futures_util::stream;

    use super::*;

    #[derive(Default)]
    struct Collect {
        bytes: Vec<u8>,
        done_after: Option<usize>,
    }

    #[async_trait::async_trait]
    impl BodySink for Collect {
        async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<Reading> {
            self.bytes.extend_from_slice(bytes);
            match self.done_after {
                Some(limit) if self.bytes.len() >= limit => Ok(Reading::Done),
                _ => Ok(Reading::More),
            }
        }
    }

    fn chunks(parts: &[&'static str]) -> impl Stream<Item = io::Result<&'static [u8]>> {
        stream::iter(
            parts
                .iter()
                .map(|part| Ok(part.as_bytes()))
                .collect::<Vec<_>>(),
        )
    }

    #[tokio::test]
    async fn delivers_every_chunk() {
        let mut sink = Collect::default();
        deliver(chunks(&["ab", "cd"]), &mut sink).await.unwrap();
        assert_eq!(sink.bytes, b"abcd");
    }

    #[tokio::test]
    async fn stops_when_the_sink_is_done() {
        let mut sink = Collect {
            done_after: Some(2),
            ..Collect::default()
        };
        deliver(chunks(&["ab", "cd"]), &mut sink).await.unwrap();
        assert_eq!(sink.bytes, b"ab");
    }

    #[tokio::test]
    async fn read_error_is_reported() {
        let broken = stream::iter([Err::<&[u8], _>(io::Error::other("reset"))]);
        let error = deliver(broken, &mut Collect::default()).await.unwrap_err();
        assert_eq!(format!("{error:#}"), "reading response stream: reset");
    }

    #[test]
    fn retry_after_seconds_are_parsed() {
        assert_eq!(parse_retry_after(b" 12 "), Some(Duration::from_secs(12)));
    }

    #[test]
    fn retry_after_http_date_is_ignored() {
        assert_eq!(parse_retry_after(b"Wed, 21 Oct 2026 07:28:00 GMT"), None);
    }

    #[test]
    fn retry_after_that_is_not_utf8_is_ignored() {
        assert_eq!(parse_retry_after(&[0xff, 0x31]), None);
    }
}
