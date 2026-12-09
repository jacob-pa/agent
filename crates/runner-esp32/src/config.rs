use anyhow::Context;
use runner::config::AgentConfig;
use serde::Deserialize;

const AGENT_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/agent.json"));

#[derive(Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    pub esp32: DeviceConfig,
}

#[derive(Deserialize)]
pub struct DeviceConfig {
    pub max_tokens: u32,
    pub listen_port: u16,
}

pub fn built_in() -> anyhow::Result<Config> {
    let mut config: Config = serde_json::from_str(AGENT_JSON).context("reading agent.toml")?;
    config.agent.max_tokens = config.esp32.max_tokens;
    Ok(config)
}
