use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use anyhow::Context;
use rustix::process::{Pid, Signal};
use tempfile::TempDir;
use tokio::process::{Child, Command};

use crate::fake_anthropic::FakeAnthropic;
use crate::keyword_model::{HELPER, KeywordModel};
use crate::net::wait_for_port;
use crate::system::{
    Binaries, Ports, ask, build_web_page, runner_command, spawn_service, web_command,
};

const MODEL: &str = "demo-keyword-model";
const HELPER_DESCRIPTION: &str = "Another agent on the same keyword model, with the same tools.";
const MODEL_NAME: &str = "keyword model";
const HELPER_NAME: &str = "helper runner";
const RUNNER_NAME: &str = "runner";
const WEB_NAME: &str = "ui-linux web";
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Front {
    Web,
    Terminal,
}

impl Front {
    pub fn named(name: Option<&str>) -> anyhow::Result<Self> {
        match name {
            None | Some("web") => Ok(Self::Web),
            Some("term") => Ok(Self::Terminal),
            Some(other) => anyhow::bail!("unknown front end `{other}`: use `web` or `term`"),
        }
    }
}

pub struct Demo {
    model: FakeAnthropic,
    ui_linux: PathBuf,
    config: PathBuf,
    ports: Ports,
    helper_port: u16,
    services: Vec<Service>,
    dir: TempDir,
}

struct Service {
    name: &'static str,
    process: Child,
}

impl Demo {
    pub async fn start(front: Front) -> anyhow::Result<Self> {
        let model = FakeAnthropic::serve(KeywordModel).await?;
        let binaries = Binaries::build().await?;
        let dir = tempfile::tempdir()?;
        let helper_ports = Ports::pick()?;
        let helper = start_helper(&binaries.runner, dir.path(), model.url(), &helper_ports).await?;
        let ports = Ports::pick()?;
        let text = lead_config_text(dir.path(), model.url(), &ports, &helper_ports);
        let config = write_config(dir.path(), &text)?;
        let runner = start_runner(&binaries.runner, &config, ports.runner, RUNNER_NAME).await?;
        let mut services = vec![helper, runner];
        if front == Front::Web {
            services.push(start_web(&binaries.ui_linux, &config, dir.path(), &ports).await?);
        }
        Ok(Self {
            model,
            ui_linux: binaries.ui_linux,
            config,
            ports,
            helper_port: helper_ports.runner,
            services,
            dir,
        })
    }

    pub fn chat(&self) -> Command {
        let mut command = Command::new(&self.ui_linux);
        command
            .arg("--config")
            .arg(&self.config)
            .arg("chat")
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .kill_on_drop(true);
        command
    }

    pub fn url(&self) -> String {
        format!("{}/", self.ports.web_origin())
    }

    pub fn ports(&self) -> [u16; 4] {
        [
            self.helper_port,
            self.ports.runner,
            self.ports.web,
            self.ports.site,
        ]
    }

    pub fn site_port(&self) -> u16 {
        self.ports.site
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub async fn ask(&self, message: &str) -> anyhow::Result<(ExitStatus, String)> {
        ask(&self.ui_linux, &self.config, message).await
    }

    pub async fn first_to_stop(&mut self) -> &'static str {
        tokio::select! {
            () = self.model.stopped() => MODEL_NAME,
            name = first_to_exit(&mut self.services) => name,
        }
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        for service in self.services.iter_mut().rev() {
            stop_gracefully(&mut service.process).await?;
        }
        Ok(self.dir.close()?)
    }
}

async fn first_to_exit(services: &mut [Service]) -> &'static str {
    let exits = services.iter_mut().map(|service| {
        Box::pin(async move {
            let _ = service.process.wait().await;
            service.name
        })
    });
    futures_util::future::select_all(exits).await.0
}

async fn start_helper(
    runner: &Path,
    dir: &Path,
    model_url: &str,
    ports: &Ports,
) -> anyhow::Result<Service> {
    let helper_dir = dir.join(HELPER);
    std::fs::create_dir(&helper_dir)?;
    let config = write_config(&helper_dir, &config_text(&helper_dir, model_url, ports))?;
    start_runner(runner, &config, ports.runner, HELPER_NAME).await
}

async fn start_runner(
    binary: &Path,
    config: &Path,
    port: u16,
    name: &'static str,
) -> anyhow::Result<Service> {
    let process = spawn_in_own_group(runner_command(binary, config), name)?;
    wait_for_port(port).await?;
    Ok(Service { name, process })
}

