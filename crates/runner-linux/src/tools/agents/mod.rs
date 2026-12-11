//! The `[tools.agents]` kit: `ask_agent`, and `runner::tools::wait_for_agents` to wait for the
//! replies. Each `[tools.agents.<name>]` is another runner this agent may ask, by that name.

pub(crate) mod ask_agent;
mod link;

use std::collections::BTreeMap;

use anyhow::bail;
use runner::tools::wait_for_agents::WaitForAgentsTool;
use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};
use ask_agent::AskAgentTool;

const DEFAULT_DEADLINE_SECONDS: u64 = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub name: String,
    pub url: String,
    pub description: String,
    pub deadline_seconds: u64,
}

#[derive(Deserialize)]
#[serde(transparent)]
pub struct AgentsKit {
    peers: BTreeMap<String, PeerSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerSettings {
    url: String,
    description: String,
    #[serde(default = "default_deadline_seconds")]
    deadline_seconds: u64,
}

fn default_deadline_seconds() -> u64 {
    DEFAULT_DEADLINE_SECONDS
}

impl ToolKit for AgentsKit {
    const NAME: &'static str = "agents";

    fn build(self, deps: &Deps) -> anyhow::Result<Tools> {
        if self.peers.is_empty() {
            bail!("[tools.agents] names no agents: add one as [tools.agents.<name>]");
        }
        let peers = self.into_peers();
        let names: Vec<String> = peers.iter().map(|peer| peer.name.clone()).collect();
        tracing::info!(agents = ?names, "the agent may ask other agents and wait for them");
        Ok(vec![
            Box::new(AskAgentTool::new(deps.hub, peers)),
            Box::new(WaitForAgentsTool::new(deps.hub, names)),
        ])
    }
}

impl AgentsKit {
    fn into_peers(self) -> Vec<Peer> {
        self.peers
            .into_iter()
            .map(|(name, settings)| settings.into_peer(name))
            .collect()
    }
}

impl PeerSettings {
    fn into_peer(self, name: String) -> Peer {
        Peer {
            name,
            url: self.url,
            description: self.description,
            deadline_seconds: self.deadline_seconds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    fn kit(text: &str) -> AgentsKit {
        section(text).try_into().unwrap()
    }

    #[test]
    fn each_agent_is_named_by_its_section_and_the_deadline_has_a_default() {
        let text = "[a]\nurl = \"ws://a/ws\"\ndescription = \"d\"\n\n\
                    [b]\nurl = \"ws://b/ws\"\ndescription = \"e\"\ndeadline_seconds = 5";
        assert_eq!(
            kit(text).into_peers(),
            [
                Peer {
                    name: "a".into(),
                    url: "ws://a/ws".into(),
                    description: "d".into(),
                    deadline_seconds: 600,
                },
                Peer {
                    name: "b".into(),
                    url: "ws://b/ws".into(),
                    description: "e".into(),
                    deadline_seconds: 5,
                },
            ]
        );
    }

    #[test]
    fn an_agent_without_a_url_is_refused() {
        let section = section("[a]\ndescription = \"d\"");
        assert!(section.try_into::<AgentsKit>().is_err());
    }

    #[tokio::test]
    async fn the_agent_may_ask_and_wait_for_them_and_that_is_logged() {
        let logs = Logs::capture();
        let text = "[a]\nurl = \"ws://a/ws\"\ndescription = \"d\"\n\n\
                    [b]\nurl = \"ws://b/ws\"\ndescription = \"e\"";
        let tools = kit(text).build(&deps().await).unwrap();
        assert_eq!(names(&tools), ["ask_agent", "wait_for_agents"]);
        assert!(
            logs.text()
                .contains(r#"the agent may ask other agents and wait for them agents=["a", "b"]"#)
        );
    }

    #[tokio::test]
    async fn a_kit_naming_no_agents_is_an_error() {
        let error = kit("").build(&deps().await).err().unwrap();
        assert_eq!(
            error.to_string(),
            "[tools.agents] names no agents: add one as [tools.agents.<name>]"
        );
    }
}
