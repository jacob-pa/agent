use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use anyhow::anyhow;
use serde_json::{Value, json};

use crate::hub::{Hub, Waited};
use crate::tools::Tool;
use llm::conversation::ToolSpec;

const WAIT_FOR_AGENTS: &str = "wait_for_agents";
const NOTHING_TO_WAIT_FOR: &str = "Nothing to wait for: no request to those agents is outstanding. \
     Any reply that already came follows as a message.";

pub struct WaitForAgentsTool {
    hub: &'static Hub,
    agents: Vec<String>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for WaitForAgentsTool {
    fn spec(&self) -> ToolSpec {
        wait_for_agents_spec(&self.agents)
    }

    async fn run(&self, input: &Value) -> anyhow::Result<String> {
        let named = self.named(input)?;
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

    fn named(&self, input: &Value) -> anyhow::Result<Vec<String>> {
        match input.get("agents") {
            None | Some(Value::Null) => Ok(self.agents.clone()),
            Some(Value::Array(names)) => names.iter().map(|name| self.known(name)).collect(),
            Some(_) => Err(not_a_list()),
        }
    }

    fn known(&self, name: &Value) -> anyhow::Result<String> {
        let name = name.as_str().ok_or_else(not_a_list)?;
        if !self.agents.iter().any(|agent| agent == name) {
            return Err(anyhow!("there is no agent called {name}"));
        }
        Ok(name.into())
    }
}

fn not_a_list() -> anyhow::Error {
    anyhow!("agents must be a list of agent names")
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

fn wait_for_agents_spec(agents: &[String]) -> ToolSpec {
    ToolSpec {
        name: WAIT_FOR_AGENTS.into(),
        description: DESCRIPTION.to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "agents": {
                    "type": "array",
                    "items": {"type": "string", "enum": agents},
                    "description": "The agents to wait for. Leave it out to wait for every agent you asked.",
                },
            },
        }),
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

    use super::*;
    use crate::hub::test_hub;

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
        let run = waiting.run(&input);
        let ran = tokio::time::timeout(Duration::from_millis(10), run).await;
        ran.ok().map(Result::unwrap)
    }

    fn spawn_run(hub: &'static Hub, input: Value) -> tokio::task::JoinHandle<String> {
        tokio::spawn(async move { tool(hub).run(&input).await.unwrap() })
    }

    #[test]
    fn the_spec_lists_the_agents_that_may_be_waited_for() {
        let spec = wait_for_agents_spec(&names(&["a", "b"]));
        assert_eq!(spec.name, "wait_for_agents");
        assert_eq!(spec.description, DESCRIPTION);
        let items = &spec.input_schema["properties"]["agents"]["items"];
        assert_eq!(items["enum"], json!(["a", "b"]));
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
        let waiting = spawn_run(hub, Value::Null);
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
            .run(&json!({"agents": ["a", "z"]}))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "there is no agent called z");
    }

    #[tokio::test]
    async fn agents_must_be_a_list_of_names() {
        let waiting = tool(hub_asking(&[]).await);
        for agents in [json!("a"), json!([1])] {
            let error = waiting.run(&json!({ "agents": agents })).await.unwrap_err();
            assert_eq!(error.to_string(), "agents must be a list of agent names");
        }
    }

    #[test]
    fn names_are_listed_in_plain_english() {
        assert_eq!(listed(&[]), "");
        assert_eq!(listed(&names(&["a"])), "a");
        assert_eq!(listed(&names(&["a", "b", "c"])), "a, b and c");
    }
}
