//! The `read` tool, offered when `[tools.read]` names its `folder`. The agent is never told where
//! the folder is. Absolute paths and `..` steps that climb above it are refused without touching
//! the disk; any other path is resolved, following symbolic links, and refused unless it ends up
//! inside the folder ([`ConfinedFolder`]). Anything that is neither a regular file nor a folder is
//! refused too.

mod confined;
mod folder;
mod kit;
mod listing;

use std::sync::Arc;

use anyhow::Context;
use runner::tools::Tool;
use schemars::JsonSchema;
use serde::Deserialize;

pub use confined::ConfinedFolder;
pub use folder::Folder;
pub use kit::ReadKit;

use crate::tools::input::{Count, count_or};
use crate::tools::lines::LineWindow;

const DEFAULT_LIMIT: usize = 2000;

pub struct ReadTool<F> {
    folder: Arc<F>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadToolConfig {
    #[schemars(description = "Relative path of the file or folder.")]
    path: String,
    #[schemars(description = "First line to read, from 1. Defaults to 1.")]
    offset: Option<Count>,
    #[schemars(description = format!("Most lines to read. Defaults to {DEFAULT_LIMIT}."))]
    limit: Option<Count>,
}

#[async_trait::async_trait]
impl<F: Folder> Tool for ReadTool<F> {
    type Input = ReadToolConfig;

    const NAME: &'static str = "read";

    fn description(&self) -> String {
        "Read a text file, or list a folder (folders end in /), in your working folder. Paths are \
         relative to it; \"\" or \".\" is the folder itself. Lines are numbered; pass offset and \
         limit to read part of a long file."
            .into()
    }

    async fn run(&self, input: ReadToolConfig) -> anyhow::Result<String> {
        let window = LineWindow {
            offset: count_or(input.offset, 1),
            limit: count_or(input.limit, DEFAULT_LIMIT),
        };
        let folder = Arc::clone(&self.folder);
        tokio::task::spawn_blocking(move || folder.read(&input.path, window))
            .await
            .context("the read was interrupted")?
    }
}

impl<F: Folder> ReadTool<F> {
    pub fn new(folder: F) -> Self {
        Self {
            folder: Arc::new(folder),
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use folder::FolderSpy;
    use runner::tools::AnyTool;
    use serde_json::{Value, json};

    use super::*;

    fn tool() -> (ReadTool<FolderSpy>, FolderSpy) {
        let folder = FolderSpy::default();
        folder.read.returns.set_fn(|_| Ok("contents".into()));
        (ReadTool::new(folder.clone()), folder)
    }

    fn window(offset: usize, limit: usize) -> LineWindow {
        LineWindow { offset, limit }
    }

    async fn error_for(input: Value) -> String {
        let (tool, folder) = tool();
        let error = tool.call(&input).await.unwrap_err().to_string();
        assert!(folder.read.arguments.is_empty());
        error
    }

    #[test]
    fn the_spec_names_the_tool_and_describes_each_field() {
        let spec = tool().0.spec();
        assert_eq!(spec.name, "read");
        let schema = spec.input_schema;
        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["path"]["type"], "string");
        assert_eq!(schema["properties"]["offset"]["minimum"], 1);
        assert_eq!(
            schema["properties"]["limit"]["description"],
            "Most lines to read. Defaults to 2000."
        );
    }

    #[tokio::test]
    async fn reads_the_whole_file_by_default() {
        let (tool, folder) = tool();
        let output = tool.call(&json!({"path": "a.txt"})).await.unwrap();
        assert_eq!(output, "contents");
        assert_eq!(
            folder.read.arguments,
            [("a.txt".to_owned(), window(1, DEFAULT_LIMIT))]
        );
    }

    #[tokio::test]
    async fn passes_offset_and_limit() {
        let (tool, folder) = tool();
        let input = json!({"path": "a", "offset": 5, "limit": 3});
        tool.call(&input).await.unwrap();
        assert_eq!(folder.read.arguments, [("a".to_owned(), window(5, 3))]);
    }

    #[tokio::test]
    async fn null_offset_and_limit_mean_the_defaults() {
        let (tool, folder) = tool();
        let input = json!({"path": "a", "offset": null, "limit": null});
        tool.call(&input).await.unwrap();
        assert_eq!(
            folder.read.arguments,
            [("a".to_owned(), window(1, DEFAULT_LIMIT))]
        );
    }

    #[tokio::test]
    async fn folder_errors_are_returned() {
        let (tool, folder) = tool();
        folder.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let error = tool.call(&json!({"path": "x"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no such file");
    }

    #[tokio::test]
    async fn missing_path_is_rejected() {
        assert_eq!(
            error_for(json!({})).await,
            "invalid input: missing field `path`"
        );
    }

    #[tokio::test]
    async fn non_string_path_is_rejected() {
        assert_eq!(
            error_for(json!({"path": 3})).await,
            "invalid input: invalid type: integer `3`, expected a string"
        );
    }

    #[tokio::test]
    async fn zero_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": 0})).await;
        assert_eq!(
            error,
            "invalid input: expected a whole number of at least 1, got 0"
        );
    }

    #[tokio::test]
    async fn zero_limit_is_rejected() {
        let error = error_for(json!({"path": "a", "limit": 0})).await;
        assert_eq!(
            error,
            "invalid input: expected a whole number of at least 1, got 0"
        );
    }

    #[tokio::test]
    async fn negative_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": -2})).await;
        assert!(
            error.starts_with("invalid input: invalid value: integer `-2`"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn fractional_limit_is_rejected() {
        let error = error_for(json!({"path": "a", "limit": 1.5})).await;
        assert!(
            error.starts_with("invalid input: invalid type: floating point `1.5`"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn string_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": "2"})).await;
        assert!(
            error.starts_with("invalid input: invalid type: string \"2\""),
            "{error}"
        );
    }

    #[tokio::test]
    async fn unknown_fields_are_rejected() {
        let error = error_for(json!({"path": "a", "follow_links": true})).await;
        assert!(
            error.starts_with("invalid input: unknown field `follow_links`"),
            "{error}"
        );
    }
}
