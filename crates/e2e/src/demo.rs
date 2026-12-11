use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use anyhow::Context;
use rustix::process::{Pid, Signal};
use tempfile::TempDir;
use tokio::process::{Child, Command};

use crate::fake_anthropic::FakeAnthropic;
use crate::keyword_model::KeywordModel;
use crate::net::wait_for_port;
use crate::system::{
    Binaries, Ports, ask, build_web_page, runner_command, spawn_service, web_command,
    workspace_root,
};

const MODEL: &str = "demo-keyword-model";
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Demo {
    _model: FakeAnthropic,
    ui_linux: PathBuf,
    config: PathBuf,
    ports: Ports,
    services: Vec<Child>,
    dir: TempDir,
}

impl Demo {
    pub async fn start() -> anyhow::Result<Self> {
        let model = FakeAnthropic::serve(KeywordModel).await?;
        let binaries = Binaries::build().await?;
        let dir = tempfile::tempdir()?;
        build_web_page(&dir.path().join("dist")).await?;
        let ports = Ports::pick()?;
        let config = write_config(dir.path(), model.url(), &ports)?;
        let runner = spawn_in_own_group(runner_command(&binaries.runner, &config), "runner")?;
        wait_for_port(ports.runner).await?;
        let web = spawn_in_own_group(web_command(&binaries.ui_linux, &config), "ui-linux web")?;
        wait_for_port(ports.web).await?;
        Ok(Self {
            _model: model,
            ui_linux: binaries.ui_linux,
            config,
            ports,
            services: vec![runner, web],
            dir,
        })
    }

    pub fn url(&self) -> String {
        format!("{}/", self.ports.web_origin())
    }

    pub fn ports(&self) -> [u16; 2] {
        [self.ports.runner, self.ports.web]
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub async fn ask(&self, message: &str) -> anyhow::Result<(ExitStatus, String)> {
        ask(&self.ui_linux, &self.config, message).await
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        for service in self.services.iter_mut().rev() {
            stop_gracefully(service).await?;
        }
        Ok(self.dir.close()?)
    }
}

// In a group of its own, a service misses the terminal's Ctrl-C and waits for the demo to stop it.
fn spawn_in_own_group(mut command: Command, name: &str) -> anyhow::Result<Child> {
    command.process_group(0);
    spawn_service(command, name)
}

async fn stop_gracefully(service: &mut Child) -> anyhow::Result<()> {
    if let Some(id) = service.id() {
        terminate(id)?;
    }
    if tokio::time::timeout(STOP_TIMEOUT, service.wait())
        .await
        .is_err()
    {
        service.kill().await?;
    }
    Ok(())
}

fn terminate(id: u32) -> anyhow::Result<()> {
    let pid = Pid::from_raw(id.try_into()?).context("a service has no process id")?;
    Ok(rustix::process::kill_process(pid, Signal::TERM)?)
}

fn write_config(dir: &Path, model_url: &str, ports: &Ports) -> anyhow::Result<PathBuf> {
    let path = dir.join("agent.toml");
    std::fs::write(&path, config_text(dir, model_url, ports))?;
    Ok(path)
}

fn config_text(dir: &Path, model_url: &str, ports: &Ports) -> String {
    format!(
        r#"
[agent]
model = "{MODEL}"
api_base = "{model_url}"
max_tokens = 1000
thinking_display = "summarized"
fallbacks = false
system_prompt = "You are a demo."

[runner]
listen = "127.0.0.1:{runner}"
session_file = "{session}"
read_folder = "{workspace}"
service_logs = true
service_status = true

[clients]
allowed_origins = ["{web_origin}"]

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
        workspace = workspace_root().display(),
        dist = dir.join("dist").display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports() -> Ports {
        Ports {
            runner: 1111,
            web: 2222,
        }
    }

    fn config() -> toml::Table {
        config_text(Path::new("/d"), "http://model", &ports())
            .parse()
            .unwrap()
    }

    #[test]
    fn the_runner_calls_the_keyword_model() {
        assert_eq!(config()["agent"]["api_base"].as_str(), Some("http://model"));
    }

    #[test]
    fn the_runner_offers_every_linux_tool() {
        let runner = &config()["runner"];
        assert_eq!(runner["service_logs"].as_bool(), Some(true));
        assert_eq!(runner["service_status"].as_bool(), Some(true));
        assert_eq!(
            runner["read_folder"].as_str(),
            Some(workspace_root().to_str().unwrap())
        );
    }

    #[test]
    fn the_served_page_may_reach_the_runner() {
        let config = config();
        assert_eq!(
            config["ui"]["runner_url"].as_str(),
            Some("ws://127.0.0.1:1111/ws")
        );
        assert_eq!(
            config["clients"]["allowed_origins"][0].as_str(),
            Some("http://127.0.0.1:2222")
        );
    }

    #[test]
    fn everything_the_demo_writes_stays_in_its_dir() {
        let config = config();
        assert_eq!(
            config["runner"]["session_file"].as_str(),
            Some("/d/session.jsonl")
        );
        assert_eq!(config["ui"]["static_dir"].as_str(), Some("/d/dist"));
    }

    #[tokio::test]
    async fn stopping_a_service_terminates_it() {
        let mut sleeper = Command::new("sleep").arg("60").spawn().unwrap();
        stop_gracefully(&mut sleeper).await.unwrap();
        let status = sleeper.wait().await.unwrap();
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(15)
        );
    }

    #[tokio::test]
    async fn stopping_a_service_that_already_stopped_is_fine() {
        let mut done = Command::new("true").spawn().unwrap();
        done.wait().await.unwrap();
        assert!(stop_gracefully(&mut done).await.is_ok());
    }
}
