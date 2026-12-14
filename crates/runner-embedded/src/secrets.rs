use anyhow::anyhow;

pub struct Secrets {
    pub wifi_ssid: &'static str,
    pub wifi_password: &'static str,
    pub api_key: &'static str,
    pub ca_certificate: &'static [u8],
}

/// What a device needs to join the network, which is all an executor needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifiCredentials {
    pub ssid: &'static str,
    pub password: &'static str,
}

/// The secrets as the firmware's build left them, each possibly missing.
pub struct BuiltIn {
    pub wifi_ssid: Option<&'static str>,
    pub wifi_password: Option<&'static str>,
    pub api_key_name: &'static str,
    pub api_key: &'static str,
    pub ca_certificate_name: &'static str,
    pub ca_certificate: &'static [u8],
}

/// Gathers the secrets the firmware's `build.rs` embedded, as [`BuiltIn`]; see
/// `crates/runner-esp32/build.rs` for the variables it sets.
#[macro_export]
macro_rules! built_in_secrets {
    () => {
        $crate::secrets::BuiltIn {
            wifi_ssid: option_env!("WIFI_SSID"),
            wifi_password: option_env!("WIFI_PASSWORD"),
            api_key_name: env!("PROVIDER_API_KEY_NAME"),
            api_key: env!("PROVIDER_API_KEY"),
            ca_certificate_name: env!("PROVIDER_CA_CERT_NAME"),
            ca_certificate: include_bytes!(concat!(env!("OUT_DIR"), "/provider-ca.der")),
        }
    };
}

impl WifiCredentials {
    pub fn check(
        ssid: Option<&'static str>,
        password: Option<&'static str>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            ssid: required("WIFI_SSID", ssid)?,
            password: required("WIFI_PASSWORD", password)?,
        })
    }
}

impl Secrets {
    pub fn wifi(&self) -> WifiCredentials {
        WifiCredentials {
            ssid: self.wifi_ssid,
            password: self.wifi_password,
        }
    }

    pub fn check(built: BuiltIn) -> anyhow::Result<Self> {
        Ok(Self {
            wifi_ssid: required("WIFI_SSID", built.wifi_ssid)?,
            wifi_password: required("WIFI_PASSWORD", built.wifi_password)?,
            api_key: required(built.api_key_name, Some(built.api_key))?,
            ca_certificate: ca_certificate(built.ca_certificate_name, built.ca_certificate)?,
        })
    }
}

fn required(name: &str, value: Option<&'static str>) -> anyhow::Result<&'static str> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("{name} was not set when the firmware was built"))
}

fn ca_certificate(name: &str, certificate: &'static [u8]) -> anyhow::Result<&'static [u8]> {
    if certificate.is_empty() {
        return Err(anyhow!(
            "{name} was not set when the firmware was built, so the API cannot be verified"
        ));
    }
    Ok(certificate)
}

#[cfg(test)]
mod tests {
    use alloc::string::{String, ToString};

    use super::*;

    fn refusal(built: BuiltIn) -> String {
        Secrets::check(built).err().unwrap().to_string()
    }

    fn built() -> BuiltIn {
        BuiltIn {
            wifi_ssid: Some("home"),
            wifi_password: Some("hunter22"),
            api_key_name: "ANTHROPIC_API_KEY",
            api_key: "sk-test",
            ca_certificate_name: "ANTHROPIC_CA_CERT",
            ca_certificate: b"der",
        }
    }

    #[test]
    fn keeps_every_secret_that_was_set() {
        let secrets = Secrets::check(built()).unwrap();
        assert_eq!(secrets.wifi_ssid, "home");
        assert_eq!(secrets.wifi_password, "hunter22");
        assert_eq!(secrets.api_key, "sk-test");
        assert_eq!(secrets.ca_certificate, b"der");
    }

    #[test]
    fn refuses_a_missing_ssid() {
        let built = BuiltIn {
            wifi_ssid: None,
            ..built()
        };
        assert_eq!(
            refusal(built),
            "WIFI_SSID was not set when the firmware was built"
        );
    }

    #[test]
    fn refuses_an_empty_password() {
        let built = BuiltIn {
            wifi_password: Some(""),
            ..built()
        };
        assert_eq!(
            refusal(built),
            "WIFI_PASSWORD was not set when the firmware was built"
        );
    }

    #[test]
    fn names_the_providers_key_when_it_is_empty() {
        let built = BuiltIn {
            api_key: "",
            ..built()
        };
        assert_eq!(
            refusal(built),
            "ANTHROPIC_API_KEY was not set when the firmware was built"
        );
    }

    #[test]
    fn refuses_to_run_without_a_ca_certificate() {
        let built = BuiltIn {
            ca_certificate: b"",
            ..built()
        };
        assert_eq!(
            refusal(built),
            "ANTHROPIC_CA_CERT was not set when the firmware was built, so the API cannot be verified"
        );
    }

    #[test]
    fn wifi_credentials_need_both_values() {
        let credentials = WifiCredentials::check(Some("home"), Some("hunter22")).unwrap();
        assert_eq!(
            (credentials.ssid, credentials.password),
            ("home", "hunter22")
        );
        let missing = WifiCredentials::check(None, Some("hunter22")).unwrap_err();
        assert_eq!(
            missing.to_string(),
            "WIFI_SSID was not set when the firmware was built"
        );
        let empty = WifiCredentials::check(Some("home"), Some("")).unwrap_err();
        assert_eq!(
            empty.to_string(),
            "WIFI_PASSWORD was not set when the firmware was built"
        );
    }

    #[test]
    fn the_wifi_credentials_are_taken_from_the_secrets() {
        let secrets = Secrets::check(built()).unwrap();
        assert_eq!(
            secrets.wifi(),
            WifiCredentials::check(Some("home"), Some("hunter22")).unwrap()
        );
    }
}
