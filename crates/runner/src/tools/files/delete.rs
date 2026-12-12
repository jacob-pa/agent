use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use schemars::JsonSchema;
use serde::Deserialize;

use super::YOUR_FILES;
use crate::platform::files::{FilePath, Files};
use crate::tools::Tool;

pub struct DeleteTool<F: 'static> {
    files: &'static F,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteToolConfig {
    #[schemars(description = "The file's path.")]
    path: FilePath,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for DeleteTool<F> {
    type Input = DeleteToolConfig;

    const NAME: &'static str = "file_delete";

    fn description(&self) -> String {
        format!("Delete one of your files. A folder goes once it is empty. {YOUR_FILES}")
    }

    async fn run(&self, input: DeleteToolConfig) -> anyhow::Result<String> {
        self.files.delete(&input.path).await?;
        Ok(format!("Deleted {}.", input.path))
    }
}

impl<F: Files> DeleteTool<F> {
    pub fn new(files: &'static F) -> Self {
        Self { files }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use anyhow::anyhow;
    use serde_json::json;

    use super::super::tests::{files, path};
    use super::*;
    use crate::tools::AnyTool;

    #[tokio::test]
    async fn deletes_the_file() {
        let files = files();
        let output = DeleteTool::new(files)
            .call(&json!({"path": "site/a.css"}))
            .await;
        assert_eq!(output.unwrap(), "Deleted site/a.css.");
        assert_eq!(files.delete.arguments, [path("site/a.css")]);
    }

    #[tokio::test]
    async fn errors_are_returned() {
        let files = files();
        files
            .delete
            .returns
            .set_fn(|_| Err(anyhow!("no such file")));
        let error = DeleteTool::new(files).call(&json!({"path": "a"})).await;
        assert_eq!(error.unwrap_err().to_string(), "no such file");
    }

    #[test]
    fn is_named_file_delete() {
        assert_eq!(DeleteTool::new(files()).spec().name, "file_delete");
    }
}
