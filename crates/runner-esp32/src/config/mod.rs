//! The firmware's settings, from `package/esp32.toml`. `build.rs` includes this module too: it
//! parses the file into [`Config`], refuses it unless [`Config::check`] passes, and writes it out
//! as Rust with [`ToRust`], so the firmware is built holding its config and a wrong setting fails
//! the build instead of the boot.

mod rust;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use serde::Deserialize;

pub use rust::ToRust;

/// A whole reply is held in RAM, and the C3 has about 300 KiB in total.
pub const MAX_REPLY_TOKENS: u32 = 4096;
/// Each website port has a server task and a socket of its own, set aside when the firmware is
/// built.
pub const MAX_SITE_PORTS: usize = 2;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub agent: AgentConfig,
    pub runner: RunnerConfig,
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

impl Config {
    pub fn check(&self) -> Result<(), String> {
        let max_tokens = self.agent.llm.max_tokens;
        if max_tokens > MAX_REPLY_TOKENS {
            return Err(format!(
                "[agent].max_tokens is {max_tokens}, but the chip can hold a reply of at most {MAX_REPLY_TOKENS}"
            ));
        }
        self.check_site_ports()
    }

    pub fn site_ports(&self) -> &[u16] {
        self.tools
            .files
            .as_ref()
            .map_or(&[], |files| &files.serve_ports)
    }

    fn check_site_ports(&self) -> Result<(), String> {
        let ports = self.site_ports();
        if ports.len() > MAX_SITE_PORTS {
            return Err(format!(
                "[tools.files].serve_ports lists {} ports, but the chip serves at most {MAX_SITE_PORTS}",
                ports.len()
            ));
        }
        for (index, port) in ports.iter().enumerate() {
            if *port == self.runner.listen_port || ports[..index].contains(port) {
                return Err(format!(
                    "[tools.files].serve_ports lists port {port} twice or as the runner's listen_port"
                ));
            }
        }
        Ok(())
    }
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
        let tools = with_tools("[tools.discover]\n[tools.sniff]\n[tools.memory]\n[tools.files]\n")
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
            }
        );
    }

    #[test]
    fn an_unknown_kit_is_refused_and_the_kits_are_named() {
        let error = with_tools("[tools.raed]\n").unwrap_err();
        assert!(error.to_string().contains(
            "unknown field `raed`, expected one of `discover`, `scan`, `sniff`, `status`, `memory`, `files`"
        ));
    }

    #[test]
    fn a_kit_takes_no_settings() {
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
}
