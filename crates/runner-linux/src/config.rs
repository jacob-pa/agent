use std::path::{Path, PathBuf};

use anyhow::Context;
use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use serde::Deserialize;

use crate::tools::ToolsConfig;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    pub runner: RunnerConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[cfg(any(test, feature = "stub"))]
    pub stub: Option<crate::stub::StubConfig>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RunnerConfig {
    pub listen: String,
    pub session_file: PathBuf,
    #[serde(flatten)]
    pub clients: ClientsConfig,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing config {}", path.display()))
    }

    fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stub::StubConfig;

    const MINIMAL: &str =
        "[agent]\nmodel = \"m\"\n[runner]\nlisten = \"127.0.0.1:1\"\nsession_file = \"s.jsonl\"\n";

    const FULL: &str = r#"
        [agent]
        model = "m"
        max_steps_per_turn = 7

        [runner]
        listen = "127.0.0.1:1"
        session_file = "s.jsonl"
        allowed_origins = ["http://a:1"]

        [tools.services]
        services = "all"

        [ui]
        ignored = true
    "#;

    #[test]
    fn only_the_model_listen_address_and_session_file_are_required() {
        let config = Config::parse(MINIMAL).unwrap();
        assert_eq!(config.agent.llm.model, "m");
        assert_eq!(config.agent.max_steps_per_turn, 100);
        assert_eq!(
            config.runner,
            RunnerConfig {
                listen: "127.0.0.1:1".into(),
                session_file: "s.jsonl".into(),
                clients: ClientsConfig::default(),
            }
        );
        assert_eq!(config.tools, ToolsConfig::default());
        assert_eq!(config.stub, None);
    }

    #[test]
    fn a_config_without_an_agent_section_is_refused() {
        assert!(Config::parse("[runner]\nlisten = \"127.0.0.1:1\"").is_err());
    }

    #[test]
    fn a_config_without_a_runner_section_is_refused() {
        assert!(Config::parse("[agent]\nmodel = \"m\"").is_err());
    }

    #[test]
    fn a_runner_without_a_session_file_is_refused() {
        assert!(
            Config::parse("[agent]\nmodel = \"m\"\n[runner]\nlisten = \"127.0.0.1:1\"").is_err()
        );
    }

    #[test]
    fn a_runner_without_a_listen_address_is_refused() {
        assert!(Config::parse("[agent]\nmodel = \"m\"\n[runner]\nsession_file = \"s\"").is_err());
    }

    #[test]
    fn every_section_is_read() {
        let config = Config::parse(FULL).unwrap();
        assert_eq!(config.agent.max_steps_per_turn, 7);
        assert_eq!(
            config.runner,
            RunnerConfig {
                listen: "127.0.0.1:1".into(),
                session_file: "s.jsonl".into(),
                clients: ClientsConfig {
                    allowed_origins: vec!["http://a:1".into()],
                },
            }
        );
        assert_ne!(config.tools, ToolsConfig::default());
    }

    #[test]
    fn stub_section_is_read() {
        let text = format!("{MINIMAL}[stub]\nscript = \"s.json\"\nrecord = \"r.jsonl\"");
        assert_eq!(
            Config::parse(&text).unwrap().stub,
            Some(StubConfig {
                script: "s.json".into(),
                record: "r.jsonl".into()
            })
        );
    }

    #[test]
    fn shipped_config_loads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../package/agent.toml");
        assert!(Config::load(&path).is_ok());
    }

    #[test]
    fn load_reads_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), MINIMAL).unwrap();
        assert_eq!(Config::load(file.path()).unwrap().agent.llm.model, "m");
    }

    #[test]
    fn load_reports_missing_file() {
        let error = Config::load(Path::new("/nonexistent/agent.toml")).unwrap_err();
        assert!(error.to_string().contains("reading config"));
    }

    #[test]
    fn load_reports_parse_failure_with_path() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "not toml [").unwrap();
        let error = Config::load(file.path()).unwrap_err();
        assert!(error.to_string().contains("parsing config"));
    }
}
