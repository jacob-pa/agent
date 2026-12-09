use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde_json::Value;

pub type ByteStream = Pin<Box<dyn Stream<Item = anyhow::Result<Vec<u8>>> + Send>>;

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

pub enum HttpReply {
    Streaming(ByteStream),
    Failed(HttpFailure),
}

#[derive(Debug, Clone, PartialEq)]
pub enum SendError {
    Transient(String),
    Fatal(String),
}

#[cfg_attr(test, autospy::autospy)]
#[async_trait]
pub trait Http: Send + Sync {
    async fn post(&self, request: HttpRequest) -> Result<HttpReply, SendError>;
}

pub struct ReqwestHttp {
    client: reqwest::Client,
}

impl ReqwestHttp {
    pub fn new() -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Http for ReqwestHttp {
    async fn post(&self, request: HttpRequest) -> Result<HttpReply, SendError> {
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
        Ok(into_reply(response).await)
    }
}

fn classify_send_error(error: reqwest::Error) -> SendError {
    if error.is_connect() || error.is_timeout() {
        SendError::Transient(error.to_string())
    } else {
        SendError::Fatal(error.to_string())
    }
}

async fn into_reply(response: reqwest::Response) -> HttpReply {
    if response.status().is_success() {
        return HttpReply::Streaming(byte_stream(response));
    }
    HttpReply::Failed(HttpFailure {
        status: response.status().as_u16(),
        retry_after: retry_after(response.headers()),
        body: response.text().await.unwrap_or_default(),
    })
}

fn byte_stream(response: reqwest::Response) -> ByteStream {
    Box::pin(response.bytes_stream().map(|chunk| Ok(chunk?.to_vec())))
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let seconds = headers.get("retry-after")?.to_str().ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use reqwest::header::{HeaderMap, HeaderValue};

    use super::*;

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
        let request = HttpRequest {
            url: "http://127.0.0.1:1/".into(),
            headers: vec![],
            body: Value::Null,
        };
        assert!(matches!(
            http.post(request).await,
            Err(SendError::Transient(_))
        ));
    }

    #[tokio::test]
    async fn invalid_url_is_fatal() {
        let http = ReqwestHttp::new().unwrap();
        let request = HttpRequest {
            url: "not a url".into(),
            headers: vec![],
            body: Value::Null,
        };
        assert!(matches!(http.post(request).await, Err(SendError::Fatal(_))));
    }
}
