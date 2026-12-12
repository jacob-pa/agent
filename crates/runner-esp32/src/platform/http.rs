use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use crate::network::random_u64;
use anyhow::{Context, anyhow};
use embassy_net::Stack;
use embassy_net::dns::DnsSocket;
use embassy_net::tcp::client::{TcpClient, TcpClientState};
use embedded_io_async::Read;
use llm::platform::http::{
    BodySink, Http, HttpFailure, HttpRequest, PostError, SendError, parse_retry_after,
};
use reqwless::client::{HttpClient, TlsConfig, TlsVerify};
use reqwless::headers::ContentType;
use reqwless::request::{Method, RequestBuilder};
use reqwless::response::Response;

pub const TCP_BUFFER: usize = 4096;
pub const SOCKETS: usize = 1;
pub type TcpState = TcpClientState<SOCKETS, TCP_BUFFER, TCP_BUFFER>;

// TLS 1.3 records can be up to 16 KiB plus overhead, and servers ignore smaller fragment limits.
const TLS_READ_BUFFER: usize = 16_640;
const TLS_WRITE_BUFFER: usize = 4096;
const HEADER_BUFFER: usize = 4096;
const CHUNK_BUFFER: usize = 1024;
const MAX_ERROR_BODY: usize = 4096;

pub struct EspHttp {
    stack: Stack<'static>,
    tcp_state: &'static TcpState,
    ca_certificate: &'static [u8],
}

impl EspHttp {
    pub fn new(
        stack: Stack<'static>,
        tcp_state: &'static TcpState,
        ca_certificate: &'static [u8],
    ) -> Self {
        Self {
            stack,
            tcp_state,
            ca_certificate,
        }
    }
}

#[async_trait::async_trait(?Send)]
impl Http for EspHttp {
    async fn post(&self, request: &HttpRequest, body: &mut dyn BodySink) -> Result<(), PostError> {
        let payload = serde_json::to_vec(&request.body).map_err(|error| {
            PostError::Unsent(SendError::Fatal(format!("encoding the request: {error}")))
        })?;
        let mut buffers = Buffers::new();
        let tcp = TcpClient::new(self.stack, self.tcp_state);
        let dns = DnsSocket::new(self.stack);
        let tls = TlsConfig::new(
            random_u64(),
            &mut buffers.tls_read,
            &mut buffers.tls_write,
            TlsVerify::Certificate {
                ca: self.ca_certificate,
                cert: None,
                key: None,
            },
        );
        let mut client = HttpClient::new_with_tls(&tcp, &dns, tls);
        let headers = header_pairs(request);
        let mut handle = client
            .request(Method::POST, &request.url)
            .await
            .map_err(classify)?
            .headers(&headers)
            .content_type(ContentType::ApplicationJson)
            .body(payload.as_slice());
        let response = handle.send(&mut buffers.headers).await.map_err(classify)?;
        into_reply(response, body, &mut buffers.chunk).await
    }
}

struct Buffers {
    tls_read: Vec<u8>,
    tls_write: Vec<u8>,
    headers: Vec<u8>,
    chunk: Vec<u8>,
}

impl Buffers {
    fn new() -> Self {
        Self {
            tls_read: vec![0; TLS_READ_BUFFER],
            tls_write: vec![0; TLS_WRITE_BUFFER],
            headers: vec![0; HEADER_BUFFER],
            chunk: vec![0; CHUNK_BUFFER],
        }
    }
}

fn header_pairs(request: &HttpRequest) -> Vec<(&str, &str)> {
    request
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

fn classify(error: reqwless::Error) -> PostError {
    PostError::Unsent(classify_send_error(error))
}

fn classify_send_error(error: reqwless::Error) -> SendError {
    match error {
        reqwless::Error::Dns | reqwless::Error::Network(_) | reqwless::Error::ConnectionAborted => {
            SendError::Transient(format!("{error:?}"))
        }
        _ => SendError::Fatal(format!("{error:?}")),
    }
}

async fn into_reply<C: Read>(
    response: Response<'_, '_, C>,
    sink: &mut dyn BodySink,
    chunk: &mut [u8],
) -> Result<(), PostError> {
    let status = response.status.0;
    if (200..300).contains(&status) {
        let reader = response.body().reader();
        return stream_body(reader, sink, chunk)
            .await
            .map_err(PostError::Body);
    }
    let retry_after = retry_after(&response);
    Err(PostError::Status(HttpFailure {
        status,
        retry_after,
        body: error_body(response.body().reader(), chunk).await,
    }))
}

async fn stream_body(
    mut reader: impl Read,
    sink: &mut dyn BodySink,
    chunk: &mut [u8],
) -> anyhow::Result<()> {
    loop {
        let bytes = read_chunk(&mut reader, chunk).await?;
        if bytes.is_empty() || sink.chunk(bytes).await?.is_break() {
            return Ok(());
        }
    }
}

async fn read_chunk<'a>(reader: &mut impl Read, chunk: &'a mut [u8]) -> anyhow::Result<&'a [u8]> {
    let read = reader
        .read(chunk)
        .await
        .map_err(|error| anyhow!("reading the response: {error:?}"))?;
    chunk
        .get(..read)
        .context("the response reader overran its buffer")
}

async fn error_body(mut reader: impl Read, chunk: &mut [u8]) -> String {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY {
        match read_chunk(&mut reader, chunk).await {
            Ok([]) => break,
            Ok(bytes) => body.extend_from_slice(bytes),
            Err(error) => return format!("(the error body could not be read: {error:#})"),
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

fn retry_after<C: Read>(response: &Response<'_, '_, C>) -> Option<Duration> {
    let (_, value) = response
        .headers()
        .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))?;
    parse_retry_after(value)
}
