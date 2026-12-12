//! The `[tools.shutdown]` kit: `shutdown`, which stops the runner. It takes no settings, and
//! offers no restart, since that is the job of whatever supervises the process.

use runner::tools::shutdown::ShutdownTool;
use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownKit {}

impl ToolKit for ShutdownKit {
    const NAME: &'static str = "shutdown";

    fn build(self, deps: &Deps) -> anyhow::Result<Tools> {
        Ok(vec![Box::new(ShutdownTool::new(deps.hub))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{deps, names, section};

    #[tokio::test]
    async fn gives_shutdown() {
        let kit: ShutdownKit = section("").try_into().unwrap();
        assert_eq!(names(&kit.build(&deps().await).unwrap()), ["shutdown"]);
    }

    #[test]
    fn takes_no_settings() {
        assert!(section("restart = true").try_into::<ShutdownKit>().is_err());
    }
}
