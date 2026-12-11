//! The `[tools.services]` kit: `service_logs` and `service_status`, for any systemd service the
//! agent names. The section takes no settings.

mod logs;
pub(crate) mod program;
mod status;
pub(crate) mod unit_name;

use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};
use logs::{Journalctl, ServiceLogsTool};
use status::{ServiceStatusTool, Systemctl};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicesKit {}

impl ToolKit for ServicesKit {
    const NAME: &'static str = "services";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        tracing::info!("the agent may read the logs and status of any service");
        Ok(vec![
            Box::new(ServiceLogsTool::new(Journalctl::new())),
            Box::new(ServiceStatusTool::new(Systemctl::new())),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    #[tokio::test]
    async fn gives_the_logs_and_status_tools_and_logs_that() {
        let logs = Logs::capture();
        let kit: ServicesKit = section("").try_into().unwrap();
        let tools = kit.build(&deps().await).unwrap();
        assert_eq!(names(&tools), ["service_logs", "service_status"]);
        assert!(
            logs.text()
                .contains("the agent may read the logs and status of any service")
        );
    }
}
