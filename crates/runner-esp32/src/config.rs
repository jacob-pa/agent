use anyhow::Context;
use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use serde::Deserialize;

const AGENT_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/agent.json"));

#[derive(Deserialize)]
pub struct Config {
    pub agent: AgentConfig,
    pub esp32: Esp32Config,
    #[serde(default, rename = "runner")]
    pub clients: ClientsConfig,
}

#[derive(Deserialize)]
pub struct Esp32Config {
    pub max_tokens: u32,
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
}

fn default_listen_port() -> u16 {
    7801
}

pub fn built_in() -> anyhow::Result<Config> {
    let mut config: Config =
        serde_json::from_str(AGENT_JSON).context("parsing the config built in from agent.toml")?;
    config.agent.llm.max_tokens = config.esp32.max_tokens;
    Ok(config)
}
