//! The `[tools.time]` kit: `get_time`, from the system clock. It takes no settings.

use runner::tools::get_time::GetTimeTool;
use serde::Deserialize;

use crate::platform::wall_clock::SystemClock;
use crate::tools::{Deps, ToolKit, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeKit {}

impl ToolKit for TimeKit {
    const NAME: &'static str = "time";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        Ok(vec![Box::new(GetTimeTool::new(&SystemClock))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{deps, names, section};

    #[tokio::test]
    async fn gives_get_time() {
        let kit: TimeKit = section("").try_into().unwrap();
        assert_eq!(names(&kit.build(&deps().await).unwrap()), ["get_time"]);
    }

    #[test]
    fn takes_no_settings() {
        assert!(section("zone = \"UTC\"").try_into::<TimeKit>().is_err());
    }
}
