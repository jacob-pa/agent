use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use core::time::Duration;

use serde_json::Value;

use crate::platform::http::{HttpFailure, SendError};

pub const MAX_ATTEMPTS: u32 = 4;
const MAX_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
pub enum Decision {
    RetryAfter(Duration),
    GiveUp(String),
}

pub fn after_failure(failure: &HttpFailure, attempt: u32) -> Decision {
    let message = format!(
        "API error {}: {}",
        failure.status,
        error_message(&failure.body)
    );
    if !is_retryable_status(failure.status) || attempt >= MAX_ATTEMPTS {
        return Decision::GiveUp(message);
    }
    log::warn!("retryable {message} (attempt {attempt})");
    Decision::RetryAfter(wait(attempt, failure.retry_after))
}

pub fn after_send_error(error: &SendError, attempt: u32) -> Decision {
    match error {
        SendError::Transient(message) if attempt < MAX_ATTEMPTS => {
            log::warn!("connection error: {message} (attempt {attempt})");
            Decision::RetryAfter(wait(attempt, None))
        }
        SendError::Transient(message) | SendError::Fatal(message) => {
            Decision::GiveUp(format!("sending request: {message}"))
        }
    }
}

fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 429 | 500..=599)
}

fn wait(attempt: u32, retry_after: Option<Duration>) -> Duration {
    retry_after
        .unwrap_or_else(|| backoff(attempt))
        .min(MAX_WAIT)
}

fn backoff(attempt: u32) -> Duration {
    let doublings = 2u64.saturating_pow(attempt.saturating_sub(1));
    Duration::from_millis(500u64.saturating_mul(doublings))
}

fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| body.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16, retry_after: Option<u64>) -> HttpFailure {
        HttpFailure {
            status,
            retry_after: retry_after.map(Duration::from_secs),
            body: r#"{"error":{"message":"busy"}}"#.into(),
        }
    }

    #[test]
    fn retryable_statuses() {
        for status in [408, 409, 429, 500, 529, 599] {
            assert!(is_retryable_status(status), "{status}");
        }
    }

    #[test]
    fn non_retryable_statuses() {
        for status in [400, 401, 403, 404, 413] {
            assert!(!is_retryable_status(status), "{status}");
        }
    }

    #[test]
    fn backoff_doubles_from_half_a_second() {
        let waits: Vec<_> = (1..=4).map(backoff).collect();
        assert_eq!(waits, [500, 1000, 2000, 4000].map(Duration::from_millis));
    }

    #[test]
    fn retry_after_header_overrides_backoff() {
        assert_eq!(
            wait(1, Some(Duration::from_secs(7))),
            Duration::from_secs(7)
        );
    }

    #[test]
    fn wait_is_capped_at_a_minute() {
        assert_eq!(wait(1, Some(Duration::from_secs(600))), MAX_WAIT);
    }

    #[test]
    fn error_message_extracted_from_api_error_json() {
        assert_eq!(error_message(r#"{"error":{"message":"bad"}}"#), "bad");
    }

    #[test]
    fn error_message_falls_back_to_raw_body() {
        assert_eq!(error_message("gateway timeout"), "gateway timeout");
    }

    #[test]
    fn retryable_failure_waits() {
        assert_eq!(
            after_failure(&failure(529, None), 1),
            Decision::RetryAfter(Duration::from_millis(500))
        );
    }

    #[test]
    fn retryable_failure_is_logged() {
        crate::test_log::capture();
        after_failure(&failure(529, None), 2);
        assert!(crate::test_log::logged(
            "WARN retryable API error 529: busy (attempt 2)"
        ));
    }

    #[test]
    fn transient_send_error_is_logged() {
        crate::test_log::capture();
        after_send_error(&SendError::Transient("reset".into()), 1);
        assert!(crate::test_log::logged(
            "WARN connection error: reset (attempt 1)"
        ));
    }

    #[test]
    fn retryable_failure_honours_retry_after() {
        assert_eq!(
            after_failure(&failure(429, Some(3)), 1),
            Decision::RetryAfter(Duration::from_secs(3))
        );
    }

    #[test]
    fn retryable_failure_gives_up_on_last_attempt() {
        assert_eq!(
            after_failure(&failure(529, None), MAX_ATTEMPTS),
            Decision::GiveUp("API error 529: busy".into())
        );
    }

    #[test]
    fn client_error_gives_up_immediately() {
        assert!(matches!(
            after_failure(&failure(400, None), 1),
            Decision::GiveUp(_)
        ));
    }

    #[test]
    fn transient_send_error_retries() {
        let decision = after_send_error(&SendError::Transient("reset".into()), 2);
        assert_eq!(decision, Decision::RetryAfter(Duration::from_secs(1)));
    }

    #[test]
    fn transient_send_error_gives_up_on_last_attempt() {
        let decision = after_send_error(&SendError::Transient("reset".into()), MAX_ATTEMPTS);
        assert_eq!(decision, Decision::GiveUp("sending request: reset".into()));
    }

    #[test]
    fn fatal_send_error_gives_up() {
        let decision = after_send_error(&SendError::Fatal("bad url".into()), 1);
        assert_eq!(
            decision,
            Decision::GiveUp("sending request: bad url".into())
        );
    }

    #[test]
    fn backoff_never_overflows() {
        assert_eq!(wait(u32::MAX, None), MAX_WAIT);
        assert_eq!(backoff(0), Duration::from_millis(500));
    }
}
