use std::path::{Path, PathBuf};

use anyhow::Context;
use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use serde::Deserialize;

use crate::tools::ToolsConfig;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    #[serde(default)]
    pub runner: RunnerConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[cfg(any(test, feature = "stub"))]
    pub stub: Option<crate::stub::StubConfig>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct RunnerConfig {
    pub listen: String,
    pub session_file: PathBuf,
    #[serde(flatten)]
    pub clients: ClientsConfig,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:7801".into(),
            session_file: "session.jsonl".into(),
            clients: ClientsConfig::default(),
        }
    }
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

    const MINIMAL: &str = "[agent]\nmodel = \"m\"\n";

    const FULL: &str = r#"
        [agent]
        model = "m"
        max_steps_per_turn = 7

        [runner]
        listen = "127.0.0.1:1"
        session_file = "s.jsonl"
        allowed_origins = ["http://a:1"]

        [tools.services]

        [ui]
        ignored = true
    "#;

    #[test]
    fn only_the_model_is_required() {
        let config = Config::parse(MINIMAL).unwrap();
        assert_eq!(config.agent.llm.model, "m");
        assert_eq!(config.agent.max_steps_per_turn, 100);
        assert_eq!(config.runner, RunnerConfig::default());
        assert_eq!(config.tools, ToolsConfig::default());
        assert_eq!(config.stub, None);
    }

    #[test]
    fn a_config_without_an_agent_section_is_refused() {
        assert!(Config::parse("[runner]\nlisten = \"127.0.0.1:1\"").is_err());
    }

    #[test]
    fn the_runner_defaults_to_the_shipped_address_and_session_file() {
        let runner = RunnerConfig::default();
        assert_eq!(runner.listen, "127.0.0.1:7801");
        assert_eq!(runner.session_file, PathBuf::from("session.jsonl"));
        assert_eq!(runner.clients, ClientsConfig::default());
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
    fn runner_settings_left_out_keep_their_defaults() {
        let config = Config::parse(&format!("{MINIMAL}[runner]\nlisten = \"0.0.0.0:1\"")).unwrap();
        assert_eq!(config.runner.listen, "0.0.0.0:1");
        assert_eq!(config.runner.session_file, PathBuf::from("session.jsonl"));
        assert_eq!(config.runner.clients, ClientsConfig::default());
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
