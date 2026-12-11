use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use schemars::JsonSchema;
use serde::Deserialize;

use super::YOUR_FILES;
use crate::platform::files::{EntryKind, FileEntry, Files, Folder};
use crate::tools::{Tool, bytes};

const MAX_SHOWN: usize = 1000;

pub struct ListTool<F: 'static> {
    files: &'static F,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListToolConfig {
    #[schemars(
        description = "The folder to list. Leave it out, or give \"\", for the top folder."
    )]
    folder: Option<Folder>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for ListTool<F> {
    type Input = ListToolConfig;

    const NAME: &'static str = "file_list";

    fn description(&self) -> String {
        format!(
            "List a folder of your files: each file with its size, and each folder ending in /. \
            {YOUR_FILES}"
        )
    }

    async fn run(&self, input: ListToolConfig) -> anyhow::Result<String> {
        let folder = input.folder.unwrap_or_default();
        let mut entries = self.files.list(&folder).await?;
        if entries.is_empty() {
            return Ok(format!("{folder} is empty."));
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(listing(&entries))
    }
}

impl<F: Files> ListTool<F> {
    pub fn new(files: &'static F) -> Self {
        Self { files }
    }
}

fn listing(entries: &[FileEntry]) -> String {
    let mut lines: Vec<String> = entries.iter().take(MAX_SHOWN).map(line).collect();
    if entries.len() > MAX_SHOWN {
        lines.push(format!(
            "(and {} more not shown)",
            entries.len() - MAX_SHOWN
        ));
    }
    lines.join("\n")
}

fn line(entry: &FileEntry) -> String {
    let name = entry.name.replace('\n', "\\n");
    match entry.kind {
        EntryKind::File { bytes: count } => format!("{name} ({})", bytes(count as usize)),
        EntryKind::Folder => format!("{name}/"),
        EntryKind::Other => format!("{name} (neither a file nor a folder)"),
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use anyhow::anyhow;
    use serde_json::json;

    use super::super::tests::files;
    use super::*;
    use crate::platform::files::FilesSpy;
    use crate::tools::AnyTool;

    fn file(name: &str, count: u64) -> FileEntry {
        FileEntry {
            name: name.into(),
            kind: EntryKind::File { bytes: count },
        }
    }

    fn entry(name: &str, kind: EntryKind) -> FileEntry {
        FileEntry {
            name: name.into(),
            kind,
        }
    }

    fn listing_of(entries: Vec<FileEntry>) -> &'static FilesSpy {
        let files = files();
        files.list.returns.set_fn(move |_| Ok(entries.clone()));
        files
    }

    async fn list(files: &'static FilesSpy, input: serde_json::Value) -> anyhow::Result<String> {
        ListTool::new(files).call(&input).await
    }

    #[test]
    fn is_named_file_list_and_needs_nothing() {
        let spec = ListTool::new(files()).spec();
        assert_eq!(spec.name, "file_list");
        assert!(spec.input_schema.get("required").is_none());
    }

    #[tokio::test]
    async fn lists_files_with_sizes_and_folders_with_a_slash_in_order() {
        let files = listing_of(vec![
            file("b.txt", 1),
            entry("site", EntryKind::Folder),
            file("a.html", 120),
            entry("pipe", EntryKind::Other),
        ]);
        let output = list(files, json!({})).await.unwrap();
        assert_eq!(
            output,
            "a.html (120 bytes)\nb.txt (1 byte)\npipe (neither a file nor a folder)\nsite/"
        );
        assert_eq!(files.list.arguments, [Folder::TOP]);
    }

    #[tokio::test]
    async fn lists_the_named_folder() {
        let files = listing_of(vec![file("index.html", 3)]);
        list(files, json!({"folder": "site/"})).await.unwrap();
        assert_eq!(files.list.arguments, [Folder::parse("site").unwrap()]);
    }

    #[tokio::test]
    async fn an_empty_folder_says_so() {
        let output = list(listing_of(vec![]), json!({"folder": "site"})).await;
        assert_eq!(output.unwrap(), "site/ is empty.");
        let output = list(listing_of(vec![]), json!({"folder": null})).await;
        assert_eq!(output.unwrap(), "the top folder is empty.");
    }

    #[tokio::test]
    async fn newlines_in_names_are_escaped() {
        let output = list(listing_of(vec![file("a\nb", 0)]), json!({})).await;
        assert_eq!(output.unwrap(), "a\\nb (0 bytes)");
    }

    #[tokio::test]
    async fn long_listings_are_cut_short() {
        let entries = (0..MAX_SHOWN + 2)
            .map(|number| file(&format!("{number:05}"), 0))
            .collect();
        let output = list(listing_of(entries), json!({})).await.unwrap();
        assert_eq!(output.lines().count(), MAX_SHOWN + 1);
        assert!(output.ends_with("\n(and 2 more not shown)"));
    }

    #[tokio::test]
    async fn errors_are_returned() {
        let files = files();
        files
            .list
            .returns
            .set_fn(|_| Err(anyhow!("no such folder")));
        let error = list(files, json!({"folder": "x"})).await.unwrap_err();
        assert_eq!(error.to_string(), "no such folder");
    }

    #[tokio::test]
    async fn a_folder_that_climbs_out_never_reaches_the_files() {
        let files = files();
        let error = list(files, json!({"folder": "../x"})).await.unwrap_err();
        assert!(error.to_string().starts_with("invalid input: invalid path"));
        assert!(files.list.arguments.is_empty());
    }
}
