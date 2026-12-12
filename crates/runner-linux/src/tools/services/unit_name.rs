use std::borrow::Cow;

use anyhow::bail;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

const MAX_SERVICE_NAME: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct ServiceName(String);

impl ServiceName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ServiceName {
    type Error = anyhow::Error;

    fn try_from(name: String) -> anyhow::Result<Self> {
        check_service_name(&name)?;
        Ok(Self(name))
    }
}

#[cfg(test)]
impl From<&str> for ServiceName {
    fn from(name: &str) -> Self {
        Self::try_from(name.to_owned()).unwrap()
    }
}

impl std::fmt::Display for ServiceName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl JsonSchema for ServiceName {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "ServiceName".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": MAX_SERVICE_NAME})
    }
}

fn check_service_name(name: &str) -> anyhow::Result<()> {
    if name.is_empty() || name.len() > MAX_SERVICE_NAME {
        bail!("the service name must be 1 to {MAX_SERVICE_NAME} characters long");
    }
    if name.starts_with('-') || !name.chars().all(allowed_in_unit_name) {
        bail!("the service name may only hold letters, digits and : - _ . @ \\");
    }
    Ok(())
}

fn allowed_in_unit_name(character: char) -> bool {
    character.is_ascii_alphanumeric() || ":-_.@\\".contains(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_for(name: &str) -> String {
        check_service_name(name).unwrap_err().to_string()
    }

    #[test]
    fn a_service_name_parses_from_a_valid_string() {
        let name: ServiceName = serde_json::from_value(serde_json::json!("web.service")).unwrap();
        assert_eq!(name.as_str(), "web.service");
        assert_eq!(name.to_string(), "web.service");
    }

    #[test]
    fn a_service_name_refuses_an_invalid_string_while_parsing() {
        let parsed = serde_json::from_value::<ServiceName>(serde_json::json!("--root=/"));
        assert_eq!(
            parsed.unwrap_err().to_string(),
            "the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[test]
    fn the_schema_states_the_length_limits() {
        assert_eq!(ServiceName::schema_name(), "ServiceName");
        assert_eq!(
            runner::tools::input::schema::<ServiceName>(),
            serde_json::json!({"type": "string", "minLength": 1, "maxLength": 256})
        );
    }

    #[test]
    fn unit_names_with_every_allowed_character_pass() {
        assert!(check_service_name("getty@tty1.service").is_ok());
        assert!(check_service_name("a-b_c:d\\x2de").is_ok());
    }

    #[test]
    fn empty_names_are_rejected() {
        assert_eq!(
            error_for(""),
            "the service name must be 1 to 256 characters long"
        );
    }

    #[test]
    fn overlong_names_are_rejected() {
        assert_eq!(
            error_for(&"a".repeat(MAX_SERVICE_NAME + 1)),
            "the service name must be 1 to 256 characters long"
        );
    }

    #[test]
    fn names_that_look_like_options_are_rejected() {
        assert_eq!(
            error_for("--file=/etc/shadow"),
            "the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[test]
    fn globs_spaces_and_paths_are_rejected() {
        for name in ["*", "web?", "[ab]", "a b", "../x", "a/b", "a\nb", "ä"] {
            assert!(check_service_name(name).is_err(), "{name:?}");
        }
    }
}
