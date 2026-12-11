use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use anyhow::bail;
use schemars::JsonSchema;
use serde::Deserialize;

use super::YOUR_FILES;
use super::lines::{LineWindow, render_window};
use crate::platform::files::{FilePath, Files};
use crate::tools::Tool;
use crate::tools::input::WholeNumber;

const DEFAULT_LIMIT: usize = 2000;

type Count = WholeNumber<1, { u32::MAX as u64 }>;

pub struct ReadTool<F: 'static> {
    files: &'static F,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadToolConfig {
    #[schemars(description = "The file's path.")]
    path: FilePath,
    #[schemars(description = "First line to read, from 1. Defaults to 1.")]
    offset: Option<Count>,
    #[schemars(description = format!("Most lines to read. Defaults to {DEFAULT_LIMIT}."))]
    limit: Option<Count>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for ReadTool<F> {
    type Input = ReadToolConfig;

    const NAME: &'static str = "file_read";

    fn description(&self) -> String {
        format!(
            "Read one of your text files. Lines are numbered; pass offset and limit to read part \
            of a long file. {YOUR_FILES}"
        )
    }

    async fn run(&self, input: ReadToolConfig) -> anyhow::Result<String> {
        let content = self.files.read(&input.path).await?;
        if content.contains(&0) {
            bail!("this is a binary file, not text");
        }
        let window = LineWindow {
            offset: count_or(input.offset, 1),
            limit: count_or(input.limit, DEFAULT_LIMIT),
        };
        let text = String::from_utf8_lossy(&content);
        Ok(render_window(
            &text,
            window,
            self.files.limits().max_read_bytes,
        ))
    }
}

impl<F: Files> ReadTool<F> {
    pub fn new(files: &'static F) -> Self {
        Self { files }
    }
}

fn count_or(count: Option<Count>, default: usize) -> usize {
    count.map_or(default, |count| count.get() as usize)
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use anyhow::anyhow;
    use serde_json::{Value, json};

    use super::super::tests::{files, holding, path};
    use super::*;
    use crate::platform::files::FilesSpy;
    use crate::tools::AnyTool;

    async fn read(files: &'static FilesSpy, input: Value) -> anyhow::Result<String> {
        ReadTool::new(files).call(&input).await
    }

    #[test]
    fn is_named_file_read_and_describes_each_field() {
        let schema = ReadTool::new(files()).spec().input_schema;
        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(schema["properties"]["offset"]["minimum"], 1);
        assert_eq!(
            schema["properties"]["limit"]["description"],
            "Most lines to read. Defaults to 2000."
        );
    }

    #[tokio::test]
    async fn reads_the_whole_file_with_numbered_lines() {
        let files = holding("a\nb\n");
        let output = read(files, json!({"path": "site/a.txt"})).await.unwrap();
        assert_eq!(output, "     1\ta\n     2\tb\n");
        assert_eq!(files.read.arguments, [path("site/a.txt")]);
    }

    #[tokio::test]
    async fn reads_part_of_a_file() {
        let output = read(
            holding("a\nb\nc\n"),
            json!({"path": "a", "offset": 2, "limit": 1}),
        );
        assert_eq!(
            output.await.unwrap(),
            "     2\tb\n(more follows: continue at offset 3)\n"
        );
    }

    #[tokio::test]
    async fn the_output_is_capped_by_the_files_read_limit() {
        let output = read(holding("x".repeat(100).leak()), json!({"path": "a"}));
        assert!(output.await.unwrap().ends_with(" … (line cut short)\n"));
    }

    #[tokio::test]
    async fn invalid_utf8_is_replaced() {
        let files = files();
        files.read.returns.set_fn(|_| Ok(vec![b'a', 0xff, b'\n']));
        let output = read(files, json!({"path": "a"})).await.unwrap();
        assert_eq!(output, "     1\ta\u{fffd}\n");
    }

    #[tokio::test]
    async fn binary_files_are_refused() {
        let error = read(holding("a\0b"), json!({"path": "a"}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "this is a binary file, not text");
    }

    #[tokio::test]
    async fn errors_are_returned() {
        let files = files();
        files.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let error = read(files, json!({"path": "a"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no such file");
    }

    #[tokio::test]
    async fn a_zero_offset_never_reaches_the_files() {
        let files = holding("a");
        let error = read(files, json!({"path": "a", "offset": 0}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("from 1 to"), "{error}");
        assert!(files.read.arguments.is_empty());
    }
}
