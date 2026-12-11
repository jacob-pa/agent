//! The `service_logs` tool, part of the `[tools.services]` kit. It reads through
//! `journalctl`, so the agent sees only what the runner's user may read in the journal: add that
//! user to the `systemd-journal` group to show it every service's logs.

mod journal;
mod journalctl;
mod render;

use std::sync::Arc;

use anyhow::Context;
use runner::tools::Tool;
use schemars::JsonSchema;
use serde::Deserialize;

pub use journal::Journal;
pub use journalctl::Journalctl;

use crate::tools::input::{Count, count_or};
use crate::tools::services::allowed::AllowedServices;
use crate::tools::services::unit_name::ServiceName;
use journal::{LogEnd, LogRequest};

const DEFAULT_LIMIT: usize = 200;

pub struct ServiceLogsTool<J> {
    journal: Arc<J>,
    allowed: AllowedServices,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceLogsInput {
    #[schemars(description = "The service's unit name, such as nginx or nginx.service.")]
    service: ServiceName,
    #[schemars(description = "end reads the newest lines, start the oldest. Defaults to end.")]
    from: Option<LogEnd>,
    #[schemars(description = format!("Most lines to read. Defaults to {DEFAULT_LIMIT}."))]
    limit: Option<Count>,
}

#[async_trait::async_trait]
impl<J: Journal> Tool for ServiceLogsTool<J> {
    type Input = ServiceLogsInput;

    const NAME: &'static str = "service_logs";

    fn description(&self) -> String {
        self.allowed.describe(
            "Read the system journal of one systemd service, oldest first. Read from the end for \
             its newest lines or from the start for its oldest, and pass limit to choose how many \
             lines.",
        )
    }

    async fn run(&self, input: ServiceLogsInput) -> anyhow::Result<String> {
        self.allowed.check(&input.service)?;
        let request = log_request(input);
        let journal = Arc::clone(&self.journal);
        tokio::task::spawn_blocking(move || journal.read(request))
            .await
            .context("reading the logs was interrupted")?
    }
}

impl<J: Journal> ServiceLogsTool<J> {
    pub fn new(journal: J, allowed: AllowedServices) -> Self {
        Self {
            journal: Arc::new(journal),
            allowed,
        }
    }
}

fn log_request(input: ServiceLogsInput) -> LogRequest {
    LogRequest {
        service: input.service,
        from: input.from.unwrap_or_default(),
        limit: count_or(input.limit, DEFAULT_LIMIT),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use journal::JournalSpy;
    use runner::tools::AnyTool;
    use serde_json::{Value, json};

    use super::*;

    fn tool() -> (ServiceLogsTool<JournalSpy>, JournalSpy) {
        tool_for(AllowedServices::All)
    }

    fn tool_for(allowed: AllowedServices) -> (ServiceLogsTool<JournalSpy>, JournalSpy) {
        let journal = JournalSpy::default();
        journal.read.returns.set_fn(|_| Ok("logs".into()));
        (ServiceLogsTool::new(journal.clone(), allowed), journal)
    }

    fn only_web() -> AllowedServices {
        AllowedServices::Only(vec!["web.service".into()])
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
        tool.call(&input).await.unwrap();
        journal
    }

    async fn error_for(input: Value) -> String {
        let (tool, journal) = tool();
        let error = tool.call(&input).await.unwrap_err().to_string();
        assert!(journal.read.arguments.is_empty());
        error
    }

    #[test]
    fn the_spec_names_the_tool_and_describes_each_field() {
        let spec = tool().0.spec();
        assert_eq!(spec.name, "service_logs");
        let schema = spec.input_schema;
        assert_eq!(schema["required"], json!(["service"]));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["service"]["maxLength"], 256);
        assert_eq!(
            schema["properties"]["from"]["enum"],
            json!(["start", "end", null])
        );
        assert_eq!(schema["properties"]["limit"]["minimum"], 1);
        assert_eq!(
            schema["properties"]["limit"]["description"],
            "Most lines to read. Defaults to 200."
        );
    }

    #[test]
    fn the_description_names_the_allowed_services() {
        let description = tool_for(only_web()).0.description();
        assert!(
            description.starts_with("Read the system journal"),
            "{description}"
        );
        assert!(
            description.ends_with(" Allowed services: web.service."),
            "{description}"
        );
    }

    #[tokio::test]
    async fn reads_an_allowed_service() {
        let (tool, journal) = tool_for(only_web());
        tool.call(&json!({"service": "web"})).await.unwrap();
        assert_eq!(
            journal.read.arguments,
            [request("web", LogEnd::End, DEFAULT_LIMIT)]
        );
    }

    #[tokio::test]
    async fn refuses_a_service_that_is_not_allowed() {
        let (tool, journal) = tool_for(only_web());
        let error = tool.call(&json!({"service": "sshd"})).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "sshd is not a service the agent may look at; it may look at only web.service"
        );
        assert!(journal.read.arguments.is_empty());
    }

    #[tokio::test]
    async fn returns_what_the_journal_gives() {
        let (tool, _) = tool();
        let output = tool.call(&json!({"service": "web"})).await;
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
        let error = tool.call(&json!({"service": "web"})).await;
        assert_eq!(error.unwrap_err().to_string(), "no journal");
    }

    #[tokio::test]
    async fn missing_service_is_rejected() {
        assert_eq!(
            error_for(json!({})).await,
            "invalid input: missing field `service`"
        );
    }

    #[tokio::test]
    async fn non_string_service_is_rejected() {
        assert_eq!(
            error_for(json!({"service": 1})).await,
            "invalid input: invalid type: integer `1`, expected a string"
        );
    }

    #[tokio::test]
    async fn unknown_from_is_rejected() {
        let error = error_for(json!({"service": "web", "from": "middle"})).await;
        assert_eq!(
            error,
            "invalid input: unknown variant `middle`, expected `start` or `end`"
        );
    }

    #[tokio::test]
    async fn non_string_from_is_rejected() {
        let error = error_for(json!({"service": "web", "from": 1})).await;
        assert!(
            error.starts_with("invalid input: invalid type: integer `1`"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn zero_limit_is_rejected() {
        let error = error_for(json!({"service": "web", "limit": 0})).await;
        assert_eq!(
            error,
            "invalid input: expected a whole number of at least 1, got 0"
        );
    }

    #[tokio::test]
    async fn bad_service_names_are_rejected() {
        let error = error_for(json!({"service": "--file=x"})).await;
        assert_eq!(
            error,
            "invalid input: the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[tokio::test]
    async fn unknown_fields_are_rejected() {
        let error = error_for(json!({"service": "web", "since": "today"})).await;
        assert!(
            error.starts_with("invalid input: unknown field `since`"),
            "{error}"
        );
    }
}
