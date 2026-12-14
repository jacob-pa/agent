extern crate alloc;

#[path = "../runner-embedded/src/config/mod.rs"]
mod config;

#[path = "../runner-embedded/src/agents/url.rs"]
mod peer_url;

mod agents {
    pub use super::peer_url::PeerUrl;
}

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use llm::providers::Profile;

use config::{Config, ExecutorConfig, ToRust};

const WIFI_SECRETS: [&str; 2] = ["WIFI_SSID", "WIFI_PASSWORD"];
const ESP32_TOML: &str = "../../package/esp32.toml";
const EXECUTOR_TOML: &str = "../../package/esp32-executor.toml";

fn main() -> anyhow::Result<()> {
    println!("cargo::rerun-if-env-changed=CARGO_FEATURE_EXECUTOR");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").context("OUT_DIR is not set")?);
    if std::env::var_os("CARGO_FEATURE_EXECUTOR").is_some() {
        return build_executor(&out);
    }
    build_agent(&out)
}

// An executor calls no provider, so it needs no key or certificate, only the Wi-Fi secrets.
fn build_executor(out: &Path) -> anyhow::Result<()> {
    println!("cargo::rerun-if-changed={EXECUTOR_TOML}");
    let config = read_executor_config()?;
    let rust = format!(
        "pub fn built_in() -> ::runner_embedded::config::ExecutorConfig {{ {} }}\n",
        config.to_rust()
    );
    std::fs::write(out.join("config.rs"), rust)?;
    for name in WIFI_SECRETS {
        println!("cargo::rerun-if-env-changed={name}");
    }
    Ok(())
}

fn read_executor_config() -> anyhow::Result<ExecutorConfig> {
    let text = std::fs::read_to_string(EXECUTOR_TOML)
        .with_context(|| format!("reading {EXECUTOR_TOML}"))?;
    let config: ExecutorConfig =
        toml::from_str(&text).with_context(|| format!("parsing {EXECUTOR_TOML}"))?;
    config
        .check()
        .map_err(|error| anyhow!("{EXECUTOR_TOML}: {error}"))?;
    Ok(config)
}

fn build_agent(out: &Path) -> anyhow::Result<()> {
    println!("cargo::rerun-if-changed={ESP32_TOML}");
    let config = read_config()?;
    embed_config(out, &config)?;
    let profile = config.agent.llm.provider.profile();
    let api_key_variable = api_key_variable(profile)?;
    watch_secrets(api_key_variable, profile.ca_certificate_variable);
    embed_api_key(api_key_variable, profile.ca_certificate_variable);
    embed_ca_certificate(out, profile.ca_certificate_variable)
}

// The chip cannot run a TOML parser (it needs atomics the C3 lacks), so the config is parsed and
// checked here and the firmware gets it as Rust that builds it.
fn read_config() -> anyhow::Result<Config> {
    let text =
        std::fs::read_to_string(ESP32_TOML).with_context(|| format!("reading {ESP32_TOML}"))?;
    let config: Config = toml::from_str(&text).with_context(|| format!("parsing {ESP32_TOML}"))?;
    config
        .check()
        .map_err(|error| anyhow!("{ESP32_TOML}: {error}"))?;
    Ok(config)
}

fn embed_config(out: &Path, config: &Config) -> anyhow::Result<()> {
    let rust = format!(
        "pub fn built_in() -> ::runner_embedded::config::Config {{ {} }}\n",
        config.to_rust()
    );
    std::fs::write(out.join("config.rs"), rust)?;
    Ok(())
}

// The firmware can only send an API key, so it embeds the provider's preferred one.
fn api_key_variable(profile: &Profile) -> anyhow::Result<&'static str> {
    profile
        .credentials
        .api_key_variables
        .first()
        .copied()
        .context("the configured provider takes no API key")
}

fn watch_secrets(api_key_variable: &str, ca_certificate_variable: &str) {
    let provider_secrets = [api_key_variable, ca_certificate_variable];
    for name in WIFI_SECRETS.into_iter().chain(provider_secrets) {
        println!("cargo::rerun-if-env-changed={name}");
    }
}

// Only the configured provider's key is embedded; an empty value is reported at boot.
fn embed_api_key(api_key_variable: &str, ca_certificate_variable: &str) {
    let key = std::env::var(api_key_variable).unwrap_or_default();
    println!("cargo::rustc-env=PROVIDER_API_KEY_NAME={api_key_variable}");
    println!("cargo::rustc-env=PROVIDER_API_KEY={key}");
    println!("cargo::rustc-env=PROVIDER_CA_CERT_NAME={ca_certificate_variable}");
}

// Without a CA certificate nothing is embedded, and the device refuses to call the API rather
// than connecting unverified.
fn embed_ca_certificate(out: &Path, variable: &str) -> anyhow::Result<()> {
    let certificate = match std::env::var_os(variable) {
        Some(path) => {
            println!("cargo::rerun-if-changed={}", PathBuf::from(&path).display());
            std::fs::read(&path).with_context(|| format!("reading {variable}"))?
        }
        None => Vec::new(),
    };
    std::fs::write(out.join("provider-ca.der"), certificate)?;
    Ok(())
}
