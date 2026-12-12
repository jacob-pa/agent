//! The file tools: list, read, write, edit and delete text files through the [`Files`] port, and
//! serve a folder of them as a website through [`Sites`]. A read-only kit gets only list and read.

mod delete;
mod edit;
mod lines;
mod list;
mod read;
mod serve;
mod write;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::bail;

use crate::platform::files::{FileLimits, Files};
use crate::sites::Sites;
use crate::tools::{AnyTool, bytes};

pub use delete::DeleteTool;
pub use edit::EditTool;
pub use list::ListTool;
pub use read::ReadTool;
pub use serve::{ServeTool, UnserveTool};
pub use write::WriteTool;

const YOUR_FILES: &str = "Your files are text files in a folder of their own that survives \
    restarts. Paths are relative to its top folder, with / between folders, as in site/index.html.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

pub fn file_tools<F: Files + 'static>(files: &'static F, access: Access) -> Vec<Box<dyn AnyTool>> {
    let mut tools: Vec<Box<dyn AnyTool>> = alloc::vec![
        Box::new(ListTool::new(files)),
        Box::new(ReadTool::new(files))
    ];
    if access == Access::ReadWrite {
        tools.push(Box::new(WriteTool::new(files)));
        tools.push(Box::new(EditTool::new(files)));
        tools.push(Box::new(DeleteTool::new(files)));
    }
    tools
}

pub fn site_tools<F: Files + 'static>(
    files: &'static F,
    sites: &'static Sites,
) -> Vec<Box<dyn AnyTool>> {
    if sites.ports().is_empty() {
        return Vec::new();
    }
    alloc::vec![
        Box::new(ServeTool::new(files, sites)),
        Box::new(UnserveTool::new(sites)),
    ]
}

fn check_size(text: &str, limits: FileLimits) -> anyhow::Result<()> {
    if text.len() > limits.max_file_bytes {
        bail!(
            "the file would be {}, but a file holds at most {}",
            bytes(text.len()),
            bytes(limits.max_file_bytes)
        );
    }
    Ok(())
}

fn size_text(limits: FileLimits) -> String {
    format!(
        "A file holds at most {} of UTF-8 text.",
        bytes(limits.max_file_bytes)
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::platform::files::{FilePath, FilesSpy};

    pub const LIMITS: FileLimits = FileLimits {
        max_file_bytes: 16,
        max_read_bytes: 64,
    };

    pub fn files() -> &'static FilesSpy {
        let files = FilesSpy::default();
        files.limits.returns.set_fn(|()| LIMITS);
        files.write.returns.set_fn(|_| Ok(()));
        files.delete.returns.set_fn(|_| Ok(()));
        crate::leak(files)
    }

    pub fn holding(text: &'static str) -> &'static FilesSpy {
        let files = files();
        files
            .read
            .returns
            .set_fn(move |_| Ok(text.as_bytes().to_vec()));
        files
    }

    pub fn path(text: &str) -> FilePath {
        FilePath::parse(text).unwrap()
    }

    fn names(tools: &[Box<dyn AnyTool>]) -> Vec<String> {
        tools.iter().map(|tool| tool.spec().name).collect()
    }

    #[test]
    fn read_write_access_offers_every_file_tool() {
        assert_eq!(
            names(&file_tools(files(), Access::ReadWrite)),
            [
                "file_list",
                "file_read",
                "file_write",
                "file_edit",
                "file_delete"
            ]
        );
    }

    #[test]
    fn read_only_access_offers_list_and_read() {
        assert_eq!(
            names(&file_tools(files(), Access::ReadOnly)),
            ["file_list", "file_read"]
        );
    }

    #[test]
    fn every_file_tool_explains_paths() {
        for tool in file_tools(files(), Access::ReadWrite) {
            assert!(tool.spec().description.contains(YOUR_FILES));
        }
    }

    #[test]
    fn sites_need_a_port() {
        let sites = crate::leak(Sites::new(Vec::new()));
        assert!(site_tools(files(), sites).is_empty());
        let sites = crate::leak(Sites::new(alloc::vec![8080]));
        assert_eq!(names(&site_tools(files(), sites)), ["serve", "unserve"]);
    }

    #[test]
    fn the_largest_file_fits_and_a_larger_one_is_refused() {
        assert!(check_size(&"x".repeat(16), LIMITS).is_ok());
        assert_eq!(
            check_size(&"x".repeat(17), LIMITS).unwrap_err().to_string(),
            "the file would be 17 bytes, but a file holds at most 16 bytes"
        );
        assert_eq!(
            size_text(LIMITS),
            "A file holds at most 16 bytes of UTF-8 text.".to_string()
        );
    }
}
