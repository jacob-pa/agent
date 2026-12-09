use std::io::ErrorKind;
use std::process::{Command, Output, Stdio};

use anyhow::{anyhow, bail};

use super::render::{PROPERTIES, render};
use super::services::Services;
use crate::tools::unit_name::check_service_name;

pub struct Systemctl {
    program: String,
    leading_arguments: Vec<String>,
}

impl Services for Systemctl {
    fn status(&self, service: String) -> anyhow::Result<String> {
        check_service_name(&service)?;
        let output = self.show(&service)?;
        check_exit(&output)?;
        Ok(render(&service, &String::from_utf8_lossy(&output.stdout)))
    }
}

impl Systemctl {
    pub fn new() -> Self {
        Self {
            program: "systemctl".into(),
            leading_arguments: Vec::new(),
        }
    }

    fn show(&self, service: &str) -> anyhow::Result<Output> {
        Command::new(&self.program)
            .args(&self.leading_arguments)
            .args(arguments(service))
            .stdin(Stdio::null())
            .output()
            .map_err(describe_spawn_failure)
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

fn describe_spawn_failure(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::NotFound => anyhow!("systemctl is not available on this system"),
        _ => anyhow!("cannot run systemctl: {error}"),
    }
}

fn check_exit(output: &Output) -> anyhow::Result<()> {
    if output.status.success() {
        return Ok(());
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    match errors.trim() {
        "" => bail!("systemctl failed: {}", output.status),
        errors => bail!("systemctl failed: {errors}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(script: &str) -> Systemctl {
        Systemctl {
            program: "sh".into(),
            leading_arguments: vec!["-c".into(), script.into(), "systemctl".into()],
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
    fn silent_failures_report_the_exit_status() {
        let error = fake("exit 3").status("web".into()).unwrap_err();
        assert_eq!(error.to_string(), "systemctl failed: exit status: 3");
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
            program: "/nonexistent/systemctl".into(),
            leading_arguments: Vec::new(),
        };
        let error = systemctl.status("web".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "systemctl is not available on this system"
        );
    }

    #[test]
    fn other_spawn_failures_are_described() {
        let error = describe_spawn_failure(std::io::Error::other("boom"));
        assert_eq!(error.to_string(), "cannot run systemctl: boom");
    }
}
