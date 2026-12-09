use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    pub runner: RunnerConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentConfig {
    pub model: String,
    pub max_tokens: u32,
    pub effort: String,
    pub thinking_display: String,
    pub system_prompt: String,
    pub fallbacks: bool,
    #[serde(default = "default_api_base")]
    pub api_base: String,
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RunnerConfig {
    pub listen: String,
    pub session_file: PathBuf,
}

fn default_api_base() -> String {
    "https://api.anthropic.com".into()
}

fn default_max_steps_per_turn() -> u32 {
    100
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
pub fn test_agent_config() -> AgentConfig {
    AgentConfig {
        model: "test-model".into(),
        max_tokens: 100,
        effort: "low".into(),
        thinking_display: "summarized".into(),
        system_prompt: "be brief".into(),
        fallbacks: false,
        api_base: "https://api.test/".into(),
        max_steps_per_turn: 100,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        session_file = "s.json"

        [ui]
        ignored = true
    "#;

    #[test]
    fn parses_agent_section() {
        let config = Config::parse(VALID).unwrap();
        assert_eq!(config.agent.model, "m");
        assert_eq!(config.agent.max_tokens, 10);
        assert_eq!(config.agent.effort, "high");
        assert_eq!(config.agent.thinking_display, "omitted");
        assert_eq!(config.agent.system_prompt, "sys");
        assert!(config.agent.fallbacks);
    }

    #[test]
    fn parses_runner_section() {
        let config = Config::parse(VALID).unwrap();
        assert_eq!(config.runner.listen, "127.0.0.1:1");
        assert_eq!(config.runner.session_file, PathBuf::from("s.json"));
    }

    #[test]
    fn api_base_defaults_to_anthropic() {
        assert_eq!(
            Config::parse(VALID).unwrap().agent.api_base,
            "https://api.anthropic.com"
        );
    }

    #[test]
    fn api_base_can_be_overridden() {
        let text = VALID.replace(
            "fallbacks = true",
            "fallbacks = true\napi_base = \"http://x\"",
        );
        assert_eq!(Config::parse(&text).unwrap().agent.api_base, "http://x");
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
        assert_eq!(Config::load(file.path()).unwrap().agent.model, "m");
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
