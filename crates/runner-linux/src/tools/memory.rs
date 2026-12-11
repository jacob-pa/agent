//! The `[tools.memory]` kit: the agent's notes, one file per note in `folder` ("memory" unless
//! set), created if missing.

use std::path::PathBuf;

use serde::Deserialize;

use crate::platform::memory::FileMemory;
use crate::tools::{Deps, ToolKit, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryKit {
    #[serde(default = "default_folder")]
    folder: PathBuf,
}

fn default_folder() -> PathBuf {
    "memory".into()
}

impl ToolKit for MemoryKit {
    const NAME: &'static str = "memory";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        let memory = runner::leak(FileMemory::open(&self.folder)?);
        tracing::info!(folder = %self.folder.display(), "the agent keeps its memory in this folder");
        Ok(runner::tools::memory::memory_tools(memory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    fn kit_in(folder: &std::path::Path) -> MemoryKit {
        section(&format!("folder = \"{}\"", folder.display()))
            .try_into()
            .unwrap()
    }

    #[test]
    fn the_folder_defaults_to_memory() {
        let kit: MemoryKit = section("").try_into().unwrap();
        assert_eq!(kit.folder, PathBuf::from("memory"));
    }

    #[tokio::test]
    async fn gives_the_memory_tools_in_a_folder_it_makes_and_logs() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let memory = folder.path().join("memory");
        let tools = kit_in(&memory).build(&deps().await).unwrap();
        assert_eq!(
            names(&tools),
            ["memory_list", "memory_get", "memory_set", "memory_delete"]
        );
        assert!(memory.is_dir());
        let expected = format!(
            "the agent keeps its memory in this folder folder={}",
            memory.display()
        );
        assert!(logs.text().contains(&expected));
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_made_is_an_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let built = kit_in(&file.path().join("memory")).build(&deps().await);
        assert!(built.is_err());
    }
}
