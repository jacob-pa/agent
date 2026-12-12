use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use anyhow::anyhow;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

pub const MAX_KEY_BYTES: usize = 64;

// Named notes the agent keeps across restarts. The memory tools check keys, sizes and the key
// count against `limits`, so an implementation only stores what it is given.
#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Memory: crate::MaybeSend + crate::MaybeSync {
    fn limits(&self) -> Limits;
    async fn get(&self, key: &Key) -> anyhow::Result<Option<String>>;
    async fn set(&self, key: &Key, value: &str) -> anyhow::Result<()>;
    async fn delete(&self, key: &Key) -> anyhow::Result<bool>;
    async fn entries(&self) -> anyhow::Result<Vec<Entry>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_keys: Option<usize>,
    pub max_value_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub bytes: usize,
}

// A key is also a relative path on Linux, so it can never climb out of the memory folder.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Key(String);

impl Key {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        match problem(text) {
            None => Ok(Self(text.into())),
            Some(problem) => Err(anyhow!("invalid key \"{text}\": {problem}")),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Key {
    type Error = anyhow::Error;

    fn try_from(text: String) -> anyhow::Result<Self> {
        Self::parse(&text)
    }
}

impl JsonSchema for Key {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Key".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": MAX_KEY_BYTES})
    }
}

impl fmt::Display for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn problem(text: &str) -> Option<String> {
    if text.is_empty() {
        return Some("it is empty".into());
    }
    if text.len() > MAX_KEY_BYTES {
        return Some(format!("it is longer than {MAX_KEY_BYTES} characters"));
    }
    if let Some(character) = text.chars().find(|&character| !allowed(character)) {
        return Some(format!(
            "'{character}' is not allowed; use letters, digits, _ - . and /"
        ));
    }
    if text.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Some("each part between slashes must be non-empty and not . or ..".into());
    }
    None
}

fn allowed(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_for(text: &str) -> String {
        Key::parse(text).unwrap_err().to_string()
    }

    #[test]
    fn accepts_letters_digits_punctuation_and_folders() {
        let key = Key::parse("network/home-ap_2.channel").unwrap();
        assert_eq!(key.as_str(), "network/home-ap_2.channel");
        assert_eq!(format!("{key}"), "network/home-ap_2.channel");
    }

    #[test]
    fn refuses_an_empty_key() {
        assert_eq!(error_for(""), "invalid key \"\": it is empty");
    }

    #[test]
    fn accepts_the_longest_key() {
        assert!(Key::parse(&"k".repeat(MAX_KEY_BYTES)).is_ok());
    }

    #[test]
    fn refuses_a_longer_key() {
        let error = error_for(&"k".repeat(MAX_KEY_BYTES + 1));
        assert!(error.ends_with(": it is longer than 64 characters"));
    }

    #[test]
    fn refuses_other_characters() {
        assert_eq!(
            error_for("a b"),
            "invalid key \"a b\": ' ' is not allowed; use letters, digits, _ - . and /"
        );
        assert!(error_for("é").contains("'é' is not allowed"));
        assert!(error_for("a\\b").contains("'\\' is not allowed"));
    }

    #[test]
    fn refuses_keys_that_could_leave_the_folder_or_name_nothing() {
        for text in ["/a", "a/", "a//b", ".", "..", "a/../b", "./a"] {
            assert!(
                error_for(text)
                    .ends_with("each part between slashes must be non-empty and not . or .."),
                "{text}"
            );
        }
    }

    #[test]
    fn a_key_parses_from_a_valid_string() {
        let key: Key = serde_json::from_value(serde_json::json!("notes/a")).unwrap();
        assert_eq!(key, Key::parse("notes/a").unwrap());
    }

    #[test]
    fn an_invalid_key_is_refused_while_parsing() {
        let parsed = serde_json::from_value::<Key>(serde_json::json!("../x"));
        assert!(
            parsed
                .unwrap_err()
                .to_string()
                .starts_with("invalid key \"../x\"")
        );
    }

    #[test]
    fn the_schema_states_the_length_limits() {
        assert_eq!(Key::schema_name(), "Key");
        assert_eq!(
            crate::tools::input::schema::<Key>(),
            serde_json::json!({"type": "string", "minLength": 1, "maxLength": 64})
        );
    }

    #[test]
    fn dots_inside_a_part_are_fine() {
        assert!(Key::parse("...").is_ok());
        assert!(Key::parse("a/.hidden").is_ok());
    }
}
