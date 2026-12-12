//! The `shutdown` tool. Both kinds only record the shutdown in the hub; the agent loop ends the
//! turn and the platform acts on the `Ending` that `Agent::run` returns.

use alloc::boxed::Box;
use alloc::string::{String, ToString};

use schemars::JsonSchema;
use serde::Deserialize;

use super::Tool;
use super::input::{NoToolConfig, WholeNumber};
use crate::hub::Hub;
use crate::shutdown::Shutdown;

pub const MAX_RESTART_AFTER_SECONDS: u64 = 30 * 24 * 60 * 60;

const STOPS_AT_ONCE: &str = "It stops as soon as this returns, so your turn ends there: say \
                             anything you need to before calling it. Messages still waiting are \
                             dropped.";

pub struct ShutdownTool {
    hub: &'static Hub,
}

pub struct RestartableShutdownTool {
    hub: &'static Hub,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RestartableShutdownToolConfig {
    #[schemars(
        description = "Restart after sleeping this many seconds; 0 restarts at once. Leave it out to stay off."
    )]
    restart_after_seconds: Option<WholeNumber<0, MAX_RESTART_AFTER_SECONDS>>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for ShutdownTool {
    type Input = NoToolConfig;

    const NAME: &'static str = "shutdown";

    fn description(&self) -> String {
        alloc::format!(
            "Stop this agent's runner. {STOPS_AT_ONCE} Nothing restarts the runner unless \
             something outside it does."
        )
    }

    async fn run(&self, _: NoToolConfig) -> anyhow::Result<String> {
        Ok(shut_down(self.hub, Shutdown::Stop).await)
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for RestartableShutdownTool {
    type Input = RestartableShutdownToolConfig;

    const NAME: &'static str = "shutdown";

    fn description(&self) -> String {
        alloc::format!(
            "Shut this device down, or restart it, optionally after sleeping. {STOPS_AT_ONCE} \
             Without restart_after_seconds the device sleeps until it is power-cycled or reset. \
             On a restart it starts afresh, as if just powered on."
        )
    }

    async fn run(&self, input: RestartableShutdownToolConfig) -> anyhow::Result<String> {
        Ok(shut_down(self.hub, requested(input)).await)
    }
}

impl ShutdownTool {
    pub fn new(hub: &'static Hub) -> Self {
        Self { hub }
    }
}

impl RestartableShutdownTool {
    pub fn new(hub: &'static Hub) -> Self {
        Self { hub }
    }
}

fn requested(input: RestartableShutdownToolConfig) -> Shutdown {
    match input.restart_after_seconds {
        None => Shutdown::Stop,
        Some(seconds) => Shutdown::Restart {
            after_seconds: seconds.get() as u32,
        },
    }
}

async fn shut_down(hub: &Hub, shutdown: Shutdown) -> String {
    log::info!("the agent asked to shut down: {shutdown}");
    hub.lock().await.shut_down(shutdown);
    shutdown.to_string()
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use serde_json::{Value, json};
    use ui_protocol::ServerMsg;

    use super::*;
    use crate::hub::{Work, drain, test_hub};
    use crate::shutdown::Ending;
    use crate::tools::AnyTool;

    async fn shut_down_with<T: AnyTool>(
        tool: fn(&'static Hub) -> T,
        input: Value,
    ) -> (anyhow::Result<String>, Work, Vec<ServerMsg>) {
        let (hub, _store) = test_hub(Vec::new());
        let mut events = hub.lock().await.connect_client().events;
        let output = tool(hub).call(&input).await;
        let work = hub.next_work().await;
        (output, work, drain(&mut events))
    }

    fn stopped(shutdown: Shutdown) -> Work {
        Work::Stop(Ending::Shutdown(shutdown))
    }

    #[tokio::test]
    async fn stopping_shuts_the_runner_down_and_tells_the_clients() {
        let (output, work, events) = shut_down_with(ShutdownTool::new, json!({})).await;
        assert_eq!(output.unwrap(), "Shutting down.");
        assert_eq!(work, stopped(Shutdown::Stop));
        let notice = ServerMsg::Notice {
            text: "Shutting down.".into(),
        };
        assert_eq!(events, [notice]);
    }

    #[tokio::test]
    async fn a_runner_that_cannot_restart_refuses_a_restart_time() {
        let (hub, _store) = test_hub(Vec::new());
        let input = json!({"restart_after_seconds": 5});
        let error = ShutdownTool::new(hub).call(&input).await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("invalid input: unknown field")
        );
        assert!(!hub.lock().await.is_shutting_down());
    }

    #[tokio::test]
    async fn a_restartable_runner_stops_when_no_restart_is_asked_for() {
        let (_, work, _) = shut_down_with(RestartableShutdownTool::new, json!({})).await;
        assert_eq!(work, stopped(Shutdown::Stop));
    }

    #[tokio::test]
    async fn a_null_restart_time_means_no_restart() {
        let input = json!({"restart_after_seconds": null});
        let (_, work, _) = shut_down_with(RestartableShutdownTool::new, input).await;
        assert_eq!(work, stopped(Shutdown::Stop));
    }

    #[tokio::test]
    async fn restarts_after_the_given_seconds() {
        let input = json!({"restart_after_seconds": 90});
        let (output, work, _) = shut_down_with(RestartableShutdownTool::new, input).await;
        assert_eq!(output.unwrap(), "Sleeping for 90 seconds, then restarting.");
        assert_eq!(work, stopped(Shutdown::Restart { after_seconds: 90 }));
    }

    #[tokio::test]
    async fn restarts_after_the_longest_sleep_allowed() {
        let input = json!({"restart_after_seconds": MAX_RESTART_AFTER_SECONDS});
        let (_, work, _) = shut_down_with(RestartableShutdownTool::new, input).await;
        let after_seconds = MAX_RESTART_AFTER_SECONDS as u32;
        assert_eq!(work, stopped(Shutdown::Restart { after_seconds }));
    }

    async fn refused(seconds: Value) -> String {
        let (hub, _store) = test_hub(Vec::new());
        let input = json!({"restart_after_seconds": seconds});
        let tool = RestartableShutdownTool::new(hub);
        let error = tool.call(&input).await.unwrap_err();
        assert!(!hub.lock().await.is_shutting_down());
        error.to_string()
    }

    #[tokio::test]
    async fn refuses_a_sleep_longer_than_allowed() {
        assert_eq!(
            refused(json!(MAX_RESTART_AFTER_SECONDS + 1)).await,
            "invalid input: expected a whole number from 0 to 2592000, got 2592001"
        );
    }

    #[tokio::test]
    async fn refuses_a_negative_fractional_or_textual_sleep() {
        for seconds in [json!(-1), json!(1.5), json!("10")] {
            assert!(
                refused(seconds)
                    .await
                    .starts_with("invalid input: invalid ")
            );
        }
    }

    #[tokio::test]
    async fn logs_the_shutdown() {
        crate::test_log::capture();
        let (hub, _store) = test_hub(Vec::new());
        ShutdownTool::new(hub).call(&json!({})).await.unwrap();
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
    fn the_restartable_spec_takes_a_bounded_optional_sleep() {
        let (hub, _store) = test_hub(Vec::new());
        let spec = RestartableShutdownTool::new(hub).spec();
        assert_eq!(spec.name, "shutdown");
        assert!(
            spec.description
                .starts_with("Shut this device down, or restart it")
        );
        let seconds = &spec.input_schema["properties"]["restart_after_seconds"];
        assert_eq!(seconds["minimum"], 0);
        assert_eq!(seconds["maximum"], 2_592_000);
        assert_eq!(spec.input_schema.get("required"), None);
    }
}
