//! The firmware's settings, from `package/esp32.toml`. `build.rs` includes this module too: it
//! parses the file into [`Config`], refuses it unless [`Config::check`] passes, and writes it out
//! as Rust with [`ToRust`], so the firmware is built holding its config and a wrong setting fails
//! the build instead of the boot.

mod rust;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use runner::tools::ask_agent::PeerSettings;
use serde::Deserialize;

use crate::agents::PeerUrl;

pub use rust::ToRust;

/// A whole reply is held in RAM, and the C3 has about 300 KiB in total.
const MAX_REPLY_TOKENS: u32 = 4096;
/// Each website port has a server task and a socket of its own, set aside when the firmware is
/// built.
pub const MAX_SITE_PORTS: usize = 2;

/// Each agent's link holds TCP buffers and a whole message while it runs.
pub const MAX_AGENTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub agent: AgentConfig,
    pub runner: RunnerConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
}

/// The settings of the executor firmware, from `package/esp32-executor.toml`: an executor serves
/// its tools to a host that runs the agent, so it has no agent, provider or key.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorConfig {
    pub executor: RunnerConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RunnerConfig {
    pub listen_port: u16,
    #[serde(flatten)]
    pub clients: ClientsConfig,
}

/// Each kit present gives the agent its tools; a kit left out is not built at all.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsConfig {
    pub discover: Option<NoSettings>,
    pub scan: Option<NoSettings>,
    pub sniff: Option<NoSettings>,
    pub status: Option<NoSettings>,
    pub memory: Option<NoSettings>,
    pub files: Option<FilesSettings>,
    pub network: Option<NoSettings>,
    pub agents: Option<BTreeMap<String, PeerSettings>>,
    pub time: Option<TimeSettings>,
    pub shutdown: Option<NoSettings>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesSettings {
    #[serde(default)]
    pub serve_ports: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoSettings {}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeSettings {
    #[serde(default = "default_time_server")]
    pub server: String,
}

fn default_time_server() -> String {
    "pool.ntp.org".into()
}

impl Config {
    pub fn check(&self) -> Result<(), String> {
        let max_tokens = self.agent.llm.max_tokens;
        if max_tokens > MAX_REPLY_TOKENS {
            return Err(format!(
                "[agent].max_tokens is {max_tokens}, but the chip can hold a reply of at most {MAX_REPLY_TOKENS}"
            ));
        }
        self.tools.agents.as_ref().map_or(Ok(()), check_agents)?;
        self.check_site_ports()
    }

    pub fn site_ports(&self) -> &[u16] {
        self.tools.site_ports()
    }

    fn check_site_ports(&self) -> Result<(), String> {
        check_site_ports(self.site_ports(), self.runner.listen_port)
    }
}

impl ExecutorConfig {
    pub fn check(&self) -> Result<(), String> {
        if self.tools.agents.is_some() {
            return Err(refused_without_an_agent("agents"));
        }
        if self.tools.shutdown.is_some() {
            return Err(refused_without_an_agent("shutdown"));
        }
        check_site_ports(self.site_ports(), self.executor.listen_port)
    }

    pub fn site_ports(&self) -> &[u16] {
        self.tools.site_ports()
    }
}

fn refused_without_an_agent(kit: &str) -> String {
    format!("[tools.{kit}] needs an agent, which an executor does not have")
}

impl ToolsConfig {
    fn site_ports(&self) -> &[u16] {
        self.files.as_ref().map_or(&[], |files| &files.serve_ports)
    }
}

fn check_site_ports(ports: &[u16], listen_port: u16) -> Result<(), String> {
    if ports.len() > MAX_SITE_PORTS {
        return Err(format!(
            "[tools.files].serve_ports lists {} ports, but the chip serves at most {MAX_SITE_PORTS}",
            ports.len()
        ));
    }
    for (index, port) in ports.iter().enumerate() {
        if *port == listen_port || ports[..index].contains(port) {
            return Err(format!(
                "[tools.files].serve_ports lists port {port} twice or as the runner's listen_port"
            ));
        }
    }
    Ok(())
}

fn check_agents(agents: &BTreeMap<String, PeerSettings>) -> Result<(), String> {
    runner::tools::ask_agent::peers(agents).map_err(|error| error.to_string())?;
    if agents.len() > MAX_AGENTS {
        return Err(format!(
            "[tools.agents] names {} agents, but the chip can talk to at most {MAX_AGENTS}",
            agents.len()
        ));
    }
    for (name, peer) in agents {
        PeerUrl::parse(&peer.url).map_err(|error| format!("[tools.agents.{name}].url {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "[agent]\nmodel = \"m\"\nmax_tokens = 4096\n[runner]\nlisten_port = 1\n";

    fn parse(text: &str) -> Result<Config, toml::de::Error> {
        toml::from_str(text)
    }

    fn with_tools(tools: &str) -> Result<Config, toml::de::Error> {
        parse(&format!("{MINIMAL}{tools}"))
    }

    #[test]
    fn only_the_model_and_the_port_are_required() {
        let config = parse(MINIMAL).unwrap();
        assert_eq!(config.agent.llm.model, "m");
        assert_eq!(config.runner.listen_port, 1);
        assert_eq!(config.runner.clients, ClientsConfig::default());
        assert_eq!(config.tools, ToolsConfig::default());
    }

    #[test]
    fn a_config_without_a_port_is_refused() {
        let error = parse("[agent]\nmodel = \"m\"\n[runner]\n").unwrap_err();
        assert!(error.to_string().contains("missing field `listen_port`"));
    }

    #[test]
    fn a_config_without_a_runner_section_is_refused() {
        assert!(parse("[agent]\nmodel = \"m\"\n").is_err());
    }

    #[test]
    fn an_unknown_section_is_refused() {
        let error = parse(&format!("{MINIMAL}[esp32]\n")).unwrap_err();
        assert!(error.to_string().contains("unknown field `esp32`"));
    }

    #[test]
    fn allowed_origins_are_read_from_the_runner_section() {
        let config = parse(&MINIMAL.replace(
            "listen_port = 1",
            "listen_port = 1\nallowed_origins = [\"http://a:1\"]",
        ))
        .unwrap();
        assert_eq!(config.runner.clients.allowed_origins, ["http://a:1"]);
    }

    #[test]
    fn each_listed_kit_is_turned_on() {
        let tools = with_tools(
            "[tools.discover]\n[tools.sniff]\n[tools.memory]\n[tools.files]\n[tools.network]\n[tools.shutdown]\n",
        )
        .unwrap()
        .tools;
        assert_eq!(
            tools,
            ToolsConfig {
                discover: Some(NoSettings {}),
                scan: None,
                sniff: Some(NoSettings {}),
                status: None,
                memory: Some(NoSettings {}),
                files: Some(FilesSettings::default()),
                network: Some(NoSettings {}),
                agents: None,
                time: None,
                shutdown: Some(NoSettings {}),
            }
        );
    }

    fn agents(sections: &str) -> Config {
        with_tools(sections).unwrap()
    }

    fn agent(name: &str, url: &str) -> String {
        format!("[tools.agents.{name}]\nurl = \"{url}\"\ndescription = \"d\"\n")
    }

    #[test]
    fn each_agent_is_read_with_its_settings() {
        let config = agents(&agent("pi", "ws://pi:7800/ws"));
        let pi = &config.tools.agents.as_ref().unwrap()["pi"];
        assert_eq!(pi.url, "ws://pi:7800/ws");
        assert_eq!(pi.deadline_seconds, 600);
        assert_eq!(config.check(), Ok(()));
    }

    #[test]
    fn an_agents_kit_naming_no_agents_is_refused() {
        assert_eq!(
            agents("[tools.agents]\n").check(),
            Err("[tools.agents] names no agents: add one as [tools.agents.<name>]".into())
        );
    }

    #[test]
    fn more_agents_than_the_chip_can_talk_to_are_refused() {
        let five: String = (0..5).map(|n| agent(&format!("a{n}"), "ws://a")).collect();
        assert_eq!(
            agents(&five).check(),
            Err("[tools.agents] names 5 agents, but the chip can talk to at most 4".into())
        );
    }

    #[test]
    fn an_agent_the_chip_cannot_reach_is_refused() {
        assert_eq!(
            agents(&agent("pi", "wss://pi/ws")).check(),
            Err(
                "[tools.agents.pi].url wss://pi/ws: the chip reaches agents only at ws:// URLs"
                    .into()
            )
        );
    }

    #[test]
    fn the_time_kit_asks_the_ntp_pool_unless_told_otherwise() {
        let time = with_tools("[tools.time]\n").unwrap().tools.time;
        assert_eq!(time.unwrap().server, "pool.ntp.org");
        let time = with_tools("[tools.time]\nserver = \"time.example\"\n")
            .unwrap()
            .tools
            .time;
        assert_eq!(time.unwrap().server, "time.example");
    }

    #[test]
    fn the_time_kit_refuses_unknown_settings() {
        let error = with_tools("[tools.time]\nzone = \"UTC\"\n").unwrap_err();
        assert!(error.to_string().contains("unknown field `zone`"));
    }

    #[test]
    fn an_unknown_kit_is_refused_and_the_kits_are_named() {
        let error = with_tools("[tools.raed]\n").unwrap_err();
        assert!(error.to_string().contains(
            "unknown field `raed`, expected one of `discover`, `scan`, `sniff`, `status`, `memory`, `files`, `network`, `agents`, `time`, `shutdown`"
        ));
    }

    #[test]
    fn a_kit_without_settings_refuses_them() {
        let error = with_tools("[tools.sniff]\nseconds = 5\n").unwrap_err();
        assert!(error.to_string().contains("unknown field `seconds`"));
    }

    #[test]
    fn files_may_name_the_ports_their_websites_are_served_on() {
        let config = with_tools("[tools.files]\nserve_ports = [80, 8080]\n").unwrap();
        assert_eq!(config.site_ports(), [80, 8080]);
        assert_eq!(config.check(), Ok(()));
        assert!(parse(MINIMAL).unwrap().site_ports().is_empty());
    }

    #[test]
    fn more_site_ports_than_the_chip_serves_are_refused() {
        let config = with_tools("[tools.files]\nserve_ports = [80, 81, 82]\n").unwrap();
        assert_eq!(
            config.check(),
            Err("[tools.files].serve_ports lists 3 ports, but the chip serves at most 2".into())
        );
    }

    #[test]
    fn a_site_port_listed_twice_or_taken_by_the_runner_is_refused() {
        for ports in ["[80, 80]", "[1]"] {
            let config = with_tools(&format!("[tools.files]\nserve_ports = {ports}\n")).unwrap();
            assert!(
                config
                    .check()
                    .unwrap_err()
                    .contains("twice or as the runner's listen_port")
            );
        }
    }

    #[test]
    fn a_reply_that_fits_the_chip_passes() {
        assert_eq!(parse(MINIMAL).unwrap().check(), Ok(()));
    }

    #[test]
    fn a_reply_larger_than_the_chip_holds_is_refused() {
        let config = parse(&MINIMAL.replace("4096", "4097")).unwrap();
        assert_eq!(
            config.check(),
            Err("[agent].max_tokens is 4097, but the chip can hold a reply of at most 4096".into())
        );
    }

    #[test]
    fn the_default_max_tokens_is_too_large_for_the_chip() {
        let config = parse(&MINIMAL.replace("max_tokens = 4096\n", "")).unwrap();
        assert!(config.check().is_err());
    }

    #[test]
    fn shipped_config_is_valid() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../package/esp32.toml");
        let config = parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(config.check(), Ok(()));
    }

    const EXECUTOR: &str = "[executor]\nlisten_port = 7821\n";

    fn executor(tools: &str) -> Result<ExecutorConfig, toml::de::Error> {
        toml::from_str(&format!("{EXECUTOR}{tools}"))
    }

    #[test]
    fn an_executor_needs_only_a_port() {
        let config = executor("").unwrap();
        assert_eq!(config.executor.listen_port, 7821);
        assert_eq!(config.tools, ToolsConfig::default());
        assert_eq!(config.check(), Ok(()));
    }

    #[test]
    fn an_executor_has_no_agent_section() {
        let error =
            toml::from_str::<ExecutorConfig>("[agent]\nmodel = \"m\"\n[executor]\nlisten_port = 1")
                .unwrap_err();
        assert!(error.to_string().contains("unknown field `agent`"));
    }

    #[test]
    fn an_executor_without_a_port_is_refused() {
        assert!(toml::from_str::<ExecutorConfig>("[executor]\n").is_err());
    }

    #[test]
    fn an_executor_serves_the_tools_it_lists() {
        let config = executor("[tools.network]\n[tools.files]\nserve_ports = [80]\n").unwrap();
        assert!(config.tools.network.is_some());
        assert_eq!(config.site_ports(), [80]);
        assert_eq!(config.check(), Ok(()));
    }

    #[test]
    fn an_executor_refuses_the_kits_that_need_an_agent() {
        let agents = executor("[tools.agents.a]\nurl = \"ws://a:1/ws\"\ndescription = \"d\"\n");
        assert_eq!(
            agents.unwrap().check(),
            Err("[tools.agents] needs an agent, which an executor does not have".into())
        );
        assert_eq!(
            executor("[tools.shutdown]\n").unwrap().check(),
            Err("[tools.shutdown] needs an agent, which an executor does not have".into())
        );
    }

    #[test]
    fn an_executor_refuses_site_ports_that_clash_or_are_too_many() {
        let own = executor("[tools.files]\nserve_ports = [7821]\n").unwrap();
        assert!(own.check().unwrap_err().contains("port 7821 twice"));
        let many = executor("[tools.files]\nserve_ports = [1, 2, 3]\n").unwrap();
        assert!(many.check().unwrap_err().contains("lists 3 ports"));
    }
}
