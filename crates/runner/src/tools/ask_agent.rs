//! The `[tools.agents]` kit: `ask_agent`, and [`WaitForAgentsTool`] to wait for the replies. Each
//! request resets the other agent's conversation, and a new client takes over a runner, so each
//! peer needs a runner of its own. Peers may have peers of their own and form a tree, but nothing
//! stops a loop. A peer that refuses, hangs up, cannot be reached or misses its deadline sends a
//! message saying so, so the agent is never left waiting. Each platform talks to peers through
//! its own [`Link`].

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{anyhow, bail};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::hub::Hub;
use crate::platform::link::Link;
use crate::tools::wait_for_agents::WaitForAgentsTool;
use crate::tools::{AnyTool, Tool};

const DEFAULT_DEADLINE_SECONDS: u64 = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub name: String,
    pub url: String,
    pub description: String,
    pub deadline_seconds: u64,
}

/// One `[tools.agents.<name>]` section: another runner this agent may ask, by that name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerSettings {
    pub url: String,
    pub description: String,
    #[serde(default = "default_deadline_seconds")]
    pub deadline_seconds: u64,
}

fn default_deadline_seconds() -> u64 {
    DEFAULT_DEADLINE_SECONDS
}

pub fn peers(settings: &BTreeMap<String, PeerSettings>) -> anyhow::Result<Vec<Peer>> {
    if settings.is_empty() {
        bail!("[tools.agents] names no agents: add one as [tools.agents.<name>]");
    }
    Ok(settings
        .iter()
        .map(|(name, settings)| settings.peer(name))
        .collect())
}

impl PeerSettings {
    fn peer(&self, name: &str) -> Peer {
        Peer {
            name: name.into(),
            url: self.url.clone(),
            description: self.description.clone(),
            deadline_seconds: self.deadline_seconds,
        }
    }
}

pub fn agent_tools(
    hub: &'static Hub,
    peers: Vec<Peer>,
    link: Box<dyn Link>,
) -> Vec<Box<dyn AnyTool>> {
    let names = peers.iter().map(|peer| peer.name.clone()).collect();
    vec![
        Box::new(AskAgentTool::new(hub, peers, link)),
        Box::new(WaitForAgentsTool::new(hub, names)),
    ]
}

