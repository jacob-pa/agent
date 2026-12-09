use anyhow::anyhow;

pub struct Secrets {
    pub wifi_ssid: &'static str,
    pub wifi_password: &'static str,
    pub api_key: &'static str,
    pub ca_certificate: &'static [u8],
}

const CA_CERTIFICATE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/provider-ca.der"));
const API_KEY_NAME: &str = env!("PROVIDER_API_KEY_NAME");
const CA_CERTIFICATE_NAME: &str = env!("PROVIDER_CA_CERT_NAME");

pub fn built_in() -> anyhow::Result<Secrets> {
    Ok(Secrets {
        wifi_ssid: required("WIFI_SSID", option_env!("WIFI_SSID"))?,
        wifi_password: required("WIFI_PASSWORD", option_env!("WIFI_PASSWORD"))?,
        api_key: required(API_KEY_NAME, Some(env!("PROVIDER_API_KEY")))?,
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
            "{CA_CERTIFICATE_NAME} was not set when the firmware was built, so the API cannot be verified"
        ));
    }
    Ok(CA_CERTIFICATE)
}