async fn start_web(
    ui_linux: &Path,
    config: &Path,
    dir: &Path,
    ports: &Ports,
) -> anyhow::Result<Service> {
    build_web_page(&dir.join("dist")).await?;
    let process = spawn_in_own_group(web_command(ui_linux, config), WEB_NAME)?;
    wait_for_port(ports.web).await?;
    Ok(Service {
        name: WEB_NAME,
        process,
    })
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

fn write_config(dir: &Path, text: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join("agent.toml");
    std::fs::write(&path, text)?;
    Ok(path)
}

fn lead_config_text(dir: &Path, model_url: &str, ports: &Ports, helper: &Ports) -> String {
    config_text(dir, model_url, ports) + &helper_peer(helper)
}

fn helper_peer(helper: &Ports) -> String {
    format!(
        "\n[tools.agents.{HELPER}]\nurl = \"{}\"\ndescription = \"{HELPER_DESCRIPTION}\"\n",
        helper.runner_url()
    )
}

fn config_text(dir: &Path, model_url: &str, ports: &Ports) -> String {
    format!(
        r#"
[agent]
model = "{MODEL}"
api_base = "{model_url}"
max_tokens = 1000
fallbacks = false
system_prompt = "You are a demo."

[runner]
listen = "127.0.0.1:{runner}"
session_file = "{session}"
allowed_origins = ["{web_origin}"]

[tools.files]
folder = "{files}"
serve_on = ["127.0.0.1:{site}"]

[tools.memory]
folder = "{memory}"

[tools.services]
services = ["systemd-journald"]

[tools.network]

[tools.time]

[ui]
listen = "127.0.0.1:{web}"
runner_url = "{runner_url}"
static_dir = "{dist}"
"#,
        runner = ports.runner,
        web = ports.web,
        site = ports.site,
        web_origin = ports.web_origin(),
        runner_url = ports.runner_url(),
        session = dir.join("session.jsonl").display(),
        memory = dir.join("memory").display(),
        files = dir.join("files").display(),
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
            site: 5555,
        }
    }

    fn config() -> toml::Table {
        config_text(Path::new("/d"), "http://model", &ports())
            .parse()
            .unwrap()
    }

    fn lead_config() -> toml::Table {
        let helper = Ports {
            runner: 3333,
            web: 4444,
            site: 6666,
        };
        lead_config_text(Path::new("/d"), "http://model", &ports(), &helper)
            .parse()
            .unwrap()
    }

    #[test]
    fn the_lead_may_ask_the_helper() {
        let config = lead_config();
        let agents = config["tools"]["agents"].as_table().unwrap();
        assert_eq!(agents.len(), 1);
        let helper = &agents[HELPER];
        assert_eq!(helper["url"].as_str(), Some("ws://127.0.0.1:3333/ws"));
        assert_eq!(helper["description"].as_str(), Some(HELPER_DESCRIPTION));
    }

    #[test]
    fn the_lead_keeps_its_own_settings() {
        assert_eq!(
            lead_config()["runner"]["listen"].as_str(),
            Some("127.0.0.1:1111")
        );
    }

    #[test]
    fn the_helper_asks_no_one() {
        assert!(!config()["tools"].as_table().unwrap().contains_key("agents"));
    }

    #[test]
    fn write_config_puts_the_text_in_agent_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_config(dir.path(), "x = 1").unwrap();
        assert_eq!(path, dir.path().join("agent.toml"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "x = 1");
    }

    #[test]
    fn the_runner_calls_the_keyword_model() {
        assert_eq!(config()["agent"]["api_base"].as_str(), Some("http://model"));
    }

    #[test]
    fn the_runner_offers_every_linux_tool() {
        let tools = &config()["tools"];
        assert!(tools.get("services").is_some());
        assert!(tools.get("memory").is_some());
        assert!(tools.get("network").is_some());
        assert!(tools.get("time").is_some());
        assert_eq!(
            tools["files"]["serve_on"][0].as_str(),
            Some("127.0.0.1:5555")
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
            config["runner"]["allowed_origins"][0].as_str(),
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
        assert_eq!(
            config["tools"]["memory"]["folder"].as_str(),
            Some("/d/memory")
        );
        assert_eq!(
            config["tools"]["files"]["folder"].as_str(),
            Some("/d/files")
        );
    }

    #[test]
    fn the_front_end_defaults_to_web() {
        assert_eq!(Front::named(None).unwrap(), Front::Web);
        assert_eq!(Front::named(Some("web")).unwrap(), Front::Web);
    }

    #[test]
    fn term_picks_the_terminal_front_end() {
        assert_eq!(Front::named(Some("term")).unwrap(), Front::Terminal);
    }

    #[test]
    fn an_unknown_front_end_is_an_error() {
        let error = Front::named(Some("gui")).unwrap_err();
        assert!(error.to_string().contains("`gui`"), "{error}");
    }

    fn service(name: &'static str, program: &str, args: &[&str]) -> Service {
        let process = Command::new(program).args(args).spawn().unwrap();
        Service { name, process }
    }

    #[tokio::test]
    async fn the_first_service_to_exit_is_named() {
        let mut services = [
            service("sleeper", "sleep", &["60"]),
            service("quitter", "true", &[]),
        ];
        assert_eq!(first_to_exit(&mut services).await, "quitter");
        services[0].process.kill().await.unwrap();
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
