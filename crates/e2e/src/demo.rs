use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use anyhow::Context;
use rustix::process::{Pid, Signal};
use tempfile::TempDir;
use tokio::process::{Child, Command};

use crate::fake_anthropic::FakeAnthropic;
use crate::keyword_model::{ALPHA, BETA, HELPER, KeywordModel};
use crate::net::wait_for_port;
use crate::system::{
    Binaries, Ports, ask, build_web_page, host_command, runner_command, spawn_service, web_command,
};

const MODEL: &str = "demo-keyword-model";
const HELPER_DESCRIPTION: &str = "Another agent on the same keyword model, with the same tools.";
const MODEL_NAME: &str = "keyword model";
const HELPER_NAME: &str = "helper runner";
const RUNNER_NAME: &str = "runner";
const WEB_NAME: &str = "ui-linux web";
const HOST_NAME: &str = "ui-linux host";
const ALPHA_NAME: &str = "alpha executor";
const BETA_NAME: &str = "beta executor";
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
    driven: Driven,
    services: Vec<Service>,
    dir: TempDir,
}

struct Service {
    name: &'static str,
    process: Child,
}

struct Driven {
    config: PathBuf,
    ports: [u16; 3],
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
        let driven = start_driven(&binaries, dir.path(), model.url(), &mut services).await?;
        if front == Front::Web {
            services.push(start_web(&binaries.ui_linux, &config, dir.path(), &ports).await?);
        }
        Ok(Self {
            model,
            ui_linux: binaries.ui_linux,
            config,
            ports,
            helper_port: helper_ports.runner,
            driven,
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

    pub fn driven_ports(&self) -> [u16; 3] {
        self.driven.ports
    }

    pub async fn driven_ask(&self, message: &str) -> anyhow::Result<(ExitStatus, String)> {
        ask(&self.ui_linux, &self.driven.config, message).await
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

async fn start_driven(
    binaries: &Binaries,
    dir: &Path,
    model_url: &str,
    services: &mut Vec<Service>,
) -> anyhow::Result<Driven> {
    let driven_dir = dir.join("driven");
    let (alpha, beta, host) = (Ports::pick()?, Ports::pick()?, Ports::pick()?);
    let alpha_files = driven_dir.join(ALPHA);
    std::fs::create_dir_all(&alpha_files)?;
    let alpha_text = executor_config_text(alpha.runner, &files_tools(&alpha_files));
    services.push(
        start_executor(
            &binaries.executor,
            &driven_dir,
            ALPHA,
            ALPHA_NAME,
            &alpha_text,
            alpha.runner,
        )
        .await?,
    );
    let beta_text = executor_config_text(beta.runner, TIME_TOOLS);
    services.push(
        start_executor(
            &binaries.executor,
            &driven_dir,
            BETA,
            BETA_NAME,
            &beta_text,
            beta.runner,
        )
        .await?,
    );
    let text = driver_config_text(&driven_dir, model_url, &host, &[alpha.runner, beta.runner]);
    let config = write_config(&driven_dir, &text)?;
    let process = spawn_in_own_group(host_command(&binaries.ui_linux, &config), HOST_NAME)?;
    wait_for_port(host.runner).await?;
    services.push(Service {
        name: HOST_NAME,
        process,
    });
    Ok(Driven {
        config,
        ports: [alpha.runner, beta.runner, host.runner],
    })
}

async fn start_executor(
    binary: &Path,
    dir: &Path,
    name: &str,
    service: &'static str,
    text: &str,
    port: u16,
) -> anyhow::Result<Service> {
    let config_dir = dir.join(format!("{name}-config"));
    std::fs::create_dir_all(&config_dir)?;
    let config = write_config(&config_dir, text)?;
    start_runner(binary, &config, port, service).await
}

const TIME_TOOLS: &str = "[tools.time]\n";

fn files_tools(folder: &Path) -> String {
    format!("[tools.files]\nfolder = \"{}\"\n", folder.display())
}

fn executor_config_text(port: u16, tools: &str) -> String {
    format!("[executor]\nlisten = \"127.0.0.1:{port}\"\n\n{tools}")
}

fn driver_config_text(dir: &Path, model_url: &str, ports: &Ports, executors: &[u16; 2]) -> String {
    format!(
        r#"
[agent]
model = "{MODEL}"
api_base = "{model_url}"
max_tokens = 1000
fallbacks = false
system_prompt = "You are a demo that drives executors."

[runner]
listen = "127.0.0.1:{runner}"
session_file = "{session}"

[tools.memory]
folder = "{memory}"

[executors.{ALPHA}]
url = "ws://127.0.0.1:{alpha}/tools"

[executors.{BETA}]
url = "ws://127.0.0.1:{beta}/tools"

[ui]
listen = "127.0.0.1:{web}"
runner_url = "{runner_url}"
static_dir = "{dist}"
"#,
        runner = ports.runner,
        web = ports.web,
        runner_url = ports.runner_url(),
        session = dir.join("session.jsonl").display(),
        memory = dir.join("memory").display(),
        dist = dir.join("dist").display(),
        alpha = executors[0],
        beta = executors[1],
    )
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

    fn driver_config() -> toml::Table {
        let ports = Ports {
            runner: 1111,
            web: 2222,
            site: 5555,
        };
        driver_config_text(Path::new("/d"), "http://model", &ports, &[7001, 7002])
            .parse()
            .unwrap()
    }

    #[test]
    fn the_driver_uses_both_executors_by_name() {
        let executors = driver_config()["executors"].as_table().unwrap().clone();
        assert_eq!(executors.len(), 2);
        assert_eq!(
            executors[ALPHA]["url"].as_str(),
            Some("ws://127.0.0.1:7001/tools")
        );
        assert_eq!(
            executors[BETA]["url"].as_str(),
            Some("ws://127.0.0.1:7002/tools")
        );
    }

    #[test]
    fn the_driver_keeps_its_memory_and_has_no_other_tools_of_its_own() {
        let config = driver_config();
        let tools = config["tools"].as_table().unwrap();
        assert_eq!(tools.keys().collect::<Vec<_>>(), ["memory"]);
        assert_eq!(tools["memory"]["folder"].as_str(), Some("/d/memory"));
    }

    #[test]
    fn the_driver_calls_the_keyword_model_and_listens_where_it_is_asked() {
        let config = driver_config();
        assert_eq!(config["agent"]["api_base"].as_str(), Some("http://model"));
        assert_eq!(config["runner"]["listen"].as_str(), Some("127.0.0.1:1111"));
        assert_eq!(
            config["ui"]["runner_url"].as_str(),
            Some("ws://127.0.0.1:1111/ws")
        );
    }

    #[test]
    fn an_executor_listens_on_its_port_with_the_tools_it_is_given() {
        let config: toml::Table = executor_config_text(7001, TIME_TOOLS).parse().unwrap();
        assert_eq!(
            config["executor"]["listen"].as_str(),
            Some("127.0.0.1:7001")
        );
        assert!(config["tools"].as_table().unwrap().contains_key("time"));
    }

    #[test]
    fn the_alpha_executor_serves_one_folder() {
        let config: toml::Table = executor_config_text(1, &files_tools(Path::new("/d/alpha")))
            .parse()
            .unwrap();
        assert_eq!(
            config["tools"]["files"]["folder"].as_str(),
            Some("/d/alpha")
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
