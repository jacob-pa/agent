use std::path::{Path, PathBuf};

use anyhow::Context;
use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    pub runner: RunnerConfig,
    #[serde(default)]
    pub clients: ClientsConfig,
    #[cfg(any(test, feature = "stub"))]
    pub stub: Option<crate::stub::StubConfig>,
    #[serde(default)]
    pub peers: Vec<PeerConfig>,
}

// Another runner this agent may ask for help; it should be one no one else is using.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PeerConfig {
    pub name: String,
    pub url: String,
    pub description: String,
    #[serde(default = "default_deadline_seconds")]
    pub deadline_seconds: u64,
}

fn default_deadline_seconds() -> u64 {
    600
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RunnerConfig {
    pub listen: String,
    pub session_file: PathBuf,
    pub read_folder: Option<PathBuf>,
    pub memory_folder: Option<PathBuf>,
    #[serde(default)]
    pub service_logs: bool,
    #[serde(default)]
    pub service_status: bool,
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
    use llm::providers::Provider;

    use super::*;
    use crate::stub::StubConfig;

    const VALID: &str = r#"
        [agent]
        model = "m"
        max_tokens = 10
        effort = "high"
        thinking_display = "omitted"
        system_prompt = "sys"
        fallbacks = true

        [runner]
        listen = "127.0.0.1:1"
        session_file = "s.jsonl"

        [ui]
        ignored = true
    "#;

    #[test]
    fn parses_agent_section() {
        let config = Config::parse(VALID).unwrap();
        assert_eq!(config.agent.llm.model, "m");
        assert_eq!(config.agent.llm.max_tokens, 10);
        assert_eq!(config.agent.llm.effort.as_deref(), Some("high"));
        assert_eq!(config.agent.llm.thinking_display, "omitted");
        assert_eq!(config.agent.llm.system_prompt, "sys");
        assert!(config.agent.llm.fallbacks);
    }

    #[test]
    fn parses_runner_section() {
        let config = Config::parse(VALID).unwrap();
        assert_eq!(config.runner.listen, "127.0.0.1:1");
        assert_eq!(config.runner.session_file, PathBuf::from("s.jsonl"));
    }

    #[test]
    fn read_folder_is_optional() {
        assert_eq!(Config::parse(VALID).unwrap().runner.read_folder, None);
    }

    #[test]
    fn read_folder_can_be_set() {
        let text = VALID.replace("[runner]", "[runner]\nread_folder = \"work\"");
        assert_eq!(
            Config::parse(&text).unwrap().runner.read_folder,
            Some(PathBuf::from("work"))
        );
    }

    #[test]
    fn memory_folder_is_optional() {
        assert_eq!(Config::parse(VALID).unwrap().runner.memory_folder, None);
    }

    #[test]
    fn memory_folder_can_be_set() {
        let text = VALID.replace("[runner]", "[runner]\nmemory_folder = \"memory\"");
        assert_eq!(
            Config::parse(&text).unwrap().runner.memory_folder,
            Some(PathBuf::from("memory"))
        );
    }

    #[test]
    fn service_logs_are_off_by_default() {
        assert!(!Config::parse(VALID).unwrap().runner.service_logs);
    }

    #[test]
    fn service_logs_can_be_turned_on() {
        let text = VALID.replace("[runner]", "[runner]\nservice_logs = true");
        assert!(Config::parse(&text).unwrap().runner.service_logs);
    }

    #[test]
    fn service_status_is_off_by_default() {
        assert!(!Config::parse(VALID).unwrap().runner.service_status);
    }

    #[test]
    fn service_status_can_be_turned_on() {
        let text = VALID.replace("[runner]", "[runner]\nservice_status = true");
        assert!(Config::parse(&text).unwrap().runner.service_status);
    }

    #[test]
    fn api_base_defaults_to_anthropic() {
        assert_eq!(
            Config::parse(VALID).unwrap().agent.llm.api_base(),
            "https://api.anthropic.com"
        );
    }

    #[test]
    fn provider_can_be_chosen() {
        let text = VALID.replace("[agent]", "[agent]\nprovider = \"gemini\"");
        assert_eq!(
            Config::parse(&text).unwrap().agent.llm.provider,
            Provider::Gemini
        );
    }

    #[test]
    fn unknown_provider_is_an_error() {
        let text = VALID.replace("[agent]", "[agent]\nprovider = \"nope\"");
        assert!(Config::parse(&text).is_err());
    }

    #[test]
    fn api_base_can_be_overridden() {
        let text = VALID.replace(
            "fallbacks = true",
            "fallbacks = true\napi_base = \"http://x\"",
        );
        assert_eq!(
            Config::parse(&text).unwrap().agent.llm.api_base(),
            "http://x"
        );
    }

    #[test]
    fn max_steps_per_turn_defaults_to_a_hundred() {
        assert_eq!(Config::parse(VALID).unwrap().agent.max_steps_per_turn, 100);
    }

    #[test]
    fn max_steps_per_turn_can_be_overridden() {
        let text = VALID.replace(
            "fallbacks = true",
            "fallbacks = true\nmax_steps_per_turn = 7",
        );
        assert_eq!(Config::parse(&text).unwrap().agent.max_steps_per_turn, 7);
    }

    #[test]
    fn no_browser_origin_is_allowed_without_a_clients_section() {
        assert!(
            Config::parse(VALID)
                .unwrap()
                .clients
                .allowed_origins
                .is_empty()
        );
    }

    #[test]
    fn allowed_origins_are_read() {
        let text = format!("{VALID}\n[clients]\nallowed_origins = [\"http://a:1\"]");
        assert_eq!(
            Config::parse(&text).unwrap().clients.allowed_origins,
            ["http://a:1"]
        );
    }

    #[test]
    fn no_stub_unless_configured() {
        assert_eq!(Config::parse(VALID).unwrap().stub, None);
    }

    #[test]
    fn stub_section_is_read() {
        let text = format!("{VALID}\n[stub]\nscript = \"s.json\"\nrecord = \"r.jsonl\"");
        assert_eq!(
            Config::parse(&text).unwrap().stub,
            Some(StubConfig {
                script: "s.json".into(),
                record: "r.jsonl".into()
            })
        );
    }

    #[test]
    fn there_are_no_peers_by_default() {
        assert!(Config::parse(VALID).unwrap().peers.is_empty());
    }

    #[test]
    fn peers_are_listed_with_a_default_deadline() {
        let text = format!(
            "{VALID}\n[[peers]]\nname = \"a\"\nurl = \"ws://a/ws\"\ndescription = \"d\"\n\n\
             [[peers]]\nname = \"b\"\nurl = \"ws://b/ws\"\ndescription = \"e\"\ndeadline_seconds = 5"
        );
        let peers = Config::parse(&text).unwrap().peers;
        assert_eq!(
            peers,
            [
                PeerConfig {
                    name: "a".into(),
                    url: "ws://a/ws".into(),
                    description: "d".into(),
                    deadline_seconds: 600,
                },
                PeerConfig {
                    name: "b".into(),
                    url: "ws://b/ws".into(),
                    description: "e".into(),
                    deadline_seconds: 5,
                },
            ]
        );
    }

    #[test]
    fn missing_runner_section_is_an_error() {
        let text = VALID.split("[runner]").next().unwrap();
        assert!(Config::parse(text).is_err());
    }

    #[test]
    fn shipped_config_loads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../package/agent.toml");
        assert!(Config::load(&path).is_ok());
    }

    #[test]
    fn load_reads_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), VALID).unwrap();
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
