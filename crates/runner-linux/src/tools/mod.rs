//! The Linux-only tools, grouped into kits. A kit is one `[tools.<name>]` section of
//! `agent.toml`: present turns its tools on, absent leaves them off. Each kit parses its own
//! section and builds its own tools, so adding one is a folder here and a line in [`KITS`].

mod agents;
mod files;
mod input;
mod lines;
mod memory;
mod network;
mod services;
mod shutdown;
mod time;

use anyhow::{Context, anyhow};
use runner::Hub;
use runner::tools::AnyTool;
use serde::Deserialize;
use serde::de::DeserializeOwned;

const KITS: [Kit; 7] = [
    Kit::of::<files::FilesKit>(),
    Kit::of::<memory::MemoryKit>(),
    Kit::of::<services::ServicesKit>(),
    Kit::of::<agents::AgentsKit>(),
    Kit::of::<network::NetworkKit>(),
    Kit::of::<time::TimeKit>(),
    Kit::of::<shutdown::ShutdownKit>(),
];

pub type Tools = Vec<Box<dyn AnyTool>>;

pub trait ToolKit: DeserializeOwned {
    const NAME: &'static str;
    fn build(self, deps: &Deps) -> anyhow::Result<Tools>;
}

pub struct Deps {
    pub hub: Option<&'static Hub>,
}

impl Deps {
    pub fn agent(&self, kit: &str) -> anyhow::Result<&'static Hub> {
        self.hub
            .ok_or_else(|| anyhow!("[tools.{kit}] needs an agent, which an executor does not have"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct ToolsConfig(toml::Table);

impl ToolsConfig {
    pub fn build(&self, deps: &Deps) -> anyhow::Result<Tools> {
        self.refuse_unknown_kits()?;
        let mut tools = Tools::new();
        for kit in &KITS {
            if let Some(section) = self.0.get(kit.name) {
                tools.extend((kit.build)(section.clone(), deps)?);
            }
        }
        Ok(tools)
    }

    fn refuse_unknown_kits(&self) -> anyhow::Result<()> {
        match self.0.keys().find(|name| !is_kit(name)) {
            Some(name) => Err(anyhow!(
                "there are no tools called [tools.{name}]; the tools are {}",
                kit_names()
            )),
            None => Ok(()),
        }
    }
}

struct Kit {
    name: &'static str,
    build: fn(toml::Value, &Deps) -> anyhow::Result<Tools>,
}

impl Kit {
    const fn of<K: ToolKit>() -> Self {
        Self {
            name: K::NAME,
            build: build_kit::<K>,
        }
    }
}

fn build_kit<K: ToolKit>(section: toml::Value, deps: &Deps) -> anyhow::Result<Tools> {
    let kit: K = section
        .try_into()
        .with_context(|| format!("reading [tools.{}]", K::NAME))?;
    kit.build(deps)
}

fn is_kit(name: &str) -> bool {
    KITS.iter().any(|kit| kit.name == name)
}

fn kit_names() -> String {
    let names: Vec<&str> = KITS.iter().map(|kit| kit.name).collect();
    names.join(", ")
}

#[cfg(test)]
pub mod tests {
    use runner::EVENT_BACKLOG;
    use runner::platform::store::MemoryStore;
    use runner::session::Session;

    use super::*;

    pub async fn deps() -> Deps {
        let store = Box::new(MemoryStore::default());
        Deps {
            hub: Some(Hub::start(
                Session::load(store).await.unwrap(),
                EVENT_BACKLOG,
            )),
        }
    }

    pub fn names(tools: &Tools) -> Vec<String> {
        tools.iter().map(|tool| tool.spec().name).collect()
    }

    pub fn section(text: &str) -> toml::Value {
        toml::Value::Table(toml::from_str(text).unwrap())
    }

    fn tools_config(text: &str) -> ToolsConfig {
        toml::from_str(text).unwrap()
    }

    async fn tool_names(text: &str) -> anyhow::Result<Vec<String>> {
        Ok(names(&tools_config(text).build(&deps().await)?))
    }

    #[tokio::test]
    async fn no_tools_unless_a_kit_is_listed() {
        assert!(tool_names("").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn listed_kits_give_their_tools_in_the_order_of_the_kits() {
        let text = "[services]\nservices = \"all\"\n[files]\nfolder = \"/\"\nread_only = true";
        assert_eq!(
            tool_names(text).await.unwrap(),
            ["file_list", "file_read", "service_logs", "service_status"]
        );
    }

    #[tokio::test]
    async fn an_unknown_kit_is_refused_and_the_known_ones_are_named() {
        let error = tool_names("[raed]").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "there are no tools called [tools.raed]; the tools are files, memory, services, agents, network, time, shutdown"
        );
    }

    #[tokio::test]
    async fn a_kit_with_a_bad_setting_is_refused_with_its_section() {
        let error = tool_names("[services]\nlogs = true").await.unwrap_err();
        assert_eq!(error.to_string(), "reading [tools.services]");
    }

    #[tokio::test]
    async fn a_kit_that_fails_to_build_is_an_error() {
        assert!(
            tool_names("[files]\nfolder = \"/no/such/folder\"\nread_only = true")
                .await
                .is_err()
        );
    }
}
