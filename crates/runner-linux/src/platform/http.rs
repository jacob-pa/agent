use std::time::Duration;

use async_trait::async_trait;
use runner::platform::http::{
    BodySink, Http, HttpFailure, HttpReply, HttpRequest, SendError, deliver, parse_retry_after,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
// The API pings during long responses, so this much silence means the stream has stalled.
const READ_TIMEOUT: Duration = Duration::from_secs(300);

pub struct ReqwestHttp {
    client: reqwest::Client,
}

impl ReqwestHttp {
    pub fn new() -> anyhow::Result<Self> {
        Self::with_read_timeout(READ_TIMEOUT)
    }

    fn with_read_timeout(read_timeout: Duration) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(read_timeout)
            .build()?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Http for ReqwestHttp {
    async fn post(
        &self,
        request: &HttpRequest,
        body: &mut dyn BodySink,
    ) -> Result<HttpReply, SendError> {
        let builder = request
            .headers
            .iter()
            .fold(self.client.post(&request.url), |builder, (name, value)| {
                builder.header(name, value)
            });
        let response = builder
            .json(&request.body)
            .send()
            .await
            .map_err(classify_send_error)?;
        Ok(into_reply(response, body).await)
    }
}

fn classify_send_error(error: reqwest::Error) -> SendError {
    if error.is_connect() || error.is_timeout() {
        SendError::Transient(error.to_string())
    } else {
        SendError::Fatal(error.to_string())
    }
}

async fn into_reply(response: reqwest::Response, body: &mut dyn BodySink) -> HttpReply {
    if response.status().is_success() {
        return HttpReply::Delivered(deliver(response.bytes_stream(), body).await);
    }
    HttpReply::Failed(HttpFailure {
        status: response.status().as_u16(),
        retry_after: retry_after(response.headers()),
        body: error_body(response).await,
    })
}

async fn error_body(response: reqwest::Response) -> String {
    response
        .text()
        .await
        .unwrap_or_else(|error| format!("(the error body could not be read: {error})"))
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    parse_retry_after(headers.get("retry-after")?.as_bytes())
}

#[cfg(test)]
mod tests {
    use reqwest::header::{HeaderMap, HeaderValue};
    use runner::platform::http::Reading;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[derive(Default)]
    struct Collect(Vec<u8>);

    #[async_trait]
    impl BodySink for Collect {
        async fn chunk(&mut self, bytes: &[u8]) -> anyhow::Result<Reading> {
            self.0.extend_from_slice(bytes);
            Ok(Reading::More)
        }
    }

    fn request_to(url: String) -> HttpRequest {
        HttpRequest {
            url,
            headers: vec![],
            body: Value::Null,
        }
    }

    async fn server_replying(reply: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = socket.read(&mut request).await;
            socket.write_all(reply.as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        format!("http://{address}/")
    }

    async fn server_recording_the_request() -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let recorded = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let length = socket.read(&mut request).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8_lossy(&request[..length]).into_owned()
        });
        (format!("http://{address}/"), recorded)
    }

    #[tokio::test]
    async fn request_headers_are_sent() {
        let (url, recorded) = server_recording_the_request().await;
        let request = HttpRequest {
            url,
            headers: vec![("x-api-key".into(), "secret".into())],
            body: Value::Null,
        };
        ReqwestHttp::new()
            .unwrap()
            .post(&request, &mut Collect::default())
            .await
            .unwrap();
        assert!(recorded.await.unwrap().contains("x-api-key: secret\r\n"));
    }

    #[tokio::test]
    async fn successful_body_is_delivered_to_the_sink() {
        let url = server_replying("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello").await;
        let mut sink = Collect::default();
        let reply = ReqwestHttp::new()
            .unwrap()
            .post(&request_to(url), &mut sink)
            .await;
        assert!(matches!(reply, Ok(HttpReply::Delivered(Ok(())))));
        assert_eq!(sink.0, b"hello");
    }

    #[tokio::test]
    async fn error_status_is_a_failure_with_its_body() {
        let url = server_replying(
            "HTTP/1.1 529 Overloaded\r\nretry-after: 3\r\ncontent-length: 4\r\n\r\nbusy",
        )
        .await;
        let reply = ReqwestHttp::new()
            .unwrap()
            .post(&request_to(url), &mut Collect::default())
            .await;
        let Ok(HttpReply::Failed(failure)) = reply else {
            panic!("expected a failure, got {reply:?}");
        };
        assert_eq!(
            failure,
            HttpFailure {
                status: 529,
                retry_after: Some(Duration::from_secs(3)),
                body: "busy".into()
            }
        );
    }

    fn headers_with_retry_after(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn retry_after_seconds_are_parsed() {
        assert_eq!(
            retry_after(&headers_with_retry_after("12")),
            Some(Duration::from_secs(12))
        );
    }

    #[test]
    fn retry_after_http_date_is_ignored() {
        assert_eq!(
            retry_after(&headers_with_retry_after("Wed, 21 Oct 2026 07:28:00 GMT")),
            None
        );
    }

    #[test]
    fn missing_retry_after_is_none() {
        assert_eq!(retry_after(&HeaderMap::new()), None);
    }

    #[tokio::test]
    async fn connection_refused_is_transient() {
        let http = ReqwestHttp::new().unwrap();
        let request = request_to("http://127.0.0.1:1/".into());
        assert!(matches!(
            http.post(&request, &mut Collect::default()).await,
            Err(SendError::Transient(_))
        ));
    }

    #[tokio::test]
    async fn stalled_stream_times_out() {
        let http = ReqwestHttp::with_read_timeout(Duration::from_millis(100)).unwrap();
        let url = server_replying("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n").await;
        let reply = tokio::time::timeout(
            Duration::from_secs(5),
            http.post(&request_to(url), &mut Collect::default()),
        )
        .await
        .unwrap();
        let Ok(HttpReply::Delivered(delivered)) = reply else {
            panic!("expected a delivered reply, got {reply:?}");
        };
        let error = delivered.unwrap_err();
        assert!(error.to_string().starts_with("reading response stream"));
    }

    #[tokio::test]
    async fn invalid_url_is_fatal() {
        let http = ReqwestHttp::new().unwrap();
        let request = request_to("not a url".into());
        assert!(matches!(
            http.post(&request, &mut Collect::default()).await,
            Err(SendError::Fatal(_))
        ));
    }
}
