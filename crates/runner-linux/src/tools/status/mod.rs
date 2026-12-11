//! The `service_status` tool, offered when `[runner].service_status` is true. It runs
//! `systemctl show` for a fixed set of properties only.

mod render;
mod services;
mod systemctl;

use std::sync::Arc;

use anyhow::Context;
use llm::conversation::ToolSpec;
use runner::tools::Tool;
use serde_json::{Value, json};

pub use services::Services;
pub use systemctl::Systemctl;

use super::input::string;

const SERVICE_STATUS: &str = "service_status";

pub struct ServiceStatusTool<S> {
    services: Arc<S>,
}

#[async_trait::async_trait]
impl<S: Services> Tool for ServiceStatusTool<S> {
    fn spec(&self) -> ToolSpec {
        service_status_spec()
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let service = string(input, "service")?.to_owned();
        let services = Arc::clone(&self.services);
        tokio::task::spawn_blocking(move || services.status(service))
            .await
            .context("reading the status was interrupted")?
    }
}

impl<S: Services> ServiceStatusTool<S> {
    pub fn new(services: S) -> Self {
        Self {
            services: Arc::new(services),
        }
    }
}

fn service_status_spec() -> ToolSpec {
    ToolSpec {
        name: SERVICE_STATUS.into(),
        description: "Show the state of one systemd unit: whether it is running, failed or \
            stopped and since when, how its main process last ended, how often it restarted, \
            and its memory, CPU time and tasks."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "service": {"type": "string", "description": "The unit name, such as nginx or nginx.service."},
            },
            "required": ["service"],
        }),
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use services::ServicesSpy;

    use super::*;

    fn tool() -> (ServiceStatusTool<ServicesSpy>, ServicesSpy) {
        let services = ServicesSpy::default();
        services.status.returns.set_fn(|_| Ok("active".into()));
        (ServiceStatusTool::new(services.clone()), services)
    }

    async fn error_for(input: Value) -> String {
        let (tool, services) = tool();
        let error = tool.run(&input).await.unwrap_err().to_string();
        assert!(services.status.arguments.is_empty());
        error
    }

    #[test]
    fn is_named_service_status() {
        let (tool, _) = tool();
        assert_eq!(tool.spec().name, "service_status");
    }

    #[test]
    fn spec_requires_the_service() {
        assert_eq!(
            service_status_spec().input_schema["required"],
            json!(["service"])
        );
    }

    #[tokio::test]
    async fn asks_for_the_named_service() {
        let (tool, services) = tool();
        tool.run(&json!({"service": "web"})).await.unwrap();
        assert_eq!(services.status.arguments, ["web".to_owned()]);
    }

    #[tokio::test]
    async fn returns_what_the_services_give() {
        let (tool, _) = tool();
        let output = tool.run(&json!({"service": "web"})).await;
        assert_eq!(output.unwrap(), "active");
    }

    #[tokio::test]
    async fn service_errors_are_returned() {
        let (tool, services) = tool();
        services
            .status
            .returns
            .set_fn(|_| Err(anyhow!("no systemd")));
        let error = tool.run(&json!({"service": "web"})).await;
        assert_eq!(error.unwrap_err().to_string(), "no systemd");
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
}
