use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use anyhow::anyhow;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;

pub const MAX_PATH_BYTES: usize = 128;

// Text files the agent writes and reads, in a folder on Linux and in flash on the ESP32. The file
// tools check paths and sizes against `limits`, so an implementation only stores what it is given.
#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Files: crate::MaybeSend + crate::MaybeSync {
    fn limits(&self) -> FileLimits;
    async fn read(&self, path: &FilePath) -> anyhow::Result<Vec<u8>>;
    async fn write(&self, path: &FilePath, text: &str) -> anyhow::Result<()>;
    async fn delete(&self, path: &FilePath) -> anyhow::Result<()>;
    async fn list(&self, folder: &Folder) -> anyhow::Result<Vec<FileEntry>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileLimits {
    pub max_file_bytes: usize,
    pub max_read_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File { bytes: u64 },
    Folder,
    Other,
}

// No part is empty, `.` or `..`, so a path can never climb out of the folder it is joined to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct FilePath(String);

impl FilePath {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        match path_problem(text) {
            None => Ok(Self(text.into())),
            Some(problem) => Err(anyhow!("invalid path \"{text}\": {problem}")),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parts(&self) -> core::str::Split<'_, char> {
        self.0.split('/')
    }

    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or_default()
    }

    pub fn extension(&self) -> Option<&str> {
        let name = self.file_name();
        name.rfind('.')
            .filter(|&dot| dot > 0)
            .map(|dot| &name[dot + 1..])
    }
}

impl TryFrom<String> for FilePath {
    type Error = anyhow::Error;

    fn try_from(text: String) -> anyhow::Result<Self> {
        Self::parse(&text)
    }
}

impl JsonSchema for FilePath {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "FilePath".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "minLength": 1, "maxLength": MAX_PATH_BYTES})
    }
}

impl fmt::Display for FilePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn path_problem(text: &str) -> Option<String> {
    if text.is_empty() {
        return Some("it is empty".into());
    }
    if text.len() > MAX_PATH_BYTES {
        return Some(format!("it is longer than {MAX_PATH_BYTES} bytes"));
    }
    if text.starts_with('/') {
        return Some("use a path relative to the top folder, without a leading /".into());
    }
    if text.chars().any(char::is_control) {
        return Some("it holds a control character".into());
    }
    if text.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Some("each part between slashes must be non-empty and not . or ..".into());
    }
    None
}

/// A folder: the top folder, or a path to one below it.
#[derive(Clone, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct Folder(Option<FilePath>);

impl Folder {
    pub const TOP: Self = Self(None);

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let trimmed = text.trim_end_matches('/');
        match trimmed {
            "" | "." => Ok(Self::TOP),
            _ => FilePath::parse(trimmed).map(|path| Self(Some(path))),
        }
    }

    pub fn path(&self) -> Option<&FilePath> {
        self.0.as_ref()
    }

    pub fn join(&self, relative: &str) -> anyhow::Result<FilePath> {
        match &self.0 {
            None => FilePath::parse(relative),
            Some(folder) => FilePath::parse(&format!("{folder}/{relative}")),
        }
    }

    pub fn prefix(&self) -> String {
        self.0
            .as_ref()
            .map_or_else(String::new, |path| format!("{path}/"))
    }
}

impl TryFrom<String> for Folder {
    type Error = anyhow::Error;

    fn try_from(text: String) -> anyhow::Result<Self> {
        Self::parse(&text)
    }
}

impl JsonSchema for Folder {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Folder".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "maxLength": MAX_PATH_BYTES})
    }
}

