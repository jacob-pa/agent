use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::net::IpAddr;
use core::time::Duration;

use anyhow::anyhow;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

pub const MAX_HOST_BYTES: usize = 253;
const MAX_LABEL_BYTES: usize = 63;

// Name resolution and ICMP echo, for the network tools. `lookup` returns an IP literal as itself.
#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Network: crate::MaybeSend + crate::MaybeSync {
    async fn lookup(&self, host: &Host) -> anyhow::Result<Vec<IpAddr>>;
    async fn echo(&self, address: IpAddr, timeout: Duration) -> anyhow::Result<Option<Duration>>;
}

// A DNS name or an IP literal, checked so nothing else reaches a resolver.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Host(String);

impl Host {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        match problem(text) {
            None => Ok(Self(text.into())),
            Some(problem) => Err(anyhow!("invalid host \"{text}\": {problem}")),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Host {
    type Error = anyhow::Error;

    fn try_from(text: String) -> anyhow::Result<Self> {
        Self::parse(&text)
    }
}

impl JsonSchema for Host {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Host".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": MAX_HOST_BYTES})
    }
}

impl fmt::Display for Host {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn problem(text: &str) -> Option<String> {
    if text.parse::<IpAddr>().is_ok() {
        return None;
    }
    if text.is_empty() || text.len() > MAX_HOST_BYTES {
        return Some(format!("it must be 1 to {MAX_HOST_BYTES} characters"));
    }
    if let Some(character) = text.chars().find(|&character| !allowed(character)) {
        return Some(format!(
            "'{character}' is not allowed; use a host name or an IP address"
        ));
    }
    let name = text.strip_suffix('.').unwrap_or(text);
    if name
        .split('.')
        .any(|label| !(1..=MAX_LABEL_BYTES).contains(&label.len()))
    {
        return Some(format!(
            "each part between dots must be 1 to {MAX_LABEL_BYTES} characters"
        ));
    }
    None
}

fn allowed(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_for(text: &str) -> String {
        Host::parse(text).unwrap_err().to_string()
    }

    #[test]
    fn accepts_names_and_ip_addresses() {
        for text in [
            "example.com",
            "example.com.",
            "my_host-2",
            "10.0.0.1",
            "::1",
            "fe80::1",
        ] {
            assert_eq!(Host::parse(text).unwrap().as_str(), text);
        }
        assert_eq!(format!("{}", Host::parse("a.b").unwrap()), "a.b");
    }

    #[test]
    fn refuses_an_empty_or_overlong_name() {
        assert_eq!(
            error_for(""),
            "invalid host \"\": it must be 1 to 253 characters"
        );
        let label = "a".repeat(MAX_LABEL_BYTES);
        let longest = [label.as_str(); 4].join(".")[..MAX_HOST_BYTES].to_string();
        assert!(Host::parse(&longest).is_ok());
        assert!(error_for(&format!("{longest}a")).ends_with("it must be 1 to 253 characters"));
    }

    #[test]
    fn refuses_other_characters() {
        assert_eq!(
            error_for("a b"),
            "invalid host \"a b\": ' ' is not allowed; use a host name or an IP address"
        );
        assert!(error_for("-o;x").contains("';' is not allowed"));
        assert!(error_for("1::x").contains("':' is not allowed"));
    }

    #[test]
    fn refuses_empty_or_overlong_labels() {
        let long_label = "a".repeat(MAX_LABEL_BYTES + 1);
        for text in [".", "a..b", ".a", "a..", long_label.as_str()] {
            assert!(
                error_for(text).ends_with("each part between dots must be 1 to 63 characters"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_host_parses_from_a_valid_string() {
        let host: Host = serde_json::from_value(serde_json::json!("a.b")).unwrap();
        assert_eq!(host, Host::parse("a.b").unwrap());
        let refused = serde_json::from_value::<Host>(serde_json::json!("a b"));
        assert!(refused.unwrap_err().to_string().starts_with("invalid host"));
    }

    #[test]
    fn the_schema_states_the_length_limits() {
        assert_eq!(Host::schema_name(), "Host");
        assert_eq!(
            crate::tools::input::schema::<Host>(),
            serde_json::json!({"type": "string", "minLength": 1, "maxLength": 253})
        );
    }
}
