mod confined;
mod folder;
mod lines;
mod listing;

use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use runner::conversation::ToolSpec;
use runner::tools::Tools;
use serde_json::{Value, json};

pub use confined::ConfinedFolder;
pub use folder::Folder;
use lines::LineWindow;

const READ: &str = "read";
const DEFAULT_LIMIT: usize = 2000;

pub struct ReadTool {
    folder: Arc<dyn Folder>,
}

#[async_trait::async_trait]
impl Tools for ReadTool {
    fn definitions(&self) -> Vec<ToolSpec> {
        vec![read_spec()]
    }

    async fn run(&self, name: &str, input: &Value) -> anyhow::Result<String> {
        if name != READ {
            bail!("unknown tool: {name}");
        }
        let (path, window) = parse_input(input)?;
        let folder = Arc::clone(&self.folder);
        tokio::task::spawn_blocking(move || folder.read(&path, window))
            .await
            .context("the read was interrupted")?
    }
}

impl ReadTool {
    pub fn new(folder: Arc<dyn Folder>) -> Self {
        Self { folder }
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
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("path must be a string"))?;
    let window = LineWindow {
        offset: positive(input, "offset", 1)?,
        limit: positive(input, "limit", DEFAULT_LIMIT)?,
    };
    Ok((path.to_owned(), window))
}

fn positive(input: &Value, field: &str, default: usize) -> anyhow::Result<usize> {
    match input.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|&number| number >= 1)
            .and_then(|number| usize::try_from(number).ok())
            .ok_or_else(|| anyhow!("{field} must be a whole number of at least 1")),
    }
}

#[cfg(test)]
mod tests {
    use folder::FolderSpy;

    use super::*;

    fn tool() -> (ReadTool, FolderSpy) {
        let folder = FolderSpy::default();
        folder.read.returns.set_fn(|_| Ok("contents".into()));
        (ReadTool::new(Arc::new(folder.clone())), folder)
    }

    fn window(offset: usize, limit: usize) -> LineWindow {
        LineWindow { offset, limit }
    }

    async fn error_for(input: Value) -> String {
        let (tool, folder) = tool();
        let error = tool.run(READ, &input).await.unwrap_err().to_string();
        assert!(folder.read.arguments.is_empty());
        error
    }

    #[test]
    fn offers_only_the_read_tool() {
        let (tool, _) = tool();
        let names: Vec<String> = tool.definitions().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["read"]);
    }

    #[test]
    fn spec_requires_only_the_path() {
        assert_eq!(read_spec().input_schema["required"], json!(["path"]));
    }

    #[tokio::test]
    async fn reads_the_whole_file_by_default() {
        let (tool, folder) = tool();
        let output = tool.run(READ, &json!({"path": "a.txt"})).await.unwrap();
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
        tool.run(READ, &input).await.unwrap();
        assert_eq!(folder.read.arguments, [("a".to_owned(), window(5, 3))]);
    }

    #[tokio::test]
    async fn null_offset_and_limit_mean_the_defaults() {
        let (tool, folder) = tool();
        let input = json!({"path": "a", "offset": null, "limit": null});
        tool.run(READ, &input).await.unwrap();
        assert_eq!(
            folder.read.arguments,
            [("a".to_owned(), window(1, DEFAULT_LIMIT))]
        );
    }

    #[tokio::test]
    async fn folder_errors_are_returned() {
        let (tool, folder) = tool();
        folder.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let error = tool.run(READ, &json!({"path": "x"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no such file");
    }

    #[tokio::test]
    async fn other_tool_names_are_unknown() {
        let (tool, folder) = tool();
        let error = tool.run("write", &json!({"path": "x"})).await.unwrap_err();
        assert_eq!(error.to_string(), "unknown tool: write");
        assert!(folder.read.arguments.is_empty());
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
