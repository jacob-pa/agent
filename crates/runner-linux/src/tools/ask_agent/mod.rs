//! The `ask_agent` tool, offered when `[[peers]]` lists other runners, alongside
//! `runner::tools::wait_for_agents`. Each request resets the other agent's conversation, and a new
//! client takes over a runner, so each peer needs a runner of its own. Peers may have peers of
//! their own and form a tree, but nothing stops a loop. A peer that refuses, hangs up, cannot be
//! reached or misses its deadline sends a message saying so, so the agent is never left waiting.

mod link;

use anyhow::anyhow;
use runner::hub::Hub;
use runner::tools::Tool;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::config::PeerConfig;

pub struct AskAgentTool {
    hub: &'static Hub,
    peers: Vec<PeerConfig>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AskAgentInput {
    #[schemars(description = "The agent to ask.")]
    agent: String,
    #[schemars(description = "The request, with everything the agent needs to act on it.")]
    message: String,
}

#[async_trait::async_trait]
impl Tool for AskAgentTool {
    type Input = AskAgentInput;

    const NAME: &'static str = "ask_agent";

    fn description(&self) -> String {
        description(&self.peers)
    }

    // Returns as soon as the request is on its way; the reply comes back later as a message.
    async fn run(&self, input: AskAgentInput) -> anyhow::Result<String> {
        let name = input.agent.as_str();
        let peer = self.peer(name)?;
        let delegated = self.hub.lock().await.delegate(name, &input.message);
        delegated.map_err(|refusal| anyhow!("{name} was not asked: {refusal}"))?;
        tracing::info!(agent = name, "asked another agent");
        tokio::spawn(link::talk(self.hub, peer.clone()));
        Ok(format!(
            "Sent to {name}. Its reply will arrive later as a message from it; carry on meanwhile."
        ))
    }
}

impl AskAgentTool {
    pub fn new(hub: &'static Hub, peers: Vec<PeerConfig>) -> Self {
        Self { hub, peers }
    }

    fn peer(&self, name: &str) -> anyhow::Result<&PeerConfig> {
        self.peers
            .iter()
            .find(|peer| peer.name == name)
            .ok_or_else(|| anyhow!("there is no agent called {name}"))
    }
}

fn description(peers: &[PeerConfig]) -> String {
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
pub(crate) mod tests {
    use std::time::Duration;

    use runner::broadcast::Receiver;
    use runner::hub::EVENT_BACKLOG;
    use runner::platform::store::MemoryStore;
    use runner::session::Session;
    use runner::tools::AnyTool;
    use serde_json::json;
    use ui_protocol::{Incoming, Pending, ServerMsg};

    use super::*;

    pub(crate) async fn hub() -> &'static Hub {
        let store = Box::new(MemoryStore::default());
        Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG)
    }

    pub(crate) fn peer(name: &str, url: &str) -> PeerConfig {
        PeerConfig {
            name: name.into(),
            url: url.into(),
            description: format!("{name} does things"),
            deadline_seconds: 5,
        }
    }

    pub(crate) async fn next_queued(events: &mut Receiver<'static, ServerMsg>) -> Incoming {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("no reply came")
                .unwrap();
            if let ServerMsg::Queued(Pending::Message(incoming)) = event {
                return incoming;
            }
        }
    }

    pub(crate) async fn unused_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}/ws", listener.local_addr().unwrap())
    }

    #[tokio::test]
    async fn the_spec_describes_the_agents_that_may_be_asked() {
        let peers = vec![peer("a", "ws://a"), peer("b", "ws://b")];
        let spec = AskAgentTool::new(hub().await, peers).spec();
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
    async fn asking_returns_at_once_and_the_reply_arrives_later() {
        let hub = hub().await;
        let mut events = hub.lock().await.connect_client().events;
        let tool = AskAgentTool::new(hub, vec![peer("a", &unused_url().await)]);
        let sent = tool.call(&json!({"agent": "a", "message": "do it"})).await;
        assert_eq!(
            sent.unwrap(),
            "Sent to a. Its reply will arrive later as a message from it; carry on meanwhile."
        );
        let reply = next_queued(&mut events).await;
        assert_eq!(reply.from, "a");
        assert!(reply.text.contains("could not be reached"));
    }

    #[tokio::test]
    async fn an_agent_not_configured_cannot_be_asked() {
        let tool = AskAgentTool::new(hub().await, vec![peer("a", "ws://a")]);
        let error = tool
            .call(&json!({"agent": "b", "message": "do it"}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "there is no agent called b");
    }

    #[tokio::test]
    async fn an_agent_still_working_cannot_be_asked_again() {
        let hub = hub().await;
        hub.lock().await.delegate("a", "first").unwrap();
        let tool = AskAgentTool::new(hub, vec![peer("a", "ws://a")]);
        let error = tool
            .call(&json!({"agent": "a", "message": "more"}))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "a was not asked: that agent is still working on an earlier request"
        );
    }

    #[tokio::test]
    async fn the_agent_and_message_must_be_given() {
        let tool = AskAgentTool::new(hub().await, vec![peer("a", "ws://a")]);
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
