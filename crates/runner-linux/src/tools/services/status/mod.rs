//! The `service_status` tool, part of the `[tools.services]` kit. It runs
//! `systemctl show` for a fixed set of properties only.

mod render;
mod services;
mod systemctl;

use std::sync::Arc;

use anyhow::Context;
use runner::tools::Tool;
use schemars::JsonSchema;
use serde::Deserialize;

pub use services::Services;
pub use systemctl::Systemctl;

use crate::tools::services::allowed::AllowedServices;
use crate::tools::services::unit_name::ServiceName;

pub struct ServiceStatusTool<S> {
    services: Arc<S>,
    allowed: AllowedServices,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceStatusInput {
    #[schemars(description = "The unit name, such as nginx or nginx.service.")]
    service: ServiceName,
}

#[async_trait::async_trait]
impl<S: Services> Tool for ServiceStatusTool<S> {
    type Input = ServiceStatusInput;

    const NAME: &'static str = "service_status";

    fn description(&self) -> String {
        self.allowed.describe(
            "Show the state of one systemd unit: whether it is running, failed or stopped and \
             since when, how its main process last ended, how often it restarted, and its memory, \
             CPU time and tasks.",
        )
    }

    async fn run(&self, input: ServiceStatusInput) -> anyhow::Result<String> {
        self.allowed.check(&input.service)?;
        let services = Arc::clone(&self.services);
        tokio::task::spawn_blocking(move || services.status(input.service))
            .await
            .context("reading the status was interrupted")?
    }
}

impl<S: Services> ServiceStatusTool<S> {
    pub fn new(services: S, allowed: AllowedServices) -> Self {
        Self {
            services: Arc::new(services),
            allowed,
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use runner::tools::AnyTool;
    use serde_json::{Value, json};
    use services::ServicesSpy;

    use super::*;

    fn tool() -> (ServiceStatusTool<ServicesSpy>, ServicesSpy) {
        tool_for(AllowedServices::All)
    }

    fn tool_for(allowed: AllowedServices) -> (ServiceStatusTool<ServicesSpy>, ServicesSpy) {
        let services = ServicesSpy::default();
        services.status.returns.set_fn(|_| Ok("active".into()));
        (ServiceStatusTool::new(services.clone(), allowed), services)
    }

    fn only_web() -> AllowedServices {
        AllowedServices::Only(vec!["web.service".into()])
    }

    async fn error_for(input: Value) -> String {
        let (tool, services) = tool();
        let error = tool.call(&input).await.unwrap_err().to_string();
        assert!(services.status.arguments.is_empty());
        error
    }

    #[test]
    fn the_spec_names_the_tool_and_requires_the_service() {
        let spec = tool().0.spec();
        assert_eq!(spec.name, "service_status");
        assert_eq!(
            spec.input_schema,
            json!({
                "type": "object",
                "properties": {"service": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 256,
                    "description": "The unit name, such as nginx or nginx.service.",
                }},
                "required": ["service"],
                "additionalProperties": false,
            })
        );
    }

    #[tokio::test]
    async fn asks_for_the_named_service() {
        let (tool, services) = tool();
        tool.call(&json!({"service": "web"})).await.unwrap();
        assert_eq!(services.status.arguments, [ServiceName::from("web")]);
    }

    #[test]
    fn the_description_names_the_allowed_services() {
        let description = tool_for(only_web()).0.description();
        assert!(description.starts_with("Show the state"), "{description}");
        assert!(
            description.ends_with(" Allowed services: web.service."),
            "{description}"
        );
    }

    #[tokio::test]
    async fn asks_for_an_allowed_service() {
        let (tool, services) = tool_for(only_web());
        tool.call(&json!({"service": "web.service"})).await.unwrap();
        assert_eq!(
            services.status.arguments,
            [ServiceName::from("web.service")]
        );
    }

    #[tokio::test]
    async fn refuses_a_service_that_is_not_allowed() {
        let (tool, services) = tool_for(only_web());
        let error = tool.call(&json!({"service": "sshd"})).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "sshd is not a service the agent may look at; it may look at only web.service"
        );
        assert!(services.status.arguments.is_empty());
    }

    #[tokio::test]
    async fn returns_what_the_services_give() {
        let (tool, _) = tool();
        let output = tool.call(&json!({"service": "web"})).await;
        assert_eq!(output.unwrap(), "active");
    }

    #[tokio::test]
    async fn service_errors_are_returned() {
        let (tool, services) = tool();
        services
            .status
            .returns
            .set_fn(|_| Err(anyhow!("no systemd")));
        let error = tool.call(&json!({"service": "web"})).await;
        assert_eq!(error.unwrap_err().to_string(), "no systemd");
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
    async fn service_names_that_look_like_options_are_rejected() {
        assert_eq!(
            error_for(json!({"service": "--root=/"})).await,
            "invalid input: the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[tokio::test]
    async fn unknown_fields_are_rejected() {
        let error = error_for(json!({"service": "web", "user": "root"})).await;
        assert_eq!(
            error,
            "invalid input: unknown field `user`, expected `service`"
        );
    }
}
