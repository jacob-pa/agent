use anyhow::anyhow;

pub struct Secrets {
    pub wifi_ssid: &'static str,
    pub wifi_password: &'static str,
    pub api_key: &'static str,
    pub ca_certificate: &'static [u8],
}

const CA_CERTIFICATE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/anthropic-ca.der"));

pub fn built_in() -> anyhow::Result<Secrets> {
    Ok(Secrets {
        wifi_ssid: required("WIFI_SSID", option_env!("WIFI_SSID"))?,
        wifi_password: required("WIFI_PASSWORD", option_env!("WIFI_PASSWORD"))?,
        api_key: required("ANTHROPIC_API_KEY", option_env!("ANTHROPIC_API_KEY"))?,
        ca_certificate: ca_certificate()?,
    })
}

fn required(name: &str, value: Option<&'static str>) -> anyhow::Result<&'static str> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("{name} was not set when the firmware was built"))
}

fn ca_certificate() -> anyhow::Result<&'static [u8]> {
    if CA_CERTIFICATE.is_empty() {
        return Err(anyhow!(
            "ANTHROPIC_CA_CERT was not set when the firmware was built, so the API cannot be verified"
        ));
    }
    Ok(CA_CERTIFICATE)
}
