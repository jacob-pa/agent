use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use anyhow::{anyhow, bail};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{YOUR_FILES, check_size, size_text};
use crate::platform::files::{FilePath, Files};
use crate::tools::{Tool, bytes};

pub struct EditTool<F: 'static> {
    files: &'static F,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditToolConfig {
    #[schemars(description = "The file's path.")]
    path: FilePath,
    #[schemars(description = "The exact text to replace, as it is in the file.")]
    old_text: String,
    #[schemars(description = "The text to put in its place.")]
    new_text: String,
    #[schemars(
        description = "Replace every occurrence instead of exactly one. Defaults to false."
    )]
    replace_all: Option<bool>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for EditTool<F> {
    type Input = EditToolConfig;

    const NAME: &'static str = "file_edit";

    fn description(&self) -> String {
        format!(
            "Change part of a text file by replacing old_text with new_text. old_text must occur \
            exactly once, unless replace_all is true; include surrounding lines to make it \
            unique. {YOUR_FILES} {}",
            size_text(self.files.limits())
        )
    }

    async fn run(&self, input: EditToolConfig) -> anyhow::Result<String> {
        let content = self.files.read(&input.path).await?;
        let text = String::from_utf8(content).map_err(|_| {
            anyhow!(
                "{} is not UTF-8 text; rewrite it with file_write",
                input.path
            )
        })?;
        let count = occurrences(&text, &input)?;
        let edited = text.replace(&input.old_text, &input.new_text);
        check_size(&edited, self.files.limits())?;
        self.files.write(&input.path, &edited).await?;
        Ok(format!(
            "Edited {}: replaced {} ({} now).",
            input.path,
            times(count),
            bytes(edited.len())
        ))
    }
}

impl<F: Files> EditTool<F> {
    pub fn new(files: &'static F) -> Self {
        Self { files }
    }
}

fn occurrences(text: &str, input: &EditToolConfig) -> anyhow::Result<usize> {
    if input.old_text.is_empty() {
        bail!("old_text is empty; to write a whole file use file_write");
    }
    let count = text.matches(&input.old_text).count();
    match (count, input.replace_all.unwrap_or(false)) {
        (0, _) => bail!("old_text does not occur in {}", input.path),
        (1, _) | (_, true) => Ok(count),
        (_, false) => bail!(
            "old_text occurs {count} times in {}; include more of the text around it to pick one, \
            or set replace_all",
            input.path
        ),
    }
}

fn times(count: usize) -> String {
    match count {
        1 => "1 occurrence".into(),
        _ => format!("{count} occurrences"),
    }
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

    async fn edit(files: &'static FilesSpy, input: Value) -> anyhow::Result<String> {
        EditTool::new(files).call(&input).await
    }

    fn written(files: &FilesSpy) -> Vec<(FilePath, String)> {
        files.write.arguments.get().to_vec()
    }

    #[test]
    fn is_named_file_edit_and_needs_the_path_and_both_texts() {
        let spec = EditTool::new(files()).spec();
        assert_eq!(spec.name, "file_edit");
        assert_eq!(
            spec.input_schema["required"],
            json!(["path", "old_text", "new_text"])
        );
    }

    #[tokio::test]
    async fn replaces_the_one_occurrence() {
        let files = holding("<p>old</p>");
        let output = edit(
            files,
            json!({"path": "a.html", "old_text": "old", "new_text": "new"}),
        );
        assert_eq!(
            output.await.unwrap(),
            "Edited a.html: replaced 1 occurrence (10 bytes now)."
        );
        assert_eq!(written(files), [(path("a.html"), "<p>new</p>".to_string())]);
    }

    #[tokio::test]
    async fn several_occurrences_are_refused_unless_all_are_replaced() {
        let files = holding("a a a");
        let input = json!({"path": "f", "old_text": "a", "new_text": "b"});
        let error = edit(files, input).await.unwrap_err().to_string();
        assert!(
            error.starts_with("old_text occurs 3 times in f;"),
            "{error}"
        );
        assert!(written(files).is_empty());
        let input = json!({"path": "f", "old_text": "a", "new_text": "b", "replace_all": true});
        assert_eq!(
            edit(files, input).await.unwrap(),
            "Edited f: replaced 3 occurrences (5 bytes now)."
        );
        assert_eq!(written(files), [(path("f"), "b b b".to_string())]);
    }

    #[tokio::test]
    async fn missing_text_is_refused() {
        let files = holding("abc");
        let error = edit(files, json!({"path": "f", "old_text": "x", "new_text": ""})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "old_text does not occur in f"
        );
        assert!(written(files).is_empty());
    }

    #[tokio::test]
    async fn empty_old_text_is_refused() {
        let files = holding("abc");
        let error = edit(files, json!({"path": "f", "old_text": "", "new_text": "x"})).await;
        assert!(
            error
                .unwrap_err()
                .to_string()
                .starts_with("old_text is empty")
        );
    }

    #[tokio::test]
    async fn an_edit_that_makes_the_file_too_large_is_refused() {
        let files = holding("abc");
        let input = json!({"path": "f", "old_text": "b", "new_text": "x".repeat(20)});
        let error = edit(files, input).await.unwrap_err();
        assert!(error.to_string().contains("at most 16 bytes"));
        assert!(written(files).is_empty());
    }

    #[tokio::test]
    async fn a_file_that_is_not_utf8_is_refused() {
        let files = files();
        files.read.returns.set_fn(|_| Ok(vec![0xff]));
        let error = edit(
            files,
            json!({"path": "f", "old_text": "a", "new_text": "b"}),
        )
        .await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "f is not UTF-8 text; rewrite it with file_write"
        );
    }

    #[tokio::test]
    async fn read_and_write_errors_are_returned() {
        let files = files();
        files.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let input = json!({"path": "f", "old_text": "a", "new_text": "b"});
        assert_eq!(
            edit(files, input.clone()).await.unwrap_err().to_string(),
            "no such file"
        );
        let files = holding("a");
        files.write.returns.set_fn(|_| Err(anyhow!("full")));
        assert_eq!(edit(files, input).await.unwrap_err().to_string(), "full");
    }
}
