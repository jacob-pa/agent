use std::error::Error;
use std::path::{Path, PathBuf};
use std::{env, fs};

const WIFI_SECRETS: [&str; 2] = ["WIFI_SSID", "WIFI_PASSWORD"];
const AGENT_TOML: &str = "../../package/agent.toml";

struct ProviderSecrets {
    api_key: &'static str,
    ca_certificate: &'static str,
}

const PROVIDERS: [(&str, ProviderSecrets); 3] = [
    (
        "anthropic",
        ProviderSecrets {
            api_key: "ANTHROPIC_API_KEY",
            ca_certificate: "ANTHROPIC_CA_CERT",
        },
    ),
    (
        "openai",
        ProviderSecrets {
            api_key: "OPENAI_API_KEY",
            ca_certificate: "OPENAI_CA_CERT",
        },
    ),
    (
        "gemini",
        ProviderSecrets {
            api_key: "GEMINI_API_KEY",
            ca_certificate: "GEMINI_CA_CERT",
        },
    ),
];

fn main() -> Result<(), Box<dyn Error>> {
    watch_inputs();
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    let config: toml::Table = toml::from_str(&fs::read_to_string(AGENT_TOML)?)?;
    embed_config(&out, &config)?;
    let secrets = provider_secrets(&config)?;
    embed_api_key(secrets);
    embed_ca_certificate(&out, secrets.ca_certificate)
}

fn watch_inputs() {
    println!("cargo::rerun-if-changed={AGENT_TOML}");
    let provider_vars = PROVIDERS
        .iter()
        .flat_map(|(_, secrets)| [secrets.api_key, secrets.ca_certificate]);
    for name in WIFI_SECRETS.into_iter().chain(provider_vars) {
        println!("cargo::rerun-if-env-changed={name}");
    }
}

// The chip cannot run a TOML parser (it needs atomics the C3 lacks), so the config is checked
// and converted to JSON here, and a broken config fails the build instead of the boot.
fn embed_config(out: &Path, config: &toml::Table) -> Result<(), Box<dyn Error>> {
    fs::write(out.join("agent.json"), serde_json::to_vec(config)?)?;
    Ok(())
}

fn provider_secrets(config: &toml::Table) -> Result<&'static ProviderSecrets, Box<dyn Error>> {
    let provider = config
        .get("agent")
        .and_then(|agent| agent.get("provider"))
        .and_then(|provider| provider.as_str())
        .unwrap_or("anthropic");
    PROVIDERS
        .iter()
        .find(|(name, _)| *name == provider)
        .map(|(_, secrets)| secrets)
        .ok_or_else(|| format!("unknown provider `{provider}` in agent.toml").into())
}

// Only the configured provider's key is embedded; an empty value is reported at boot.
fn embed_api_key(secrets: &ProviderSecrets) {
    let key = env::var(secrets.api_key).unwrap_or_default();
    println!("cargo::rustc-env=PROVIDER_API_KEY_NAME={}", secrets.api_key);
    println!("cargo::rustc-env=PROVIDER_API_KEY={key}");
    println!(
        "cargo::rustc-env=PROVIDER_CA_CERT_NAME={}",
        secrets.ca_certificate
    );
}

// Without a CA certificate nothing is embedded, and the device refuses to call the API rather
// than connecting unverified.
fn embed_ca_certificate(out: &Path, variable: &str) -> Result<(), Box<dyn Error>> {
    let certificate = match env::var_os(variable) {
        Some(path) => {
            println!("cargo::rerun-if-changed={}", PathBuf::from(&path).display());
            fs::read(&path).map_err(|error| format!("reading {variable}: {error}"))?
        }
        None => Vec::new(),
    };
    fs::write(out.join("provider-ca.der"), certificate)?;
    Ok(())
}
