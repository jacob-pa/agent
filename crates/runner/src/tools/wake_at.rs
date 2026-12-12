//! The `wake_at` tool: a `wake_after` given as a time of day, for platforms that know the time.
//! The wake-up is still kept as a delay from now, so a clock set later does not move it.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use anyhow::anyhow;
use schemars::JsonSchema;
use serde::Deserialize;

use super::Tool;
use super::wake_after::{MAX_SECONDS, schedule};
use crate::calendar::{format_utc, parse_rfc3339};
use crate::hub::Hub;
use crate::platform::wall_clock::{TimeReading, WallClock};
use crate::wake_ups::MAX_PENDING;

pub struct WakeAtTool {
    hub: &'static Hub,
    clock: &'static dyn WallClock,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WakeAtToolConfig {
    #[schemars(
        description = "When to wake, as an RFC 3339 time: 2026-12-11T07:00:00Z in UTC, or \
                       2026-12-11T08:00:00+01:00 with the offset of a local time."
    )]
    time: String,
    #[schemars(description = "What to do on waking; it comes back to you in the message.")]
    note: String,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for WakeAtTool {
    type Input = WakeAtToolConfig;

    const NAME: &'static str = "wake_at";

    fn description(&self) -> String {
        format!(
            "Set a wake-up at a given time, at most a day from now: then you receive a message \
             from \"{}\" carrying your note, which starts a new turn if you are idle. The runner \
             knows no time zones, so give local times with their offset from UTC. Any message \
             that arrives sooner wakes you as usual. At most {MAX_PENDING} wake-ups, counting \
             those of wake_after, may be set at once.",
            crate::wake_ups::SENDER
        )
    }

    async fn run(&self, input: WakeAtToolConfig) -> anyhow::Result<String> {
        let target = parse_rfc3339(&input.time).map_err(|error| anyhow!(error))?;
        let now = self.now()?;
        let seconds = seconds_until(now, target)?;
        schedule(self.hub, seconds, input.note).await?;
        Ok(format!(
            "You will be woken at {}, in {seconds} seconds, with your note. End your turn if \
             there is nothing else to do; a message that arrives sooner wakes you too.",
            format_utc(target)
        ))
    }
}

impl WakeAtTool {
    pub fn new(hub: &'static Hub, clock: &'static dyn WallClock) -> Self {
        Self { hub, clock }
    }

    fn now(&self) -> anyhow::Result<u64> {
        match self.clock.read() {
            TimeReading::Known { unix_seconds, .. } => Ok(unix_seconds),
            TimeReading::Unknown(why) => Err(anyhow!("the time is not known yet: {why}")),
        }
    }
}

fn seconds_until(now: u64, target: u64) -> anyhow::Result<u64> {
    let seconds = target.saturating_sub(now);
    if seconds == 0 {
        return Err(anyhow!(
            "{} is not in the future; it is now {}",
            format_utc(target),
            format_utc(now)
        ));
    }
    if seconds > MAX_SECONDS {
        return Err(anyhow!(
            "{} is more than a day away; it is now {}",
            format_utc(target),
            format_utc(now)
        ));
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::hub::test_hub;
    use crate::platform::wall_clock::WallClockSpy;
    use crate::tools::AnyTool;

    const NOW: u64 = 1_796_972_400;

    fn clock_reading(reading: TimeReading) -> &'static WallClockSpy {
        let clock = WallClockSpy::default();
        clock.read.returns.set_fn(move |_| reading.clone());
        crate::leak(clock)
    }

    fn known_at(unix_seconds: u64) -> &'static WallClockSpy {
        clock_reading(TimeReading::Known {
            unix_seconds,
            source: "a test".into(),
        })
    }

    fn tool() -> (WakeAtTool, &'static Hub) {
        let (hub, _) = test_hub(vec![]);
        (WakeAtTool::new(hub, known_at(NOW)), hub)
    }

    async fn run(input: Value) -> anyhow::Result<String> {
        tool().0.call(&input).await
    }

    fn at(time: &str) -> Value {
        json!({"time": time, "note": "stretch"})
    }

    #[test]
    fn the_spec_names_the_tool_and_requires_a_time_and_a_note() {
        let spec = tool().0.spec();
        assert_eq!(spec.name, "wake_at");
        assert_eq!(spec.input_schema["required"], json!(["time", "note"]));
        assert!(spec.description.contains("\"timer\""));
        assert!(spec.description.contains("offset from UTC"));
    }

    #[tokio::test]
    async fn a_wake_up_is_scheduled_for_the_time_left_until_then() {
        let (tool, hub) = tool();
        let output = tool.call(&at("2026-12-11T08:30:00+01:00")).await.unwrap();
        assert!(
            output.starts_with("You will be woken at 2026-12-11T07:30:00Z, in 1800 seconds"),
            "{output}"
        );
        let scheduled = hub.next_wake_up_request().await;
        assert_eq!(scheduled.after, Duration::from_secs(1800));
        assert_eq!(scheduled.note, "stretch");
    }

    #[tokio::test]
    async fn the_latest_wake_up_is_a_day_away() {
        assert!(run(at("2026-12-12T07:00:00Z")).await.is_ok());
        let error = run(at("2026-12-12T07:00:01Z")).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "2026-12-12T07:00:01Z is more than a day away; it is now 2026-12-11T07:00:00Z"
        );
    }

    #[tokio::test]
    async fn a_time_that_is_not_in_the_future_is_refused() {
        for time in ["2026-12-11T07:00:00Z", "2026-12-11T06:00:00Z"] {
            let error = run(at(time)).await.unwrap_err().to_string();
            assert!(error.ends_with("is not in the future; it is now 2026-12-11T07:00:00Z"));
        }
        assert!(run(at("2026-12-11T07:00:01Z")).await.is_ok());
    }

    #[tokio::test]
    async fn a_malformed_time_is_refused_with_the_expected_form() {
        let error = run(at("7am")).await.unwrap_err().to_string();
        assert!(error.starts_with("expected an RFC 3339 time"), "{error}");
    }

    #[tokio::test]
    async fn an_unknown_time_is_refused_saying_why() {
        let (hub, _) = test_hub(vec![]);
        let clock = clock_reading(TimeReading::Unknown("syncing is in progress".into()));
        let error = WakeAtTool::new(hub, clock)
            .call(&at("2026-12-11T08:00:00Z"))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the time is not known yet: syncing is in progress"
        );
        assert!(!hub.lock().await.has_pending_wake_ups());
    }

    #[tokio::test]
    async fn wake_ups_share_the_limit_with_wake_after() {
        let (tool, _) = tool();
        for _ in 0..MAX_PENDING {
            tool.call(&at("2026-12-11T08:00:00Z")).await.unwrap();
        }
        let error = tool.call(&at("2026-12-11T08:00:00Z")).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "8 wake-ups are already set; wait for one first"
        );
    }
}
