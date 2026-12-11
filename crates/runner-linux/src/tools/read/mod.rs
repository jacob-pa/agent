//! The `read` tool, offered when `[tools.read]` is present, inside its `folder` ("workspace"
//! unless set). The agent is never told where the folder is. Absolute paths and `..` steps that
//! climb above it are refused without touching the disk; any other path is resolved, following
//! symbolic links, and refused unless it ends up inside the folder ([`ConfinedFolder`]). Anything
//! that is neither a regular file nor a folder is refused too.

mod confined;
mod folder;
mod kit;
mod listing;

use std::sync::Arc;

use anyhow::Context;
use llm::conversation::ToolSpec;
use runner::tools::Tool;
use serde_json::{Value, json};

pub use confined::ConfinedFolder;
pub use folder::Folder;
pub use kit::ReadKit;

use crate::tools::input::{positive, string};
use crate::tools::lines::LineWindow;

const READ: &str = "read";
const DEFAULT_LIMIT: usize = 2000;

pub struct ReadTool<F> {
    folder: Arc<F>,
}

#[async_trait::async_trait]
impl<F: Folder> Tool for ReadTool<F> {
    fn spec(&self) -> ToolSpec {
        read_spec()
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let (path, window) = parse_input(input)?;
        let folder = Arc::clone(&self.folder);
        tokio::task::spawn_blocking(move || folder.read(&path, window))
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

fn read_spec() -> ToolSpec {
    ToolSpec {
        name: READ.into(),
        description: "Read a text file, or list a folder (folders end in /), in your working \
            folder. Paths are relative to it; \"\" or \".\" is the folder itself. Lines are \
            numbered; pass offset and limit to read part of a long file."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path of the file or folder."},
                "offset": {"type": "integer", "minimum": 1, "description": "First line to read, from 1. Defaults to 1."},
                "limit": {"type": "integer", "minimum": 1, "description": format!("Most lines to read. Defaults to {DEFAULT_LIMIT}.")},
            },
            "required": ["path"],
        }),
    }
}

fn parse_input(input: &Value) -> anyhow::Result<(String, LineWindow)> {
    let path = string(input, "path")?;
    let window = LineWindow {
        offset: positive(input, "offset", 1)?,
        limit: positive(input, "limit", DEFAULT_LIMIT)?,
    };
    Ok((path.to_owned(), window))
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use folder::FolderSpy;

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
        let error = tool.run(&input).await.unwrap_err().to_string();
        assert!(folder.read.arguments.is_empty());
        error
    }

    #[test]
    fn is_named_read() {
        let (tool, _) = tool();
        assert_eq!(tool.spec().name, "read");
    }

    #[test]
    fn spec_requires_only_the_path() {
        assert_eq!(read_spec().input_schema["required"], json!(["path"]));
    }

    #[tokio::test]
    async fn reads_the_whole_file_by_default() {
        let (tool, folder) = tool();
        let output = tool.run(&json!({"path": "a.txt"})).await.unwrap();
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
        tool.run(&input).await.unwrap();
        assert_eq!(folder.read.arguments, [("a".to_owned(), window(5, 3))]);
    }

    #[tokio::test]
    async fn null_offset_and_limit_mean_the_defaults() {
        let (tool, folder) = tool();
        let input = json!({"path": "a", "offset": null, "limit": null});
        tool.run(&input).await.unwrap();
        assert_eq!(
            folder.read.arguments,
            [("a".to_owned(), window(1, DEFAULT_LIMIT))]
        );
    }

    #[tokio::test]
    async fn folder_errors_are_returned() {
        let (tool, folder) = tool();
        folder.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let error = tool.run(&json!({"path": "x"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no such file");
    }

    #[tokio::test]
    async fn missing_path_is_rejected() {
        assert_eq!(error_for(json!({})).await, "path must be a string");
    }

    #[tokio::test]
    async fn non_string_path_is_rejected() {
        assert_eq!(error_for(json!({"path": 3})).await, "path must be a string");
    }

    #[tokio::test]
    async fn zero_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": 0})).await;
        assert_eq!(error, "offset must be a whole number of at least 1");
    }

    #[tokio::test]
    async fn zero_limit_is_rejected() {
        let error = error_for(json!({"path": "a", "limit": 0})).await;
        assert_eq!(error, "limit must be a whole number of at least 1");
    }

    #[tokio::test]
    async fn negative_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": -2})).await;
        assert_eq!(error, "offset must be a whole number of at least 1");
    }

    #[tokio::test]
    async fn fractional_limit_is_rejected() {
        let error = error_for(json!({"path": "a", "limit": 1.5})).await;
        assert_eq!(error, "limit must be a whole number of at least 1");
    }

    #[tokio::test]
    async fn string_offset_is_rejected() {
        let error = error_for(json!({"path": "a", "offset": "2"})).await;
        assert_eq!(error, "offset must be a whole number of at least 1");
    }
}
