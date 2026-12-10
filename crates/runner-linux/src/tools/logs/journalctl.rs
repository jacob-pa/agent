use std::io::{BufReader, ErrorKind, Read};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;

use anyhow::{Context, anyhow, bail};

use super::journal::{Journal, LogEnd, LogRequest};
use super::render::render;
use crate::tools::lines::{Page, collect_lines};
use crate::tools::unit_name::check_service_name;

const MAX_ERROR_BYTES: u64 = 4096;

pub struct Journalctl {
    program: String,
    leading_arguments: Vec<String>,
}

impl Journal for Journalctl {
    fn read(&self, request: LogRequest) -> anyhow::Result<String> {
        check_service_name(&request.service)?;
        let mut running = Running(self.spawn(&request)?);
        let errors = collect_errors(running.0.stderr.take());
        let page = read_page(&mut running.0, request.limit)?;
        if !page.more {
            check_exit(running.0.wait()?, errors)?;
        }
        Ok(render(&request, &page))
    }
}

impl Journalctl {
    pub fn new() -> Self {
        Self {
            program: "journalctl".into(),
            leading_arguments: Vec::new(),
        }
    }

    fn spawn(&self, request: &LogRequest) -> anyhow::Result<Child> {
        Command::new(&self.program)
            .args(&self.leading_arguments)
            .args(arguments(request))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(describe_spawn_failure)
    }
}

// Stops journalctl once enough lines are read, rather than reading the whole journal.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn arguments(request: &LogRequest) -> Vec<String> {
    let mut arguments = vec![
        "--no-pager".to_owned(),
        "--quiet".to_owned(),
        "--output=short-iso".to_owned(),
        format!("--unit={}", request.service),
    ];
    if request.from == LogEnd::End {
        arguments.push("--reverse".to_owned());
    }
    arguments
}

fn describe_spawn_failure(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::NotFound => anyhow!("journalctl is not available on this system"),
        _ => anyhow!("cannot run journalctl: {error}"),
    }
}

// Read on its own thread so a chatty stderr cannot fill its pipe and stall journalctl.
fn collect_errors(stderr: Option<ChildStderr>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let Some(mut stderr) = stderr else {
            return String::new();
        };
        let mut errors = Vec::new();
        let _ = stderr
            .by_ref()
            .take(MAX_ERROR_BYTES)
            .read_to_end(&mut errors);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        String::from_utf8_lossy(&errors).trim().to_owned()
    })
}

fn read_page(child: &mut Child, limit: usize) -> anyhow::Result<Page> {
    let stdout = child.stdout.take().context("journalctl has no output")?;
    collect_lines(&mut BufReader::new(stdout), limit).context("reading the logs")
}

fn check_exit(status: ExitStatus, errors: JoinHandle<String>) -> anyhow::Result<()> {
    if status.success() {
        return Ok(());
    }
    let errors = errors.join().unwrap_or_default();
    match errors.is_empty() {
        true => bail!("journalctl failed: {status}"),
        false => bail!("journalctl failed: {errors}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn request(service: &str, from: LogEnd, limit: usize) -> LogRequest {
        LogRequest {
            service: service.into(),
            from,
            limit,
        }
    }

    fn fake(script: &str) -> Journalctl {
        Journalctl {
            program: "sh".into(),
            leading_arguments: vec!["-c".into(), script.into(), "journalctl".into()],
        }
    }

    #[test]
    fn reads_from_the_start_in_order() {
        let journal = fake("printf 'a\\nb\\n'");
        let output = journal.read(request("web", LogEnd::Start, 5)).unwrap();
        assert_eq!(output, "a\nb\n");
    }

    #[test]
    fn reads_from_the_end_in_time_order() {
        let journal = fake("printf 'new\\nold\\n'");
        let output = journal.read(request("web", LogEnd::End, 5)).unwrap();
        assert_eq!(output, "old\nnew\n");
    }

    #[test]
    fn passes_the_service_and_options() {
        let journal = fake("printf '%s\\n' \"$@\"");
        let output = journal.read(request("web", LogEnd::Start, 10)).unwrap();
        assert_eq!(
            output,
            "--no-pager\n--quiet\n--output=short-iso\n--unit=web\n"
        );
    }

    #[test]
    fn reading_from_the_end_reverses_the_journal() {
        assert!(arguments(&request("web", LogEnd::End, 1)).contains(&"--reverse".to_owned()));
    }

    #[test]
    fn reading_from_the_start_does_not_reverse() {
        assert!(!arguments(&request("web", LogEnd::Start, 1)).contains(&"--reverse".to_owned()));
    }

    #[test]
    fn stops_at_the_limit_without_waiting_for_the_rest() {
        let journal = fake("while :; do echo line; done");
        let started = Instant::now();
        let output = journal.read(request("web", LogEnd::Start, 2)).unwrap();
        assert_eq!(output, "line\nline\n(later entries are not shown)\n");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn no_stderr_means_no_errors() {
        assert_eq!(collect_errors(None).join().unwrap(), "");
    }

    #[test]
    fn no_output_says_so() {
        let output = fake("true").read(request("web", LogEnd::End, 5)).unwrap();
        assert_eq!(output, "(no log entries for web that this runner can see)");
    }

    #[test]
    fn failures_report_what_journalctl_said() {
        let journal = fake("echo 'bad option' >&2; exit 1");
        let error = journal.read(request("web", LogEnd::End, 5)).unwrap_err();
        assert_eq!(error.to_string(), "journalctl failed: bad option");
    }

    #[test]
    fn silent_failures_report_the_exit_status() {
        let error = fake("exit 3")
            .read(request("web", LogEnd::End, 5))
            .unwrap_err();
        assert_eq!(error.to_string(), "journalctl failed: exit status: 3");
    }

    #[test]
    fn a_missing_journalctl_is_reported() {
        let journal = Journalctl {
            program: "/nonexistent/journalctl".into(),
            leading_arguments: Vec::new(),
        };
        let error = journal.read(request("web", LogEnd::End, 5)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "journalctl is not available on this system"
        );
    }

    #[test]
    fn bad_service_names_are_refused_before_running() {
        let journal = fake("echo should not run");
        let error = journal
            .read(request("--file=x", LogEnd::End, 5))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[test]
    fn other_spawn_failures_are_described() {
        let error = describe_spawn_failure(std::io::Error::other("boom"));
        assert_eq!(error.to_string(), "cannot run journalctl: boom");
    }
}
