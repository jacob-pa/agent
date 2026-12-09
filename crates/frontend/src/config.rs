use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Config {
    frontend: FrontendConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FrontendConfig {
    pub listen: String,
    pub runner_url: String,
    pub static_dir: PathBuf,
}

impl FrontendConfig {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).context("parsing config")
    }

    fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str::<Config>(text)?.frontend)
    }

    pub fn has_frontend(&self) -> bool {
        self.static_dir.join("index.html").exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
        [agent]
        model = "ignored"

        [frontend]
        listen = "127.0.0.1:2"
        runner_url = "ws://127.0.0.1:3/ws"
        static_dir = "dist"
    "#;

    fn config_with_static_dir(static_dir: &Path) -> FrontendConfig {
        FrontendConfig {
            static_dir: static_dir.to_owned(),
            ..FrontendConfig::parse(VALID).unwrap()
        }
    }

    #[test]
    fn parses_ui_section() {
        assert_eq!(
            FrontendConfig::parse(VALID).unwrap(),
            FrontendConfig {
                listen: "127.0.0.1:2".into(),
                runner_url: "ws://127.0.0.1:3/ws".into(),
                static_dir: "dist".into(),
            }
        );
    }

    #[test]
    fn missing_frontend_section_is_an_error() {
        assert!(FrontendConfig::parse("[agent]\nmodel = \"m\"").is_err());
    }

    #[test]
    fn shipped_config_loads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../package/agent.toml");
        assert!(FrontendConfig::load(&path).is_ok());
    }

    #[test]
    fn load_reads_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), VALID).unwrap();
        assert_eq!(
            FrontendConfig::load(file.path()).unwrap().listen,
            "127.0.0.1:2"
        );
    }

    #[test]
    fn load_reports_missing_file() {
        let error = FrontendConfig::load(Path::new("/nonexistent.toml")).unwrap_err();
        assert!(error.to_string().starts_with("reading"));
    }

    #[test]
    fn has_frontend_when_index_exists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "").unwrap();
        assert!(config_with_static_dir(dir.path()).has_frontend());
    }

    #[test]
    fn no_frontend_without_index() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!config_with_static_dir(dir.path()).has_frontend());
    }
}
