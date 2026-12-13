//! The `[tools.agents]` kit, `runner::tools::ask_agent`, with each request relayed over
//! tokio-tungstenite.

mod link;

use std::collections::BTreeMap;

use runner::tools::ask_agent::{PeerSettings, agent_tools, peers};
use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};
use link::TokioLink;

#[derive(Deserialize)]
#[serde(transparent)]
pub struct AgentsKit {
    peers: BTreeMap<String, PeerSettings>,
}

impl ToolKit for AgentsKit {
    const NAME: &'static str = "agents";

    fn build(self, deps: &Deps) -> anyhow::Result<Tools> {
        let peers = peers(&self.peers)?;
        let names: Vec<&String> = self.peers.keys().collect();
        tracing::info!(agents = ?names, "the agent may ask other agents and wait for them");
        let hub = deps.agent(Self::NAME)?;
        Ok(agent_tools(hub, peers, Box::new(TokioLink(hub))))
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
    fn needs_an_agent() {
        let text = "[a]\nurl = \"ws://a/ws\"\ndescription = \"d\"";
        let error = kit(text).build(&Deps { hub: None }).err().unwrap();
        assert_eq!(
            error.to_string(),
            "[tools.agents] needs an agent, which an executor does not have"
        );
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
