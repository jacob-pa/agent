use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use anyhow::anyhow;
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

use crate::platform::entropy::{Entropy, seed};

const TCP_BUFFER: usize = 4096;
pub const SOCKETS: usize = 1;
pub type TcpState = TcpClientState<SOCKETS, TCP_BUFFER, TCP_BUFFER>;

// TLS 1.3 records can be up to 16 KiB plus overhead, and servers ignore smaller fragment limits.
const TLS_READ_BUFFER: usize = 16_640;
const TLS_WRITE_BUFFER: usize = 4096;
const HEADER_BUFFER: usize = 4096;
const CHUNK_BUFFER: usize = 1024;
const MAX_ERROR_BODY: usize = 4096;

/// HTTPS through reqwless and embedded-tls, checking the server against one CA certificate.
pub struct EmbassyHttp {
    stack: Stack<'static>,
    tcp_state: &'static TcpState,
    ca_certificate: &'static [u8],
    entropy: &'static dyn Entropy,
}

impl EmbassyHttp {
    pub fn new(
        stack: Stack<'static>,
        ca_certificate: &'static [u8],
        entropy: &'static dyn Entropy,
    ) -> Self {
        Self {
            stack,
            tcp_state: runner::leak(TcpState::new()),
            ca_certificate,
            entropy,
        }
    }
}

