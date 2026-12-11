//! The `service_logs` tool, offered when `[runner].service_logs` is true. It reads through
//! `journalctl`, so the agent sees only what the runner's user may read in the journal: add that
//! user to the `systemd-journal` group to show it every service's logs.

mod journal;
mod journalctl;
mod render;

use std::sync::Arc;

use anyhow::{Context, bail};
use llm::conversation::ToolSpec;
use runner::tools::Tool;
use serde_json::{Value, json};

pub use journal::Journal;
pub use journalctl::Journalctl;

use super::input::{positive, string};
use journal::{LogEnd, LogRequest};

const SERVICE_LOGS: &str = "service_logs";
const DEFAULT_LIMIT: usize = 200;

pub struct ServiceLogsTool<J> {
    journal: Arc<J>,
}

#[async_trait::async_trait]
impl<J: Journal> Tool for ServiceLogsTool<J> {
    fn spec(&self) -> ToolSpec {
        service_logs_spec()
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let request = parse_input(input)?;
        let journal = Arc::clone(&self.journal);
        tokio::task::spawn_blocking(move || journal.read(request))
            .await
            .context("reading the logs was interrupted")?
    }
}

impl<J: Journal> ServiceLogsTool<J> {
    pub fn new(journal: J) -> Self {
        Self {
            journal: Arc::new(journal),
        }
    }
}

fn service_logs_spec() -> ToolSpec {
    ToolSpec {
        name: SERVICE_LOGS.into(),
        description: "Read the system journal of one systemd service, oldest first. \
            Read from the end for its newest lines or from the start for its oldest, and \
            pass limit to choose how many lines."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "service": {"type": "string", "description": "The service's unit name, such as nginx or nginx.service."},
                "from": {"type": "string", "enum": ["start", "end"], "description": "end reads the newest lines, start the oldest. Defaults to end."},
                "limit": {"type": "integer", "minimum": 1, "description": format!("Most lines to read. Defaults to {DEFAULT_LIMIT}.")},
            },
            "required": ["service"],
        }),
    }
}

fn parse_input(input: &Value) -> anyhow::Result<LogRequest> {
    let service = string(input, "service")?;
    Ok(LogRequest {
        service: service.to_owned(),
        from: log_end(input)?,
        limit: positive(input, "limit", DEFAULT_LIMIT)?,
    })
}

fn log_end(input: &Value) -> anyhow::Result<LogEnd> {
    match input.get("from") {
        None | Some(Value::Null) => Ok(LogEnd::End),
        Some(Value::String(from)) if from == "end" => Ok(LogEnd::End),
        Some(Value::String(from)) if from == "start" => Ok(LogEnd::Start),
        Some(_) => bail!("from must be \"start\" or \"end\""),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use journal::JournalSpy;

    use super::*;

    fn tool() -> (ServiceLogsTool<JournalSpy>, JournalSpy) {
        let journal = JournalSpy::default();
        journal.read.returns.set_fn(|_| Ok("logs".into()));
        (ServiceLogsTool::new(journal.clone()), journal)
    }

    fn request(service: &str, from: LogEnd, limit: usize) -> LogRequest {
        LogRequest {
            service: service.into(),
            from,
            limit,
        }
    }

    async fn spy_after(input: Value) -> JournalSpy {
        let (tool, journal) = tool();
        tool.run(&input).await.unwrap();
        journal
    }

    async fn error_for(input: Value) -> String {
        let (tool, journal) = tool();
        let error = tool.run(&input).await.unwrap_err().to_string();
        assert!(journal.read.arguments.is_empty());
        error
    }

    #[test]
    fn is_named_service_logs() {
        let (tool, _) = tool();
        assert_eq!(tool.spec().name, "service_logs");
    }

    #[test]
    fn spec_requires_only_the_service() {
        assert_eq!(
            service_logs_spec().input_schema["required"],
            json!(["service"])
        );
    }

    #[tokio::test]
    async fn returns_what_the_journal_gives() {
        let (tool, _) = tool();
        let output = tool.run(&json!({"service": "web"})).await;
        assert_eq!(output.unwrap(), "logs");
    }

    #[tokio::test]
    async fn reads_the_newest_lines_by_default() {
        assert_eq!(
            spy_after(json!({"service": "web"})).await.read.arguments,
            [request("web", LogEnd::End, DEFAULT_LIMIT)]
        );
    }

    #[tokio::test]
    async fn null_from_and_limit_mean_the_defaults() {
        let input = json!({"service": "web", "from": null, "limit": null});
        assert_eq!(
            spy_after(input).await.read.arguments,
            [request("web", LogEnd::End, DEFAULT_LIMIT)]
        );
    }

    #[tokio::test]
    async fn can_read_from_the_start() {
        let input = json!({"service": "web", "from": "start", "limit": 5});
        assert_eq!(
            spy_after(input).await.read.arguments,
            [request("web", LogEnd::Start, 5)]
        );
    }

    #[tokio::test]
    async fn can_read_from_the_end() {
        let input = json!({"service": "web", "from": "end", "limit": 3});
        assert_eq!(
            spy_after(input).await.read.arguments,
            [request("web", LogEnd::End, 3)]
        );
    }

    #[tokio::test]
    async fn journal_errors_are_returned() {
        let (tool, journal) = tool();
        journal.read.returns.set_fn(|_| Err(anyhow!("no journal")));
        let error = tool.run(&json!({"service": "web"})).await;
        assert_eq!(error.unwrap_err().to_string(), "no journal");
    }

    #[tokio::test]
    async fn missing_service_is_rejected() {
        assert_eq!(error_for(json!({})).await, "service must be a string");
    }

    #[tokio::test]
    async fn non_string_service_is_rejected() {
        assert_eq!(
            error_for(json!({"service": 1})).await,
            "service must be a string"
        );
    }

    #[tokio::test]
    async fn unknown_from_is_rejected() {
        let error = error_for(json!({"service": "web", "from": "middle"})).await;
        assert_eq!(error, "from must be \"start\" or \"end\"");
    }

    #[tokio::test]
    async fn non_string_from_is_rejected() {
        let error = error_for(json!({"service": "web", "from": 1})).await;
        assert_eq!(error, "from must be \"start\" or \"end\"");
    }

    #[tokio::test]
    async fn zero_limit_is_rejected() {
        let error = error_for(json!({"service": "web", "limit": 0})).await;
        assert_eq!(error, "limit must be a whole number of at least 1");
    }
}
