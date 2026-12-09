use std::error::Error;
use std::path::{Path, PathBuf};
use std::{env, fs};

const BUILD_SECRETS: [&str; 3] = ["WIFI_SSID", "WIFI_PASSWORD", "ANTHROPIC_API_KEY"];
const CA_CERTIFICATE: &str = "ANTHROPIC_CA_CERT";
const AGENT_TOML: &str = "../../package/agent.toml";

fn main() -> Result<(), Box<dyn Error>> {
    for name in BUILD_SECRETS.iter().chain([&CA_CERTIFICATE]) {
        println!("cargo::rerun-if-env-changed={name}");
    }
    println!("cargo::rerun-if-changed={AGENT_TOML}");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    embed_config(&out)?;
    embed_ca_certificate(&out)
}

// The chip cannot run a TOML parser (it needs atomics the C3 lacks), so the config is checked
// and converted to JSON here, and a broken config fails the build instead of the boot.
fn embed_config(out: &Path) -> Result<(), Box<dyn Error>> {
    let config: toml::Table = toml::from_str(&fs::read_to_string(AGENT_TOML)?)?;
    fs::write(out.join("agent.json"), serde_json::to_vec(&config)?)?;
    Ok(())
}

// Without ANTHROPIC_CA_CERT nothing is embedded, and the device refuses to call the API rather
// than connecting unverified.
fn embed_ca_certificate(out: &Path) -> Result<(), Box<dyn Error>> {
    let certificate = match env::var_os(CA_CERTIFICATE) {
        Some(path) => {
            println!("cargo::rerun-if-changed={}", PathBuf::from(&path).display());
            fs::read(&path).map_err(|error| format!("reading {CA_CERTIFICATE}: {error}"))?
        }
        None => Vec::new(),
    };
    fs::write(out.join("anthropic-ca.der"), certificate)?;
    Ok(())
}