#[async_trait::async_trait(?Send)]
impl Http for EmbassyHttp {
    async fn post(&self, request: &HttpRequest, body: &mut dyn BodySink) -> Result<(), PostError> {
        let payload = request.body.to_string();
        let mut buffers = Buffers::new();
        let tcp = TcpClient::new(self.stack, self.tcp_state);
        let dns = DnsSocket::new(self.stack);
        let tls = TlsConfig::new(
            seed(self.entropy),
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
            .body(payload.as_bytes());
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
    Ok(&chunk[..read])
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

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;
    use core::cell::RefCell;
    use core::ops::ControlFlow;

    use embassy_futures::select::{Either3, select3};

    use super::*;
    use crate::loopback::{ADDRESS, Ending, on_stack, serve_dns, serve_http};

    const PORT: u16 = 8080;
    const URL: &str = "http://api.lan:8080/v1/messages";

    struct Zero;

    impl Entropy for Zero {
        fn random(&self) -> u32 {
            0
        }
    }

    #[derive(Default)]
    struct Collect {
        bytes: Vec<u8>,
        chunks_before_stopping: Option<usize>,
        fail: bool,
    }

    #[async_trait::async_trait(?Send)]
    impl BodySink for Collect {
        async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<ControlFlow<()>> {
            if self.fail {
                return Err(anyhow!("the sink is full"));
            }
            self.bytes.extend_from_slice(bytes);
            match self.chunks_before_stopping.as_mut() {
                Some(0) => Ok(ControlFlow::Break(())),
                Some(left) => {
                    *left -= 1;
                    Ok(ControlFlow::Continue(()))
                }
                None => Ok(ControlFlow::Continue(())),
            }
        }
    }

    fn request(url: &str) -> HttpRequest {
        HttpRequest {
            url: url.to_owned(),
            headers: vec![("x-api-key".into(), "sk-test".into())],
            body: serde_json::json!({"model": "m"}),
        }
    }

    struct Exchange {
        result: Result<(), PostError>,
        sink: Collect,
        request: Vec<u8>,
    }

    async fn post(url: &str, response: &[u8], sink: Collect) -> Exchange {
        post_ending(url, (response, Ending::Close), sink).await
    }

    async fn post_ending(url: &str, response: (&[u8], Ending), mut sink: Collect) -> Exchange {
        on_stack(async |stack| {
            let seen = RefCell::new(Vec::new());
            let http = EmbassyHttp::new(stack, b"not a certificate", &Zero);
            let known = [("api.lan", ADDRESS)];
            let request = request(url);
            let posting = http.post(&request, &mut sink);
            let server = serve_http(stack, PORT, response, &seen);
            let Either3::Third(result) = select3(serve_dns(stack, &known), server, posting).await;
            Exchange {
                result,
                sink,
                request: seen.take(),
            }
        })
        .await
    }

    async fn post_plain(response: &[u8]) -> Exchange {
        post(URL, response, Collect::default()).await
    }

    fn failure(exchange: Exchange) -> HttpFailure {
        match exchange.result {
            Err(PostError::Status(failure)) => failure,
            other => panic!("expected an error status, got {other:?}"),
        }
    }

    fn unsent(exchange: Exchange) -> SendError {
        match exchange.result {
            Err(PostError::Unsent(error)) => error,
            other => panic!("expected an unsent request, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn posts_the_json_body_with_the_requests_headers() {
        let exchange = post_plain(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
        let request = String::from_utf8(exchange.request).unwrap();
        assert!(request.starts_with("POST /v1/messages HTTP/1.1\r\n"));
        assert!(request.contains("x-api-key: sk-test\r\n"));
        assert!(request.contains("Content-Type: application/json\r\n"));
        assert!(request.ends_with("\r\n\r\n{\"model\":\"m\"}"));
    }

    #[tokio::test]
    async fn streams_a_successful_body_into_the_sink() {
        let exchange = post_plain(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello").await;
        assert!(exchange.result.is_ok());
        assert_eq!(exchange.sink.bytes, b"hello");
    }

    #[tokio::test]
    async fn stops_reading_when_the_sink_has_enough() {
        let body = vec![b'x'; 3 * CHUNK_BUFFER];
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        response.extend_from_slice(&body);
        let sink = Collect {
            chunks_before_stopping: Some(0),
            ..Collect::default()
        };
        let exchange = post(URL, &response, sink).await;
        assert!(exchange.result.is_ok());
        assert!(exchange.sink.bytes.len() < body.len());
    }

    #[tokio::test]
    async fn a_sink_that_fails_fails_the_body() {
        let sink = Collect {
            fail: true,
            ..Collect::default()
        };
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        let exchange = post(URL, response, sink).await;
        let Err(PostError::Body(error)) = exchange.result else {
            panic!("expected a body error");
        };
        assert_eq!(error.to_string(), "the sink is full");
    }

    #[tokio::test]
    async fn a_body_cut_short_fails_while_reading() {
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nhello";
        let exchange = post_ending(URL, (response, Ending::Reset), Collect::default()).await;
        let Err(PostError::Body(error)) = exchange.result else {
            panic!("expected a body error");
        };
        assert!(error.to_string().starts_with("reading the response: "));
    }

    #[tokio::test]
    async fn an_error_status_returns_its_body_and_retry_after() {
        let response =
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 4\r\n\r\nslow";
        let failure = failure(post_plain(response).await);
        assert_eq!(failure.status, 429);
        assert_eq!(failure.retry_after, Some(Duration::from_secs(7)));
        assert_eq!(failure.body, "slow");
    }

    #[tokio::test]
    async fn an_error_status_without_retry_after_has_none() {
        let response = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
        let failure = failure(post_plain(response).await);
        assert_eq!(failure.retry_after, None);
        assert_eq!(failure.body, "");
    }

    #[tokio::test]
    async fn keeps_only_the_start_of_a_long_error_body() {
        let body = vec![b'e'; 3 * MAX_ERROR_BODY];
        let mut response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(&body);
        let failure = failure(post_plain(&response).await);
        assert!(failure.body.len() >= MAX_ERROR_BODY);
        assert!(failure.body.len() < body.len());
    }

    #[tokio::test]
    async fn an_error_body_cut_short_says_it_could_not_be_read() {
        let response = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 50\r\n\r\nshort";
        let exchange = post_ending(URL, (response, Ending::Reset), Collect::default()).await;
        assert!(
            failure(exchange)
                .body
                .starts_with("(the error body could not be read: ")
        );
    }

    #[tokio::test]
    async fn a_host_that_cannot_be_looked_up_is_worth_retrying() {
        let exchange = post("http://nowhere.lan:8080/", b"", Collect::default()).await;
        assert_eq!(unsent(exchange), SendError::Transient("Dns".into()));
    }

    #[tokio::test]
    async fn a_refused_connection_is_worth_retrying() {
        let exchange = post("http://api.lan:9/", b"", Collect::default()).await;
        assert!(matches!(unsent(exchange), SendError::Transient(_)));
    }

    #[tokio::test]
    async fn a_server_that_fails_tls_is_not_retried() {
        let exchange = post("https://api.lan:8080/", b"not tls", Collect::default()).await;
        assert!(matches!(unsent(exchange), SendError::Fatal(_)));
    }
}
