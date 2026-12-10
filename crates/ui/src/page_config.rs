use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "config.json";
pub const RUNNER_URL_PARAMETER: &str = "runner";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageConfig {
    pub runner_url: String,
}

impl PageConfig {
    pub fn parse(json: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(json)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let config = PageConfig {
            runner_url: "ws://h:1/ws".into(),
        };
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(json, r#"{"runner_url":"ws://h:1/ws"}"#);
        assert_eq!(PageConfig::parse(&json).unwrap(), config);
    }

    #[test]
    fn missing_runner_url_is_an_error() {
        assert!(PageConfig::parse("{}").is_err());
    }
}
