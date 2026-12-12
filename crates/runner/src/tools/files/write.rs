use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{YOUR_FILES, check_size, size_text};
use crate::platform::files::{FilePath, Files};
use crate::tools::{Tool, bytes};

pub struct WriteTool<F: 'static> {
    files: &'static F,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteToolConfig {
    #[schemars(description = "The file's path. Missing folders are made.")]
    path: FilePath,
    #[schemars(description = "The whole text of the file.")]
    text: String,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for WriteTool<F> {
    type Input = WriteToolConfig;

    const NAME: &'static str = "file_write";

    fn description(&self) -> String {
        format!(
            "Write a text file, replacing it if it exists. To change part of a file, use \
            file_edit instead. {YOUR_FILES} {}",
            size_text(self.files.limits())
        )
    }

    async fn run(&self, input: WriteToolConfig) -> anyhow::Result<String> {
        check_size(&input.text, self.files.limits())?;
        self.files.write(&input.path, &input.text).await?;
        Ok(format!(
            "Wrote {} ({}).",
            input.path,
            bytes(input.text.len())
        ))
    }
}

impl<F: Files> WriteTool<F> {
    pub fn new(files: &'static F) -> Self {
        Self { files }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use anyhow::anyhow;
    use serde_json::{Value, json};

    use super::super::tests::{files, path};
    use super::*;
    use crate::platform::files::FilesSpy;
    use crate::tools::AnyTool;

    async fn write(files: &'static FilesSpy, input: Value) -> anyhow::Result<String> {
        WriteTool::new(files).call(&input).await
    }

    #[test]
    fn is_named_file_write_and_states_the_size_limit() {
        let spec = WriteTool::new(files()).spec();
        assert_eq!(spec.name, "file_write");
        assert_eq!(spec.input_schema["required"], json!(["path", "text"]));
        assert!(
            spec.description
                .ends_with("A file holds at most 16 bytes of UTF-8 text.")
        );
    }

    #[tokio::test]
    async fn writes_the_text() {
        let files = files();
        let output = write(
            files,
            json!({"path": "site/index.html", "text": "<p>hi</p>"}),
        );
        assert_eq!(output.await.unwrap(), "Wrote site/index.html (9 bytes).");
        assert_eq!(
            files.write.arguments,
            [(path("site/index.html"), "<p>hi</p>".to_string())]
        );
    }

    #[tokio::test]
    async fn a_file_too_large_is_refused_before_writing() {
        let files = files();
        let error = write(files, json!({"path": "a", "text": "x".repeat(17)})).await;
        assert!(error.unwrap_err().to_string().contains("at most 16 bytes"));
        assert!(files.write.arguments.is_empty());
    }

    #[tokio::test]
    async fn errors_are_returned() {
        let files = files();
        files
            .write
            .returns
            .set_fn(|_| Err(anyhow!("the flash is full")));
        let error = write(files, json!({"path": "a", "text": ""}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "the flash is full");
    }

    #[tokio::test]
    async fn an_absolute_path_never_reaches_the_files() {
        let files = files();
        let error = write(files, json!({"path": "/etc/x", "text": ""})).await;
        assert!(
            error
                .unwrap_err()
                .to_string()
                .starts_with("invalid input: invalid path")
        );
        assert!(files.write.arguments.is_empty());
    }
}