impl fmt::Display for Folder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            None => formatter.write_str("the top folder"),
            Some(path) => write!(formatter, "{path}/"),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn error_for(text: &str) -> String {
        FilePath::parse(text).unwrap_err().to_string()
    }

    fn path(text: &str) -> FilePath {
        FilePath::parse(text).unwrap()
    }

    #[test]
    fn accepts_nested_paths_with_any_printable_characters() {
        let path = path("site/My Page é.html");
        assert_eq!(path.as_str(), "site/My Page é.html");
        assert_eq!(format!("{path}"), "site/My Page é.html");
        assert_eq!(path.parts().collect::<Vec<_>>(), ["site", "My Page é.html"]);
    }

    #[test]
    fn refuses_an_empty_path() {
        assert_eq!(error_for(""), "invalid path \"\": it is empty");
    }

    #[test]
    fn accepts_the_longest_path_and_refuses_a_longer_one() {
        assert!(FilePath::parse(&"p".repeat(MAX_PATH_BYTES)).is_ok());
        assert!(error_for(&"p".repeat(MAX_PATH_BYTES + 1)).ends_with("longer than 128 bytes"));
    }

    #[test]
    fn refuses_an_absolute_path() {
        assert!(error_for("/etc/passwd").ends_with("without a leading /"));
    }

    #[test]
    fn refuses_control_characters() {
        for text in ["a\nb", "a\0", "\tx"] {
            assert!(
                error_for(text).ends_with("it holds a control character"),
                "{text}"
            );
        }
    }

    #[test]
    fn refuses_paths_that_could_climb_out_or_name_nothing() {
        for text in ["a/", "a//b", ".", "..", "a/../b", "./a", "a/."] {
            assert!(
                error_for(text).ends_with("must be non-empty and not . or .."),
                "{text}"
            );
        }
    }

    #[test]
    fn the_file_name_is_the_last_part() {
        assert_eq!(path("a/b/c.txt").file_name(), "c.txt");
        assert_eq!(path("c").file_name(), "c");
    }

    #[test]
    fn the_extension_follows_the_last_dot_of_the_name() {
        assert_eq!(path("a.b/page.min.JS").extension(), Some("JS"));
        assert_eq!(path("a.b/README").extension(), None);
        assert_eq!(path(".hidden").extension(), None);
    }

    #[test]
    fn a_path_parses_from_json_and_states_its_limits() {
        assert_eq!(
            serde_json::from_value::<FilePath>(json!("a/b")).unwrap(),
            path("a/b")
        );
        assert!(serde_json::from_value::<FilePath>(json!("../x")).is_err());
        assert_eq!(FilePath::schema_name(), "FilePath");
        assert_eq!(
            crate::tools::input::schema::<FilePath>(),
            json!({"type": "string", "minLength": 1, "maxLength": 128})
        );
    }

    #[test]
    fn the_top_folder_has_several_spellings() {
        for text in ["", ".", "/", "./"] {
            assert_eq!(Folder::parse(text).unwrap(), Folder::TOP, "{text}");
        }
        assert_eq!(Folder::TOP.path(), None);
        assert_eq!(Folder::default(), Folder::TOP);
    }

    #[test]
    fn a_folder_may_end_in_a_slash() {
        let folder = Folder::parse("site/").unwrap();
        assert_eq!(folder.path(), Some(&path("site")));
        assert_eq!(format!("{folder}"), "site/");
        assert_eq!(format!("{}", Folder::TOP), "the top folder");
    }

    #[test]
    fn a_bad_folder_is_refused() {
        assert!(Folder::parse("../x").is_err());
        assert!(serde_json::from_value::<Folder>(json!("/etc")).is_err());
    }

    #[test]
    fn joins_a_relative_path_onto_a_folder() {
        assert_eq!(Folder::TOP.join("a.html").unwrap(), path("a.html"));
        let site = Folder::parse("site").unwrap();
        assert_eq!(site.join("b/c.css").unwrap(), path("site/b/c.css"));
        assert!(site.join("../x").is_err());
    }

    #[test]
    fn the_prefix_of_a_folder_ends_in_a_slash() {
        assert_eq!(Folder::TOP.prefix(), "");
        assert_eq!(Folder::parse("a/b").unwrap().prefix(), "a/b/");
    }

    #[test]
    fn a_folder_parses_from_json_and_states_its_limit() {
        assert_eq!(
            serde_json::from_value::<Folder>(json!("")).unwrap(),
            Folder::TOP
        );
        assert_eq!(Folder::schema_name(), "Folder");
        assert_eq!(
            crate::tools::input::schema::<Folder>(),
            json!({"type": "string", "maxLength": 128})
        );
    }
}
