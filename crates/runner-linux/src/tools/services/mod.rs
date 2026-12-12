//! The `[tools.services]` kit: `service_logs` and `service_status`, for the systemd services its
//! required `services` setting allows: `"all"`, or a list of unit names.

mod allowed;
mod logs;
pub(crate) mod program;
mod status;
pub(crate) mod unit_name;

use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};
use allowed::AllowedServices;
use logs::{Journalctl, ServiceLogsTool};
use status::{ServiceStatusTool, Systemctl};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicesKit {
    services: AllowedServices,
}

impl ToolKit for ServicesKit {
    const NAME: &'static str = "services";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        tracing::info!(
            "the agent may read the logs and status of {}",
            self.services.summary()
        );
        Ok(vec![
            Box::new(ServiceLogsTool::new(
                Journalctl::new(),
                self.services.clone(),
            )),
            Box::new(ServiceStatusTool::new(Systemctl::new(), self.services)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    async fn build(text: &str) -> (Tools, String) {
        let logs = Logs::capture();
        let kit: ServicesKit = section(text).try_into().unwrap();
        let tools = kit.build(&deps().await).unwrap();
        (tools, logs.text())
    }

    #[tokio::test]
    async fn all_gives_the_logs_and_status_tools_and_logs_that() {
        let (tools, logs) = build("services = \"all\"").await;
        assert_eq!(names(&tools), ["service_logs", "service_status"]);
        assert!(
            logs.contains("the logs and status of any service"),
            "{logs}"
        );
    }

    #[tokio::test]
    async fn a_list_limits_both_tools_and_is_logged() {
        let (tools, logs) = build("services = [\"nginx\"]").await;
        for tool in &tools {
            let description = tool.spec().description;
            assert!(
                description.ends_with("Allowed services: nginx.service."),
                "{description}"
            );
        }
        assert!(
            logs.contains("the logs and status of only nginx.service"),
            "{logs}"
        );
    }

    #[test]
    fn the_services_setting_is_required() {
        assert!(section("").try_into::<ServicesKit>().is_err());
    }
}
