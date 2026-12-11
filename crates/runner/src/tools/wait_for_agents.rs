use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use anyhow::anyhow;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::hub::{Hub, Waited};
use crate::tools::Tool;

const WAIT_FOR_AGENTS: &str = "wait_for_agents";
const NOTHING_TO_WAIT_FOR: &str = "Nothing to wait for: no request to those agents is outstanding. \
     Any reply that already came follows as a message.";

pub struct WaitForAgentsTool {
    hub: &'static Hub,
    agents: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitForAgentsToolConfig {
    #[schemars(
        description = "The agents to wait for. Leave it out to wait for every agent you asked."
    )]
    agents: Option<Vec<String>>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for WaitForAgentsTool {
    type Input = WaitForAgentsToolConfig;

    const NAME: &'static str = WAIT_FOR_AGENTS;

    fn description(&self) -> String {
        DESCRIPTION.to_string()
    }

    async fn run(&self, input: WaitForAgentsToolConfig) -> anyhow::Result<String> {
        let named = self.named(input.agents)?;
        let awaited = self.hub.lock().await.outstanding_among(&named);
        if awaited.is_empty() {
            return Ok(NOTHING_TO_WAIT_FOR.into());
        }
        Ok(match self.hub.wait_for_answers(&awaited).await {
            Waited::Answered => answered(&awaited),
            Waited::Interrupted { outstanding } => interrupted(&outstanding),
        })
    }
}

impl WaitForAgentsTool {
    pub fn new(hub: &'static Hub, agents: Vec<String>) -> Self {
        Self { hub, agents }
    }

    fn named(&self, agents: Option<Vec<String>>) -> anyhow::Result<Vec<String>> {
        let named = agents.unwrap_or_else(|| self.agents.clone());
        if let Some(unknown) = named.iter().find(|name| !self.agents.contains(name)) {
            return Err(anyhow!("there is no agent called {unknown}"));
        }
        Ok(named)
    }
}

fn answered(agents: &[String]) -> String {
    format!(
        "Answered: {}. The replies follow as messages from them.",
        listed(agents)
    )
}

fn interrupted(outstanding: &[String]) -> String {
    format!(
        "Stopped waiting because a new message arrived. Still waiting on: {}. \
         Call {WAIT_FOR_AGENTS} again to keep waiting.",
        listed(outstanding)
    )
}

fn listed(agents: &[String]) -> String {
    match agents {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

const DESCRIPTION: &str = "Wait for the replies of agents you asked, before going on. Waits for \
     every agent with a request outstanding, or only those listed. Returns once they have all \
     answered, and their replies follow as messages from them. Returns early if the user sends a \
     new message, saying who is still outstanding. Use it when you need the replies before \
     finishing your turn.";

#[cfg(test)]
mod tests {
    use alloc::vec;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::hub::test_hub;
    use crate::tools::AnyTool;

    fn names(agents: &[&str]) -> Vec<String> {
        agents.iter().map(|&agent| agent.into()).collect()
    }

    async fn hub_asking(agents: &[&str]) -> &'static Hub {
        let (hub, store) = test_hub(vec![]);
        store.append.returns.set_fn(|_| Ok(()));
        for agent in agents {
            hub.lock().await.delegate(agent, "do it").unwrap();
        }
        hub
    }

    fn tool(hub: &'static Hub) -> WaitForAgentsTool {
        WaitForAgentsTool::new(hub, names(&["a", "b", "c"]))
    }

    async fn run_soon(hub: &'static Hub, input: Value) -> Option<String> {
        let waiting = tool(hub);
        let run = waiting.call(&input);
        let ran = tokio::time::timeout(Duration::from_millis(10), run).await;
        ran.ok().map(Result::unwrap)
    }

    fn spawn_run(hub: &'static Hub, input: Value) -> tokio::task::JoinHandle<String> {
        tokio::spawn(async move { tool(hub).call(&input).await.unwrap() })
    }

    #[test]
    fn the_spec_takes_an_optional_list_of_agents() {
        let (hub, _) = test_hub(vec![]);
        let spec = WaitForAgentsTool::new(hub, names(&["a", "b"])).spec();
        assert_eq!(spec.name, "wait_for_agents");
        assert_eq!(spec.description, DESCRIPTION);
        let items = &spec.input_schema["properties"]["agents"]["items"];
        assert_eq!(items, &json!({"type": "string"}));
        assert!(spec.input_schema.get("required").is_none());
    }

    #[tokio::test]
    async fn with_nothing_outstanding_there_is_nothing_to_wait_for() {
        let hub = hub_asking(&[]).await;
        let result = run_soon(hub, json!({})).await;
        assert_eq!(result.as_deref(), Some(NOTHING_TO_WAIT_FOR));
    }

    #[tokio::test]
    async fn listed_agents_not_asked_are_not_waited_for() {
        let hub = hub_asking(&["a"]).await;
        let result = run_soon(hub, json!({"agents": ["b"]})).await;
        assert_eq!(result.as_deref(), Some(NOTHING_TO_WAIT_FOR));
    }

    #[tokio::test]
    async fn by_default_it_waits_until_every_agent_asked_has_answered() {
        let hub = hub_asking(&["a", "c"]).await;
        let waiting = spawn_run(hub, json!({}));
        tokio::task::yield_now().await;
        hub.peer_lost("a").await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!waiting.is_finished());
        hub.peer_expired("c").await;
        let result = waiting.await.unwrap();
        assert_eq!(
            result,
            "Answered: a and c. The replies follow as messages from them."
        );
    }

    #[tokio::test]
    async fn it_waits_only_for_the_agents_listed() {
        let hub = hub_asking(&["a", "b"]).await;
        let waiting = spawn_run(hub, json!({"agents": ["b"]}));
        tokio::task::yield_now().await;
        hub.peer_lost("b").await;
        let result = waiting.await.unwrap();
        assert_eq!(
            result,
            "Answered: b. The replies follow as messages from them."
        );
        assert!(hub.lock().await.is_delegated("a"));
    }

    #[tokio::test]
    async fn a_new_message_from_the_user_stops_the_wait() {
        let hub = hub_asking(&["a", "b"]).await;
        hub.submit("go").await.unwrap();
        let waiting = spawn_run(hub, json!({}));
        tokio::task::yield_now().await;
        hub.submit("never mind").await.unwrap();
        assert_eq!(
            waiting.await.unwrap(),
            "Stopped waiting because a new message arrived. Still waiting on: a and b. \
             Call wait_for_agents again to keep waiting."
        );
    }

    #[tokio::test]
    async fn an_agent_not_configured_cannot_be_waited_for() {
        let error = tool(hub_asking(&[]).await)
            .call(&json!({"agents": ["a", "z"]}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "there is no agent called z");
    }

    #[tokio::test]
    async fn agents_must_be_a_list_of_names() {
        let waiting = tool(hub_asking(&[]).await);
        for agents in [json!("a"), json!([1])] {
            let error = waiting
                .call(&json!({ "agents": agents }))
                .await
                .unwrap_err();
            assert!(error.to_string().starts_with("invalid input: invalid type"));
        }
    }

    #[test]
    fn names_are_listed_in_plain_english() {
        assert_eq!(listed(&[]), "");
        assert_eq!(listed(&names(&["a"])), "a");
        assert_eq!(listed(&names(&["a", "b", "c"])), "a, b and c");
    }
}
