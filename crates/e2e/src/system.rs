use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use llm::stub::{Call, Reply};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::http::header::ORIGIN;

use crate::net::{free_port, wait_for_port};

pub const API_KEY: &str = "e2e-key";
pub const MODEL: &str = "e2e-model";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(30);

pub enum Model {
    Stub(Vec<Reply>),
    Api { base_url: String },
}

pub struct System {
    binaries: Binaries,
    config: PathBuf,
    ports: Ports,
    runner: Child,
    _web: Child,
    dir: TempDir,
}

impl System {
    pub async fn start(model: Model) -> anyhow::Result<Self> {
        let binaries = Binaries::build().await?;
        let dir = tempfile::tempdir()?;
        build_web_page(&dir.path().join("dist")).await?;
        let ports = Ports::pick()?;
        let model_config = write_model_config(dir.path(), &model)?;
        let config = write_config(dir.path(), &model_config, &ports)?;
        let runner = spawn_runner(&binaries.runner, &config)?;
        wait_for_port(ports.runner).await?;
        let web = spawn_web(&binaries.ui_linux, &config)?;
        wait_for_port(ports.web).await?;
        Ok(Self {
            binaries,
            config,
            ports,
            runner,
            _web: web,
            dir,
        })
    }

    pub fn web_url(&self) -> String {
        format!("{}/", self.ports.web_origin())
    }

    pub fn web_origin(&self) -> String {
        self.ports.web_origin()
    }

