//! The `wake_after` tool, offered on every platform, and the scheduling it shares with `wake_at`. Wake-ups live in memory only, so a restart
//! forgets them, and a runner told to detach waits for every wake-up it set before it stops.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::time::Duration;

use anyhow::anyhow;
use schemars::JsonSchema;
use serde::Deserialize;

use super::Tool;
use super::input::WholeNumber;
use crate::hub::Hub;
use crate::wake_ups::{MAX_PENDING, WakeUp};

pub const MAX_SECONDS: u64 = 24 * 60 * 60;

pub struct WakeAfterTool {
    hub: &'static Hub,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WakeAfterToolConfig {
    #[schemars(description = "How long from now to wake.")]
    seconds: WholeNumber<1, MAX_SECONDS>,
    #[schemars(description = "What to do on waking; it comes back to you in the message.")]
    note: String,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for WakeAfterTool {
    type Input = WakeAfterToolConfig;

    const NAME: &'static str = "wake_after";

    fn description(&self) -> String {
        format!(
            "Set a wake-up: after the given time you receive a message from \"{}\" carrying your \
             note, which starts a new turn if you are idle. Use it to check on something later, \
             then end your turn rather than waiting. Any message that arrives sooner wakes you \
             as usual, and the wake-up still comes later. At most {MAX_PENDING} may be set at once.",
            crate::wake_ups::SENDER
        )
    }

    async fn run(&self, input: WakeAfterToolConfig) -> anyhow::Result<String> {
        let seconds = input.seconds.get();
        schedule(self.hub, seconds, input.note).await?;
        Ok(format!(
            "You will be woken in {seconds} seconds with your note. End your turn if there is \
             nothing else to do; a message that arrives sooner wakes you too."
        ))
    }
}

impl WakeAfterTool {
    pub fn new(hub: &'static Hub) -> Self {
        Self { hub }
    }
}

pub async fn schedule(hub: &Hub, seconds: u64, note: String) -> anyhow::Result<()> {
    let wake_up = WakeUp {
        after: Duration::from_secs(seconds),
        note,
    };
    hub.schedule_wake_up(wake_up)
        .await
        .map_err(|_| anyhow!("{MAX_PENDING} wake-ups are already set; wait for one first"))
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use serde_json::{Value, json};

    use super::*;
    use crate::hub::test_hub;
    use crate::tools::AnyTool;

    fn tool() -> (WakeAfterTool, &'static Hub) {
        let (hub, _) = test_hub(vec![]);
        (WakeAfterTool::new(hub), hub)
    }

    async fn run(input: Value) -> anyhow::Result<String> {
        tool().0.call(&input).await
    }

    #[test]
    fn the_spec_names_the_tool_and_requires_seconds_and_a_note() {
        let spec = tool().0.spec();
        assert_eq!(spec.name, "wake_after");
        assert_eq!(spec.input_schema["required"], json!(["seconds", "note"]));
        assert_eq!(
            spec.input_schema["properties"]["seconds"]["maximum"],
            86_400
        );
        assert!(spec.description.contains("\"timer\""));
    }

    #[tokio::test]
    async fn a_wake_up_is_scheduled_with_the_time_and_note() {
        let (tool, hub) = tool();
        let output = tool
            .call(&json!({"seconds": 90, "note": "check the oven"}))
            .await
            .unwrap();
        assert!(output.starts_with("You will be woken in 90 seconds"));
        let scheduled = hub.next_wake_up_request().await;
        assert_eq!(scheduled.after, Duration::from_secs(90));
        assert_eq!(scheduled.note, "check the oven");
    }

    #[tokio::test]
    async fn the_longest_wake_up_is_a_day() {
        let input = json!({"seconds": MAX_SECONDS, "note": ""});
        assert!(run(input).await.is_ok());
    }

    #[tokio::test]
    async fn seconds_out_of_range_are_refused() {
        for seconds in [0, MAX_SECONDS + 1] {
            let error = run(json!({"seconds": seconds, "note": ""})).await;
            assert_eq!(
                error.unwrap_err().to_string(),
                format!("invalid input: expected a whole number from 1 to 86400, got {seconds}")
            );
        }
    }

    #[tokio::test]
    async fn seconds_that_are_not_a_whole_number_are_refused() {
        for seconds in [json!(1.5), json!(-1), json!("10"), Value::Null] {
            let error = run(json!({"seconds": seconds, "note": ""})).await;
            assert!(
                error
                    .unwrap_err()
                    .to_string()
                    .starts_with("invalid input: invalid ")
            );
        }
    }

    #[tokio::test]
    async fn a_missing_note_is_refused() {
        let error = run(json!({"seconds": 5})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "invalid input: missing field `note`"
        );
    }

    #[tokio::test]
    async fn too_many_wake_ups_are_refused_with_the_limit() {
        let (tool, _) = tool();
        let input = json!({"seconds": 5, "note": ""});
        for _ in 0..MAX_PENDING {
            tool.call(&input).await.unwrap();
        }
        let error = tool.call(&input).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "8 wake-ups are already set; wait for one first"
        );
    }
}
