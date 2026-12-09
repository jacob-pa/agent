use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};

pub const SIGNATURE: &str = "fake-signature";

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub thinking: String,
    pub text: String,
}

impl Reply {
    pub fn new(thinking: &str, text: &str) -> Self {
        Self {
            thinking: thinking.into(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordedRequest {
    pub api_key: Option<String>,
    pub body: Value,
}

pub struct FakeAnthropic {
    url: String,
    script: Arc<Script>,
}

#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Reply>>,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl FakeAnthropic {
    pub async fn start(replies: Vec<Reply>) -> anyhow::Result<Self> {
        let script = Arc::new(Script {
            replies: Mutex::new(replies.into()),
            ..Script::default()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(axum::serve(listener, router(script.clone())).into_future());
        Ok(Self { url, script })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.script.requests.lock().unwrap().clone()
    }
}

fn router(script: Arc<Script>) -> Router {
    Router::new()
        .route("/v1/messages", post(messages))
        .with_state(script)
}

async fn messages(
    State(script): State<Arc<Script>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    script.record(api_key(&headers), body);
    match script.next_reply() {
        Some(reply) => streamed(&reply),
        None => no_reply_left(),
    }
}

impl Script {
    fn record(&self, api_key: Option<String>, body: Value) {
        self.requests
            .lock()
            .unwrap()
            .push(RecordedRequest { api_key, body });
    }

    fn next_reply(&self) -> Option<Reply> {
        self.replies.lock().unwrap().pop_front()
    }
}

fn api_key(headers: &HeaderMap) -> Option<String> {
    Some(headers.get("x-api-key")?.to_str().ok()?.to_owned())
}

fn streamed(reply: &Reply) -> Response {
    let frames = stream_events(reply)
        .iter()
        .map(sse_frame)
        .collect::<Vec<_>>();
    let body = Body::from_stream(futures_util::stream::iter(
        frames.into_iter().map(Ok::<_, Infallible>),
    ));
    ([("content-type", "text/event-stream")], body).into_response()
}

fn no_reply_left() -> Response {
    let error = json!({"type": "error", "error": {"type": "invalid_request_error", "message": "the fake has no scripted reply left"}});
    (StatusCode::BAD_REQUEST, Json(error)).into_response()
}

pub fn stream_events(reply: &Reply) -> Vec<Value> {
    let mut events = vec![message_start()];
    events.extend(thinking_block(0, &reply.thinking));
    events.extend(text_block(1, &reply.text));
    events.push(message_delta());
    events.push(json!({"type": "message_stop"}));
    events
}

fn message_start() -> Value {
    json!({
        "type": "message_start",
        "message": {
            "id": "msg_fake", "type": "message", "role": "assistant", "model": "fake-model",
            "content": [], "stop_reason": null, "usage": {"input_tokens": 1, "output_tokens": 0}
        }
    })
}

fn thinking_block(index: usize, thinking: &str) -> Vec<Value> {
    let mut events = vec![block_start(
        index,
        json!({"type": "thinking", "thinking": "", "signature": ""}),
    )];
    events.extend(
        word_chunks(thinking)
            .into_iter()
            .map(|chunk| block_delta(index, json!({"type": "thinking_delta", "thinking": chunk}))),
    );
    events.push(block_delta(
        index,
        json!({"type": "signature_delta", "signature": SIGNATURE}),
    ));
    events.push(block_stop(index));
    events
}

fn text_block(index: usize, text: &str) -> Vec<Value> {
    let mut events = vec![block_start(index, json!({"type": "text", "text": ""}))];
    events.extend(
        word_chunks(text)
            .into_iter()
            .map(|chunk| block_delta(index, json!({"type": "text_delta", "text": chunk}))),
    );
    events.push(block_stop(index));
    events
}

fn block_start(index: usize, block: Value) -> Value {
    json!({"type": "content_block_start", "index": index, "content_block": block})
}

fn block_delta(index: usize, delta: Value) -> Value {
    json!({"type": "content_block_delta", "index": index, "delta": delta})
}

fn block_stop(index: usize) -> Value {
    json!({"type": "content_block_stop", "index": index})
}

fn message_delta() -> Value {
    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 10}})
}

pub fn word_chunks(text: &str) -> Vec<String> {
    text.split_inclusive(' ').map(str::to_owned).collect()
}

pub fn sse_frame(event: &Value) -> String {
    format!(
        "event: {}\ndata: {event}\n\n",
        event["type"].as_str().unwrap_or("message")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> Reply {
        Reply::new("deep thought", "Hello there friend")
    }

    fn event_types(events: &[Value]) -> Vec<&str> {
        events.iter().map(|e| e["type"].as_str().unwrap()).collect()
    }

    fn deltas_of(events: &[Value], kind: &str, field: &str) -> String {
        events
            .iter()
            .filter(|e| e["delta"]["type"] == kind)
            .map(|e| e["delta"][field].as_str().unwrap())
            .collect()
    }

    #[test]
    fn word_chunks_keep_spaces_and_rejoin_exactly() {
        assert_eq!(word_chunks("a bc d"), ["a ", "bc ", "d"]);
        assert_eq!(word_chunks("a bc d").concat(), "a bc d");
    }

    #[test]
    fn word_chunks_of_empty_text_is_empty() {
        assert!(word_chunks("").is_empty());
    }

    #[test]
    fn sse_frame_names_the_event_and_ends_with_blank_line() {
        let frame = sse_frame(&json!({"type": "ping"}));
        assert_eq!(frame, "event: ping\ndata: {\"type\":\"ping\"}\n\n");
    }

    #[test]
    fn stream_starts_and_stops_a_message() {
        let events = stream_events(&reply());
        let types = event_types(&events);
        assert_eq!(types.first(), Some(&"message_start"));
        assert_eq!(types[types.len() - 2..], ["message_delta", "message_stop"]);
    }

    #[test]
    fn stream_carries_thinking_then_text() {
        let events = stream_events(&reply());
        assert_eq!(events[1]["content_block"]["type"], "thinking");
        let text_start = events
            .iter()
            .find(|e| e["index"] == 1 && e["type"] == "content_block_start");
        assert_eq!(text_start.unwrap()["content_block"]["type"], "text");
    }

    #[test]
    fn stream_deltas_spell_out_the_reply() {
        let events = stream_events(&reply());
        assert_eq!(
            deltas_of(&events, "thinking_delta", "thinking"),
            "deep thought"
        );
        assert_eq!(
            deltas_of(&events, "text_delta", "text"),
            "Hello there friend"
        );
    }

    #[test]
    fn thinking_is_signed() {
        let events = stream_events(&reply());
        assert_eq!(
            deltas_of(&events, "signature_delta", "signature"),
            SIGNATURE
        );
    }

    #[test]
    fn stream_ends_the_turn() {
        let events = stream_events(&reply());
        let delta = events.iter().find(|e| e["type"] == "message_delta");
        assert_eq!(delta.unwrap()["delta"]["stop_reason"], "end_turn");
    }

    #[test]
    fn api_key_is_read_from_headers() {
        let mut headers = HeaderMap::new();
        assert_eq!(api_key(&headers), None);
        headers.insert("x-api-key", "k".parse().unwrap());
        assert_eq!(api_key(&headers), Some("k".into()));
    }

    #[test]
    fn script_hands_out_replies_in_order_then_none() {
        let script = Script {
            replies: Mutex::new(vec![Reply::new("a", "b"), Reply::new("c", "d")].into()),
            ..Script::default()
        };
        assert_eq!(script.next_reply(), Some(Reply::new("a", "b")));
        assert_eq!(script.next_reply(), Some(Reply::new("c", "d")));
        assert_eq!(script.next_reply(), None);
    }

    #[test]
    fn script_records_requests() {
        let script = Script::default();
        script.record(Some("k".into()), json!({"x": 1}));
        assert_eq!(
            *script.requests.lock().unwrap(),
            [RecordedRequest {
                api_key: Some("k".into()),
                body: json!({"x": 1})
            }]
        );
    }
}
