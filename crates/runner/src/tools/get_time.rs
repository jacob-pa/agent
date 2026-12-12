use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use anyhow::anyhow;

use super::Tool;
use super::input::NoToolConfig;
use crate::calendar::{format_utc, weekday};
use crate::platform::wall_clock::{TimeReading, WallClock};

pub struct GetTimeTool {
    clock: &'static dyn WallClock,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for GetTimeTool {
    type Input = NoToolConfig;

    const NAME: &'static str = "get_time";

    fn description(&self) -> String {
        "Tell the current date and time in UTC, the day of the week, and where the time comes \
         from. Answers at once."
            .into()
    }

    async fn run(&self, _input: NoToolConfig) -> anyhow::Result<String> {
        match self.clock.read() {
            TimeReading::Known {
                unix_seconds,
                source,
            } => Ok(describe(unix_seconds, &source)),
            TimeReading::Unknown(why) => Err(anyhow!("the time is not known yet: {why}")),
        }
    }
}

impl GetTimeTool {
    pub fn new(clock: &'static dyn WallClock) -> Self {
        Self { clock }
    }
}

pub fn describe(unix_seconds: u64, source: &str) -> String {
    format!(
        "{}, a {} (UTC, from {source})",
        format_utc(unix_seconds),
        weekday(unix_seconds)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::platform::wall_clock::WallClockSpy;
    use crate::tools::AnyTool;

    fn tool_reading(reading: TimeReading) -> GetTimeTool {
        let clock = WallClockSpy::default();
        clock.read.returns.set([reading]);
        GetTimeTool::new(crate::leak(clock))
    }

    #[test]
    fn is_named_get_time_and_takes_no_input() {
        let spec = tool_reading(TimeReading::Unknown(String::new())).spec();
        assert_eq!(spec.name, "get_time");
        assert_eq!(spec.input_schema["properties"], json!({}));
    }

    #[tokio::test]
    async fn a_known_time_is_given_in_utc_with_its_weekday_and_source() {
        let tool = tool_reading(TimeReading::Known {
            unix_seconds: 1_796_972_400,
            source: "the system clock".into(),
        });
        assert_eq!(
            tool.call(&json!({})).await.unwrap(),
            "2026-12-11T07:00:00Z, a Friday (UTC, from the system clock)"
        );
    }

    #[tokio::test]
    async fn an_unknown_time_fails_saying_why() {
        let tool = tool_reading(TimeReading::Unknown("syncing is in progress".into()));
        assert_eq!(
            tool.call(&json!({})).await.unwrap_err().to_string(),
            "the time is not known yet: syncing is in progress"
        );
    }
}