pub struct AskAgentTool {
    hub: &'static Hub,
    peers: Vec<Peer>,
    link: Box<dyn Link>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AskAgentToolConfig {
    #[schemars(description = "The agent to ask.")]
    agent: String,
    #[schemars(description = "The request, with everything the agent needs to act on it.")]
    message: String,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for AskAgentTool {
    type Input = AskAgentToolConfig;

    const NAME: &'static str = "ask_agent";

    fn description(&self) -> String {
        description(&self.peers)
    }

    // Returns as soon as the request is on its way; the reply comes back later as a message.
    async fn run(&self, input: AskAgentToolConfig) -> anyhow::Result<String> {
        let name = input.agent.as_str();
        let peer = self.peer(name)?;
        let delegated = self.hub.lock().await.delegate(name, &input.message);
        delegated.map_err(|refusal| anyhow!("{name} was not asked: {refusal}"))?;
        log::info!("asked agent {name}");
        self.link.start(peer);
        Ok(format!(
            "Sent to {name}. Its reply will arrive later as a message from it; carry on meanwhile."
        ))
    }
}

impl AskAgentTool {
    pub fn new(hub: &'static Hub, peers: Vec<Peer>, link: Box<dyn Link>) -> Self {
        Self { hub, peers, link }
    }

    fn peer(&self, name: &str) -> anyhow::Result<&Peer> {
        self.peers
            .iter()
            .find(|peer| peer.name == name)
            .ok_or_else(|| anyhow!("there is no agent called {name}"))
    }
}

fn description(peers: &[Peer]) -> String {
    let listed: Vec<String> = peers
        .iter()
        .map(|peer| format!("- {}: {}", peer.name, peer.description))
        .collect();
    format!(
        "Ask another agent to do something, without waiting for it. Its reply arrives later as a \
         message from that agent, and you can keep working meanwhile, or end your turn to wait. \
         Each request starts the agent on a fresh conversation, so include everything it needs. \
         An agent takes one request at a time. The agents:\n{}",
        listed.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hub::test_hub;
    use crate::platform::link::LinkSpy;

    fn peer(name: &str) -> Peer {
        Peer {
            name: name.into(),
            url: format!("ws://{name}/ws"),
            description: format!("{name} does things"),
            deadline_seconds: 5,
        }
    }

    fn settings(text: &str) -> BTreeMap<String, PeerSettings> {
        toml::from_str(text).unwrap()
    }

    fn hub() -> &'static Hub {
        test_hub(vec![]).0
    }

    fn link() -> LinkSpy {
        let link = LinkSpy::default();
        link.start.returns.set_fn(|_| ());
        link
    }

    fn tool(hub: &'static Hub, link: &LinkSpy) -> AskAgentTool {
        AskAgentTool::new(hub, vec![peer("a"), peer("b")], Box::new(link.clone()))
    }

    #[test]
    fn each_agent_is_named_by_its_section_and_the_deadline_has_a_default() {
        let text = "[a]\nurl = \"ws://a/ws\"\ndescription = \"d\"\n\n\
                    [b]\nurl = \"ws://b/ws\"\ndescription = \"e\"\ndeadline_seconds = 5";
        assert_eq!(
            peers(&settings(text)).unwrap(),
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
        let parsed = toml::from_str::<BTreeMap<String, PeerSettings>>("[a]\ndescription = \"d\"");
        assert!(
            parsed
                .unwrap_err()
                .to_string()
                .contains("missing field `url`")
        );
    }

    #[test]
    fn a_kit_naming_no_agents_is_an_error() {
        assert_eq!(
            peers(&BTreeMap::new()).unwrap_err().to_string(),
            "[tools.agents] names no agents: add one as [tools.agents.<name>]"
        );
    }

    #[test]
    fn the_kit_asks_and_waits_for_the_agents() {
        let tools = agent_tools(hub(), vec![peer("a")], Box::new(link()));
        let names: Vec<String> = tools.iter().map(|tool| tool.spec().name).collect();
        assert_eq!(names, ["ask_agent", "wait_for_agents"]);
    }

    #[test]
    fn the_spec_describes_the_agents_that_may_be_asked() {
        let spec = tool(hub(), &link()).spec();
        assert_eq!(spec.name, "ask_agent");
        assert!(
            spec.description
                .ends_with("The agents:\n- a: a does things\n- b: b does things")
        );
        assert_eq!(
            spec.input_schema["properties"]["agent"],
            json!({"type": "string", "description": "The agent to ask."})
        );
        assert_eq!(spec.input_schema["required"], json!(["agent", "message"]));
        assert_eq!(spec.input_schema["additionalProperties"], false);
    }

    #[tokio::test]
    async fn asking_delegates_the_request_and_starts_the_link_to_that_agent() {
        let (hub, link) = (hub(), link());
        let sent = tool(hub, &link)
            .call(&json!({"agent": "b", "message": "do it"}))
            .await;
        assert_eq!(
            sent.unwrap(),
            "Sent to b. Its reply will arrive later as a message from it; carry on meanwhile."
        );
        assert!(hub.lock().await.is_delegated("b"));
        assert_eq!(link.start.arguments, [peer("b")]);
    }

    #[tokio::test]
    async fn an_agent_not_configured_cannot_be_asked() {
        let link = link();
        let error = tool(hub(), &link)
            .call(&json!({"agent": "c", "message": "do it"}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "there is no agent called c");
        assert!(link.start.arguments.is_empty());
    }

    #[tokio::test]
    async fn an_agent_still_working_cannot_be_asked_again() {
        let (hub, link) = (hub(), link());
        hub.lock().await.delegate("a", "first").unwrap();
        let error = tool(hub, &link)
            .call(&json!({"agent": "a", "message": "more"}))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "a was not asked: that agent is still working on an earlier request"
        );
        assert!(link.start.arguments.is_empty());
    }

    #[tokio::test]
    async fn the_agent_and_message_must_be_given() {
        let tool = tool(hub(), &link());
        let missing_agent = tool.call(&json!({"message": "do it"})).await.unwrap_err();
        assert_eq!(
            missing_agent.to_string(),
            "invalid input: missing field `agent`"
        );
        let missing_message = tool.call(&json!({"agent": "a"})).await.unwrap_err();
        assert_eq!(
            missing_message.to_string(),
            "invalid input: missing field `message`"
        );
    }
}
