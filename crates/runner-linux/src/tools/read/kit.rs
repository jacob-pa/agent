use std::path::PathBuf;

use serde::Deserialize;

use super::{ConfinedFolder, ReadTool};
use crate::tools::{Deps, ToolKit, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadKit {
    #[serde(default = "default_folder")]
    folder: PathBuf,
}

fn default_folder() -> PathBuf {
    "workspace".into()
}

impl ToolKit for ReadKit {
    const NAME: &'static str = "read";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        let folder = ConfinedFolder::open(&self.folder)?;
        tracing::info!(folder = %self.folder.display(), "the agent may read this folder");
        Ok(vec![Box::new(ReadTool::new(folder))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    fn kit(text: &str) -> ReadKit {
        section(text).try_into().unwrap()
    }

    #[test]
    fn the_folder_defaults_to_workspace() {
        assert_eq!(kit("").folder, PathBuf::from("workspace"));
    }

    #[tokio::test]
    async fn gives_the_read_tool_and_logs_the_folder() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let text = format!("folder = \"{}\"", folder.path().display());
        let tools = kit(&text).build(&deps().await).unwrap();
        assert_eq!(names(&tools), ["read"]);
        let expected = format!(
            "the agent may read this folder folder={}",
            folder.path().display()
        );
        assert!(logs.text().contains(&expected));
    }

    #[tokio::test]
    async fn a_missing_folder_is_an_error() {
        let built = kit("folder = \"/no/such/folder\"").build(&deps().await);
        assert!(built.is_err());
    }
}
