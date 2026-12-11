use std::io::ErrorKind;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{anyhow, bail};

// A system program a tool runs. Its name stays in errors even when tests run a script instead.
pub struct Program {
    name: &'static str,
    command: String,
    leading_arguments: Vec<String>,
}

impl Program {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            command: name.into(),
            leading_arguments: Vec::new(),
        }
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.command);
        command.args(&self.leading_arguments).stdin(Stdio::null());
        command
    }

    pub fn spawn_failure(&self, error: std::io::Error) -> anyhow::Error {
        match error.kind() {
            ErrorKind::NotFound => anyhow!("{} is not available on this system", self.name),
            _ => anyhow!("cannot run {}: {error}", self.name),
        }
    }

    pub fn check_exit(&self, status: ExitStatus, errors: &str) -> anyhow::Result<()> {
        if status.success() {
            return Ok(());
        }
        match errors.trim() {
            "" => bail!("{} failed: {status}", self.name),
            errors => bail!("{} failed: {errors}", self.name),
        }
    }
}

#[cfg(test)]
impl Program {
    pub fn script(name: &'static str, script: &str) -> Self {
        Self {
            name,
            command: "sh".into(),
            leading_arguments: vec!["-c".into(), script.into(), name.into()],
        }
    }

    pub fn at(name: &'static str, command: &str) -> Self {
        Self {
            name,
            command: command.into(),
            leading_arguments: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit_of(script: &str) -> anyhow::Result<()> {
        let program = Program::script("tool", script);
        let output = program.command().output().unwrap();
        program.check_exit(output.status, &String::from_utf8_lossy(&output.stderr))
    }

    #[test]
    fn runs_the_command_with_its_leading_arguments() {
        let output = Program::script("tool", "echo \"$0 $1\"")
            .command()
            .arg("x")
            .output()
            .unwrap();
        assert_eq!(output.stdout, b"tool x\n");
    }

    #[test]
    fn success_is_fine() {
        assert!(exit_of("echo 'warning' >&2").is_ok());
    }

    #[test]
    fn failures_report_what_the_program_said() {
        let error = exit_of("echo ' no bus ' >&2; exit 1").unwrap_err();
        assert_eq!(error.to_string(), "tool failed: no bus");
    }

    #[test]
    fn silent_failures_report_the_exit_status() {
        let error = exit_of("exit 3").unwrap_err();
        assert_eq!(error.to_string(), "tool failed: exit status: 3");
    }

    #[test]
    fn a_missing_program_is_reported_by_name() {
        let program = Program::at("tool", "/nonexistent/tool");
        let error = program.spawn_failure(program.command().spawn().unwrap_err());
        assert_eq!(error.to_string(), "tool is not available on this system");
    }

    #[test]
    fn other_spawn_failures_are_described() {
        let error = Program::new("tool").spawn_failure(std::io::Error::other("boom"));
        assert_eq!(error.to_string(), "cannot run tool: boom");
    }
}
