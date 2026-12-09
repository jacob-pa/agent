use std::error::Error;
use std::path::{Path, PathBuf};

use runner::providers::{Profile, Provider};

const WIFI_SECRETS: [&str; 2] = ["WIFI_SSID", "WIFI_PASSWORD"];
const AGENT_TOML: &str = "../../package/agent.toml";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={AGENT_TOML}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    let config: toml::Table = toml::from_str(&std::fs::read_to_string(AGENT_TOML)?)?;
    embed_config(&out, &config)?;
    let profile = configured_provider(&config)?.profile();
    let api_key_variable = api_key_variable(profile)?;
    watch_secrets(api_key_variable, profile.ca_certificate_variable);
    embed_api_key(api_key_variable, profile.ca_certificate_variable);
    embed_ca_certificate(&out, profile.ca_certificate_variable)
}

// The chip cannot run a TOML parser (it needs atomics the C3 lacks), so the config is checked
// and converted to JSON here, and a broken config fails the build instead of the boot.
fn embed_config(out: &Path, config: &toml::Table) -> Result<(), Box<dyn Error>> {
    std::fs::write(out.join("agent.json"), serde_json::to_vec(config)?)?;
    Ok(())
}

fn configured_provider(config: &toml::Table) -> Result<Provider, Box<dyn Error>> {
    let provider = config.get("agent").and_then(|agent| agent.get("provider"));
    match provider {
        Some(name) => Ok(name
            .clone()
            .try_into()
            .map_err(|_| format!("unknown provider {name} in agent.toml"))?),
        None => Ok(Provider::default()),
    }
}

// The firmware can only send an API key, so it embeds the provider's preferred one.
fn api_key_variable(profile: &Profile) -> Result<&'static str, Box<dyn Error>> {
    Ok(profile
        .credentials
        .api_key_variables
        .first()
        .ok_or("the configured provider takes no API key")?)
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
fn embed_ca_certificate(out: &Path, variable: &str) -> Result<(), Box<dyn Error>> {
    let certificate = match std::env::var_os(variable) {
        Some(path) => {
            println!("cargo::rerun-if-changed={}", PathBuf::from(&path).display());
            std::fs::read(&path).map_err(|error| format!("reading {variable}: {error}"))?
        }
        None => Vec::new(),
    };
    std::fs::write(out.join("provider-ca.der"), certificate)?;
    Ok(())
}