    pub async fn runner_admits_origin(&self, origin: &str) -> anyhow::Result<bool> {
        let mut request = self.ports.runner_url().into_client_request()?;
        request.headers_mut().insert(ORIGIN, origin.parse()?);
        match tokio_tungstenite::connect_async(request).await {
            Ok(_) => Ok(true),
            Err(WsError::Http(response)) if response.status() == StatusCode::FORBIDDEN => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn chat(&self, typed_lines: &[&str]) -> anyhow::Result<String> {
        let mut chat = spawn_chat(&self.binaries.ui_linux, &self.config)?;
        let mut stdin = chat.stdin.take().context("chat stdin")?;
        stdin.write_all(typed_input(typed_lines).as_bytes()).await?;
        drop(stdin);
        let output = tokio::time::timeout(CLIENT_TIMEOUT, chat.wait_with_output())
            .await
            .context("the chat client did not exit")??;
        Ok(String::from_utf8(output.stdout)?)
    }

    pub async fn ask(&self, message: &str) -> anyhow::Result<(ExitStatus, String)> {
        ask(&self.binaries.ui_linux, &self.config, message).await
    }

    pub async fn send(&self, message: &str) -> anyhow::Result<ExitStatus> {
        let mut send = spawn_one_message(&self.binaries.ui_linux, &self.config, "send", message)?;
        Ok(tokio::time::timeout(CLIENT_TIMEOUT, send.wait())
            .await
            .context("the send client did not exit")??)
    }

    pub fn runner_is_running(&mut self) -> anyhow::Result<bool> {
        Ok(self.runner.try_wait()?.is_none())
    }

    pub async fn runner_exit(&mut self) -> anyhow::Result<ExitStatus> {
        Ok(tokio::time::timeout(CLIENT_TIMEOUT, self.runner.wait())
            .await
            .context("the runner did not exit")??)
    }

    pub fn stub_calls(&self) -> anyhow::Result<Vec<Call>> {
        recorded_stub_calls(self.dir.path())
    }

    pub fn saved_session(&self) -> anyhow::Result<String> {
        Ok(std::fs::read_to_string(
            self.dir.path().join("session.jsonl"),
        )?)
    }
}

pub async fn ask(
    ui_linux: &Path,
    config: &Path,
    message: &str,
) -> anyhow::Result<(ExitStatus, String)> {
    let ask = spawn_one_message(ui_linux, config, "ask", message)?;
    let output = tokio::time::timeout(CLIENT_TIMEOUT, ask.wait_with_output())
        .await
        .context("the ask client did not exit")??;
    Ok((output.status, String::from_utf8(output.stdout)?))
}

pub fn recorded_stub_calls(dir: &Path) -> anyhow::Result<Vec<Call>> {
    let record = std::fs::read_to_string(stub_files(dir).record)?;
    record
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

fn typed_input(lines: &[&str]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

pub struct Binaries {
    pub runner: PathBuf,
    pub executor: PathBuf,
    pub ui_linux: PathBuf,
}

impl Binaries {
    pub async fn build() -> anyhow::Result<Self> {
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args([
            "build",
            "-p",
            "runner-linux",
            "-p",
            "ui-linux",
            "--features",
            "runner-linux/stub",
            "--message-format=json",
        ]);
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        let messages = run_quietly(cargo.current_dir(workspace_root()), "cargo build").await?;
        Ok(Self {
            runner: built_executable(&messages, "runner")?,
            executor: built_executable(&messages, "executor")?,
            ui_linux: built_executable(&messages, "ui-linux")?,
        })
    }
}

fn built_executable(cargo_messages: &str, name: &str) -> anyhow::Result<PathBuf> {
    cargo_messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter(|message| message["target"]["name"] == name)
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .with_context(|| format!("cargo built no `{name}` executable"))
}

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub async fn build_web_page(dist: &Path) -> anyhow::Result<()> {
    let mut trunk = Command::new("trunk");
    trunk
        .arg("build")
        .arg("--dist")
        .arg(dist)
        .current_dir(workspace_root().join("crates/ui-web"));
    run_quietly(&mut trunk, "trunk build").await?;
    Ok(())
}

async fn run_quietly(command: &mut Command, name: &str) -> anyhow::Result<String> {
    let output = command
        .output()
        .await
        .with_context(|| format!("running {name}"))?;
    if !output.status.success() {
        bail!(
            "{name} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

pub struct Ports {
    pub runner: u16,
    pub web: u16,
    pub site: u16,
}

impl Ports {
    pub fn pick() -> anyhow::Result<Self> {
        Ok(Self {
            runner: free_port()?,
            web: free_port()?,
            site: free_port()?,
        })
    }

    pub fn runner_url(&self) -> String {
        format!("ws://127.0.0.1:{}/ws", self.runner)
    }

    pub fn web_origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.web)
    }
}

struct StubFiles {
    script: PathBuf,
    record: PathBuf,
}

fn stub_files(dir: &Path) -> StubFiles {
    StubFiles {
        script: dir.join("stub-script.json"),
        record: dir.join("stub-record.jsonl"),
    }
}

pub fn write_model_config(dir: &Path, model: &Model) -> anyhow::Result<String> {
    match model {
        Model::Stub(replies) => {
            let files = stub_files(dir);
            std::fs::write(&files.script, serde_json::to_string(replies)?)?;
            Ok(stub_config(&files))
        }
        Model::Api { base_url } => Ok(api_config(base_url)),
    }
}

fn stub_config(files: &StubFiles) -> String {
    format!(
        "[stub]\nscript = \"{}\"\nrecord = \"{}\"\n",
        files.script.display(),
        files.record.display()
    )
}

fn api_config(base_url: &str) -> String {
    format!("api_base = \"{base_url}\"\n")
}

fn write_config(dir: &Path, model_config: &str, ports: &Ports) -> anyhow::Result<PathBuf> {
    let path = dir.join("agent.toml");
    std::fs::write(&path, config_text(dir, model_config, ports))?;
    Ok(path)
}

pub fn config_text(dir: &Path, model_config: &str, ports: &Ports) -> String {
    format!(
        r#"
[agent]
model = "{MODEL}"
max_tokens = 1000
effort = "low"
fallbacks = false
system_prompt = "You are under test."
{model_config}

[runner]
listen = "127.0.0.1:{runner}"
session_file = "{session}"
allowed_origins = ["{web_origin}"]

[tools.shutdown]

[ui]
listen = "127.0.0.1:{web}"
runner_url = "{runner_url}"
static_dir = "{dist}"
"#,
        runner = ports.runner,
        web = ports.web,
        web_origin = ports.web_origin(),
        runner_url = ports.runner_url(),
        session = dir.join("session.jsonl").display(),
        dist = dir.join("dist").display(),
    )
}

pub fn spawn_runner(binary: &Path, config: &Path) -> anyhow::Result<Child> {
    spawn_service(runner_command(binary, config), "runner")
}

pub fn runner_command(binary: &Path, config: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .arg(config)
        .env("ANTHROPIC_API_KEY", API_KEY)
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env("RUST_LOG", "warn");
    command
}

fn spawn_web(binary: &Path, config: &Path) -> anyhow::Result<Child> {
    spawn_service(web_command(binary, config), "ui-linux web")
}

pub fn host_command(binary: &Path, config: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .arg("--config")
        .arg(config)
        .arg("host")
        .env("ANTHROPIC_API_KEY", API_KEY)
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env("RUST_LOG", "warn");
    command
}

pub fn web_command(binary: &Path, config: &Path) -> Command {
    let mut command = Command::new(binary);
    command.arg("--config").arg(config).arg("web");
    command
}

pub fn spawn_service(mut command: Command, name: &str) -> anyhow::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {name}"))
}

fn spawn_chat(binary: &Path, config: &Path) -> anyhow::Result<Child> {
    Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg("chat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting ui-linux chat")
}

fn spawn_one_message(
    binary: &Path,
    config: &Path,
    mode: &str,
    message: &str,
) -> anyhow::Result<Child> {
    Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg(mode)
        .arg(message)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting ui-linux {mode}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports() -> Ports {
        Ports {
            runner: 1111,
            web: 2222,
            site: 5555,
        }
    }

    #[test]
    fn typed_input_ends_every_line() {
        assert_eq!(typed_input(&["a", "b"]), "a\nb\n");
        assert_eq!(typed_input(&[]), "");
    }

    const CARGO_MESSAGES: &str = concat!(
        r#"{"reason":"compiler-artifact","target":{"name":"ui_protocol","kind":["lib"]},"executable":null}"#,
        "\n",
        r#"{"reason":"compiler-artifact","target":{"name":"runner","kind":["bin"]},"executable":"/t/runner"}"#,
        "\n",
        "not json\n",
        r#"{"reason":"build-finished","success":true}"#,
    );

    #[test]
    fn built_executable_is_found_by_target_name() {
        assert_eq!(
            built_executable(CARGO_MESSAGES, "runner").unwrap(),
            PathBuf::from("/t/runner")
        );
    }

    #[test]
    fn missing_executable_is_an_error() {
        assert!(built_executable(CARGO_MESSAGES, "ui").is_err());
        assert!(built_executable(CARGO_MESSAGES, "ui_protocol").is_err());
    }

    #[test]
    fn workspace_root_holds_the_workspace_manifest() {
        let manifest = std::fs::read_to_string(workspace_root().join("Cargo.toml")).unwrap();
        assert!(manifest.contains("[workspace]"));
    }

    #[test]
    fn config_points_everything_at_the_test_ports_and_fake_api() {
        let text = config_text(Path::new("/d"), &api_config("http://fake"), &ports());
        assert!(text.contains(r#"api_base = "http://fake""#));
        assert!(text.contains(r#"listen = "127.0.0.1:1111""#));
        assert!(text.contains(r#"listen = "127.0.0.1:2222""#));
        assert!(text.contains(r#"runner_url = "ws://127.0.0.1:1111/ws""#));
    }

    #[test]
    fn config_lets_the_served_page_reach_the_runner() {
        let text = config_text(Path::new("/d"), &api_config("http://fake"), &ports());
        assert!(text.contains(r#"allowed_origins = ["http://127.0.0.1:2222"]"#));
    }

    #[test]
    fn stub_config_names_the_script_and_record_in_the_given_dir() {
        let text = config_text(
            Path::new("/d"),
            &stub_config(&stub_files(Path::new("/d"))),
            &ports(),
        );
        assert!(text.contains(
            "[stub]\nscript = \"/d/stub-script.json\"\nrecord = \"/d/stub-record.jsonl\"\n"
        ));
    }

    #[test]
    fn config_is_valid_toml_with_either_model() {
        let stub = stub_config(&stub_files(Path::new("/d")));
        for model_config in [stub, api_config("http://fake")] {
            let text = config_text(Path::new("/d"), &model_config, &ports());
            assert!(text.parse::<toml::Table>().is_ok(), "{text}");
        }
    }

    #[test]
    fn a_stub_model_writes_its_script() {
        let dir = tempfile::tempdir().unwrap();
        let replies = vec![Reply { content: vec![] }];
        write_model_config(dir.path(), &Model::Stub(replies.clone())).unwrap();
        let script = std::fs::read_to_string(stub_files(dir.path()).script).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<Reply>>(&script).unwrap(),
            replies
        );
    }

    #[test]
    fn config_keeps_files_in_the_given_dir() {
        let text = config_text(Path::new("/d"), &api_config("http://fake"), &ports());
        assert!(text.contains(r#"session_file = "/d/session.jsonl""#));
        assert!(text.contains(r#"static_dir = "/d/dist""#));
    }
}
