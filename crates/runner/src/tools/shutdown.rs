use alloc::boxed::Box;
use alloc::string::{String, ToString};

use anyhow::anyhow;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::shutdown::Shutdown;
use crate::tools::Tool;
use llm::conversation::ToolSpec;

pub const SHUTDOWN: &str = "shutdown";
const RESTART_AFTER_SECONDS: &str = "restart_after_seconds";
pub const MAX_RESTART_AFTER_SECONDS: u32 = 30 * 24 * 60 * 60;

pub struct ShutdownTool {
    hub: &'static Hub,
    restarts: bool,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for ShutdownTool {
    fn spec(&self) -> ToolSpec {
        if self.restarts {
            restarting_spec()
        } else {
            stopping_spec()
        }
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let shutdown = self.requested(input)?;
        log::info!("the agent asked to shut down: {shutdown}");
        self.hub.lock().await.shut_down(shutdown);
        Ok(shutdown.to_string())
    }
}

impl ShutdownTool {
    pub fn new(hub: &'static Hub) -> Self {
        Self {
            hub,
            restarts: false,
        }
    }

    pub fn with_restart(hub: &'static Hub) -> Self {
        Self {
            hub,
            restarts: true,
        }
    }

    fn requested(&self, input: &Value) -> anyhow::Result<Shutdown> {
        match input.get(RESTART_AFTER_SECONDS) {
            Some(seconds) if self.restarts && !seconds.is_null() => restart(seconds),
            _ => Ok(Shutdown::Stop),
        }
    }
}

fn restart(seconds: &Value) -> anyhow::Result<Shutdown> {
    let after_seconds = seconds
        .as_u64()
        .and_then(|seconds| u32::try_from(seconds).ok())
        .filter(|&seconds| seconds <= MAX_RESTART_AFTER_SECONDS)
        .ok_or_else(|| {
            anyhow!("{RESTART_AFTER_SECONDS} must be a whole number from 0 to {MAX_RESTART_AFTER_SECONDS}")
        })?;
    Ok(Shutdown::Restart { after_seconds })
}

fn stopping_spec() -> ToolSpec {
    ToolSpec {
        name: SHUTDOWN.into(),
        description: "Stop this agent's runner. It stops as soon as this returns, so your turn \
                      ends there: say anything you need to before calling it. Messages still \
                      waiting are dropped, and nothing restarts the runner unless something \
                      outside it does."
            .into(),
        input_schema: json!({"type": "object", "properties": {}}),
    }
}

fn restarting_spec() -> ToolSpec {
    ToolSpec {
        name: SHUTDOWN.into(),
        description: "Shut this device down, or restart it, optionally after sleeping. It stops \
                      as soon as this returns, so your turn ends there: say anything you need to \
                      before calling it. Messages still waiting are dropped. Without \
                      restart_after_seconds the device sleeps until it is power-cycled or reset. \
                      On a restart it starts afresh, as if just powered on."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                RESTART_AFTER_SECONDS: {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_RESTART_AFTER_SECONDS,
                    "description": "Restart after sleeping this many seconds; 0 restarts at once. Leave it out to stay off.",
                },
            },
        }),
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use ui_protocol::ServerMsg;

    use super::*;
    use crate::hub::{Work, drain, test_hub};
    use crate::shutdown::Ending;

    async fn shut_down_with(
        tool: impl Fn(&'static Hub) -> ShutdownTool,
        input: Value,
    ) -> (anyhow::Result<String>, Work, Vec<ServerMsg>) {
        let (hub, _store) = test_hub(Vec::new());
        let mut events = hub.lock().await.connect_client().events;
        let output = tool(hub).run(&input).await;
        let work = hub.next_work().await;
        (output, work, drain(&mut events))
    }

    fn stopped(shutdown: Shutdown) -> Work {
        Work::Stop(Ending::Shutdown(shutdown))
    }

    #[tokio::test]
    async fn stopping_shuts_the_runner_down_and_tells_the_clients() {
        let (output, shutdown, events) = shut_down_with(ShutdownTool::new, json!({})).await;
        assert_eq!(output.unwrap(), "Shutting down.");
        assert_eq!(shutdown, stopped(Shutdown::Stop));
        assert_eq!(
            events,
            [ServerMsg::Notice {
                text: "Shutting down.".into()
            }]
        );
    }

    #[tokio::test]
    async fn a_runner_that_cannot_restart_ignores_a_restart_request() {
        let (output, shutdown, _) =
            shut_down_with(ShutdownTool::new, json!({"restart_after_seconds": 5})).await;
        assert_eq!(output.unwrap(), "Shutting down.");
        assert_eq!(shutdown, stopped(Shutdown::Stop));
    }

    #[tokio::test]
    async fn a_restarting_runner_stops_when_no_restart_is_asked_for() {
        let (_, shutdown, _) = shut_down_with(ShutdownTool::with_restart, json!({})).await;
        assert_eq!(shutdown, stopped(Shutdown::Stop));
    }

    #[tokio::test]
    async fn a_null_restart_time_means_no_restart() {
        let input = json!({"restart_after_seconds": null});
        let (_, shutdown, _) = shut_down_with(ShutdownTool::with_restart, input).await;
        assert_eq!(shutdown, stopped(Shutdown::Stop));
    }

    #[tokio::test]
    async fn restarts_after_the_given_seconds() {
        let input = json!({"restart_after_seconds": 90});
        let (output, shutdown, _) = shut_down_with(ShutdownTool::with_restart, input).await;
        assert_eq!(output.unwrap(), "Sleeping for 90 seconds, then restarting.");
        assert_eq!(shutdown, stopped(Shutdown::Restart { after_seconds: 90 }));
    }

    #[tokio::test]
    async fn restarts_after_the_longest_sleep_allowed() {
        let input = json!({"restart_after_seconds": MAX_RESTART_AFTER_SECONDS});
        let (_, shutdown, _) = shut_down_with(ShutdownTool::with_restart, input).await;
        let after_seconds = MAX_RESTART_AFTER_SECONDS;
        assert_eq!(shutdown, stopped(Shutdown::Restart { after_seconds }));
    }

    async fn refused(seconds: Value) {
        let (hub, _store) = test_hub(Vec::new());
        let input = json!({"restart_after_seconds": seconds});
        let error = ShutdownTool::with_restart(hub)
            .run(&input)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "restart_after_seconds must be a whole number from 0 to 2592000"
        );
        assert!(!hub.lock().await.is_shutting_down());
    }

    #[tokio::test]
    async fn refuses_a_sleep_longer_than_allowed() {
        refused(json!(MAX_RESTART_AFTER_SECONDS + 1)).await;
    }

    #[tokio::test]
    async fn refuses_a_sleep_too_long_for_the_counter() {
        refused(json!(u64::from(u32::MAX) + 1)).await;
    }

    #[tokio::test]
    async fn refuses_a_negative_or_fractional_sleep() {
        refused(json!(-1)).await;
        refused(json!(1.5)).await;
        refused(json!("10")).await;
    }

    #[tokio::test]
    async fn logs_the_shutdown() {
        crate::test_log::capture();
        let (hub, _store) = test_hub(Vec::new());
        ShutdownTool::new(hub).run(&json!({})).await.unwrap();
        assert!(crate::test_log::logged(
            "INFO the agent asked to shut down: Shutting down."
        ));
    }

    #[test]
    fn the_stopping_spec_takes_no_input() {
        let (hub, _store) = test_hub(Vec::new());
        let spec = ShutdownTool::new(hub).spec();
        assert_eq!(spec.name, "shutdown");
        assert!(spec.description.starts_with("Stop this agent's runner."));
        assert_eq!(spec.input_schema["properties"], json!({}));
    }

    #[test]
    fn the_restarting_spec_takes_a_bounded_sleep() {
        let (hub, _store) = test_hub(Vec::new());
        let spec = ShutdownTool::with_restart(hub).spec();
        assert_eq!(spec.name, "shutdown");
        assert!(
            spec.description
                .starts_with("Shut this device down, or restart it")
        );
        let seconds = &spec.input_schema["properties"]["restart_after_seconds"];
        assert_eq!(seconds["minimum"], 0);
        assert_eq!(seconds["maximum"], 2_592_000);
    }
}
