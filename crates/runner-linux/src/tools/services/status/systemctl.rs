use std::process::Output;

use super::render::{PROPERTIES, render};
use super::services::Services;
use crate::tools::services::program::Program;
use crate::tools::services::unit_name::check_service_name;

pub struct Systemctl {
    program: Program,
}

impl Services for Systemctl {
    fn status(&self, service: String) -> anyhow::Result<String> {
        check_service_name(&service)?;
        let output = self.show(&service)?;
        let errors = String::from_utf8_lossy(&output.stderr);
        self.program.check_exit(output.status, &errors)?;
        Ok(render(&service, &String::from_utf8_lossy(&output.stdout)))
    }
}

impl Systemctl {
    pub fn new() -> Self {
        Self {
            program: Program::new("systemctl"),
        }
    }

    fn show(&self, service: &str) -> anyhow::Result<Output> {
        self.program
            .command()
            .args(arguments(service))
            .output()
            .map_err(|error| self.program.spawn_failure(error))
    }
}

fn arguments(service: &str) -> Vec<String> {
    vec![
        "show".to_owned(),
        "--no-pager".to_owned(),
        format!("--property={}", PROPERTIES.join(",")),
        "--".to_owned(),
        service.to_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(script: &str) -> Systemctl {
        Systemctl {
            program: Program::script("systemctl", script),
        }
    }

    #[test]
    fn renders_what_systemctl_shows() {
        let systemctl = fake("printf 'Id=web.service\\nActiveState=active\\n'");
        assert_eq!(
            systemctl.status("web".into()).unwrap(),
            "web.service\nState: active\n"
        );
    }

    #[test]
    fn asks_for_the_properties_of_the_service() {
        let systemctl = fake("printf 'Id=x\\nDescription=%s\\n' \"$*\"");
        let output = systemctl.status("web".into()).unwrap();
        let expected = format!("show --no-pager --property={} -- web", PROPERTIES.join(","));
        assert!(output.contains(&expected), "{output}");
    }

    #[test]
    fn failures_report_what_systemctl_said() {
        let systemctl = fake("echo 'no bus' >&2; exit 1");
        let error = systemctl.status("web".into()).unwrap_err();
        assert_eq!(error.to_string(), "systemctl failed: no bus");
    }

    #[test]
    fn bad_service_names_are_refused_before_running() {
        let systemctl = fake("touch should-not-run");
        let error = systemctl.status("--root=/".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[test]
    fn a_missing_systemctl_is_reported() {
        let systemctl = Systemctl {
            program: Program::at("systemctl", "/nonexistent/systemctl"),
        };
        let error = systemctl.status("web".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "systemctl is not available on this system"
        );
    }
}
