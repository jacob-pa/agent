use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::model::{Model, Response, StreamEvent};
use crate::state::App;
use crate::tools::Tools;

pub struct Agent {
    app: Arc<App>,
    model: Box<dyn Model>,
    tools: Box<dyn Tools>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Continue,
    Stop(Option<String>),
}

#[derive(Debug, PartialEq)]
enum Action {
    RunTools(Vec<Value>),
    ResumePausedTurn,
    Stop,
}

impl Agent {
    pub fn new(app: Arc<App>, model: Box<dyn Model>, tools: Box<dyn Tools>) -> Self {
        Self { app, model, tools }
    }

    pub async fn run(self, mut wake: mpsc::Receiver<()>) {
        while wake.recv().await.is_some() {
            let stop_reason = self.run_turn().await;
            self.app.lock().finish_turn(stop_reason);
        }
    }

    async fn run_turn(&self) -> Option<String> {
        loop {
            if let Step::Stop(stop_reason) = self.step().await {
                return stop_reason;
            }
        }
    }

    async fn step(&self) -> Step {
        match self.call_model().await {
            Ok(response) if is_refusal(&response) => self.discard_refused_output(&response),
            Ok(response) => self.handle_response(response).await,
            Err(error) => self.fail(error),
        }
    }

    async fn call_model(&self) -> anyhow::Result<Response> {
        let messages = self.app.lock().messages();
        let definitions = self.tools.definitions();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let response = self.model.stream(&messages, &definitions, sender);
        tokio::pin!(response);
        loop {
            tokio::select! {
                biased;
                Some(event) = receiver.recv() => self.forward(event),
                response = &mut response => return self.forward_remaining(receiver, response),
            }
        }
    }

    fn forward(&self, event: StreamEvent) {
        self.app.lock().apply_stream_event(event);
    }

    fn forward_remaining(
        &self,
        mut receiver: mpsc::UnboundedReceiver<StreamEvent>,
        response: anyhow::Result<Response>,
    ) -> anyhow::Result<Response> {
        while let Ok(event) = receiver.try_recv() {
            self.forward(event);
        }
        response
    }

    async fn handle_response(&self, response: Response) -> Step {
        let stop_reason = response.stop_reason.clone();
        let action = next_action(&response);
        self.app.lock().commit_assistant_output(response.content);
        match action {
            Action::RunTools(tool_uses) => self.run_tools(&tool_uses, stop_reason).await,
            Action::ResumePausedTurn => Step::Continue,
            Action::Stop => Step::Stop(stop_reason),
        }
    }

    async fn run_tools(&self, tool_uses: &[Value], stop_reason: Option<String>) -> Step {
        let mut results = Vec::new();
        for tool_use in tool_uses {
            results.push(self.tool_result(tool_use).await);
        }
        match self
            .app
            .lock()
            .commit(json!({ "role": "user", "content": results }))
        {
            true => Step::Continue,
            false => Step::Stop(stop_reason),
        }
    }

    async fn tool_result(&self, tool_use: &Value) -> Value {
        let outcome = self.run_tool(tool_use).await;
        tool_result_block(&tool_use["id"], outcome)
    }

    async fn run_tool(&self, tool_use: &Value) -> Result<String, String> {
        if tool_use["input"].get("__invalid_json").is_some() {
            return Err("tool input was not valid JSON".into());
        }
        let name = tool_use["name"].as_str().unwrap_or_default();
        self.tools.run(name, &tool_use["input"]).await
    }

    fn discard_refused_output(&self, response: &Response) -> Step {
        let category = response
            .stop_details
            .as_ref()
            .and_then(|d| d["category"].as_str())
            .unwrap_or("unspecified");
        self.app.lock().notice(format!(
            "The request was declined (category: {category}); output discarded."
        ));
        Step::Stop(response.stop_reason.clone())
    }

    fn fail(&self, error: anyhow::Error) -> Step {
        tracing::error!("{error:#}");
        self.app.lock().report_error(format!("{error:#}"));
        Step::Stop(None)
    }
}

fn is_refusal(response: &Response) -> bool {
    response.stop_reason.as_deref() == Some("refusal")
}

fn next_action(response: &Response) -> Action {
    match response.stop_reason.as_deref() {
        Some("tool_use") => run_tools_or_stop(tool_uses(&response.content)),
        Some("pause_turn") => Action::ResumePausedTurn,
        _ => Action::Stop,
    }
}

fn run_tools_or_stop(tool_uses: Vec<Value>) -> Action {
    if tool_uses.is_empty() {
        Action::Stop
    } else {
        Action::RunTools(tool_uses)
    }
}

fn tool_uses(content: &[Value]) -> Vec<Value> {
    content
        .iter()
        .filter(|block| block["type"] == "tool_use")
        .cloned()
        .collect()
}

fn tool_result_block(tool_use_id: &Value, outcome: Result<String, String>) -> Value {
    let is_error = outcome.is_err();
    let content = outcome.unwrap_or_else(|error| error);
    json!({ "type": "tool_result", "tool_use_id": tool_use_id, "content": content, "is_error": is_error })
}

#[cfg(test)]
mod tests {
    use protocol::{BlockKind, ServerMsg};
    use tokio::sync::broadcast;

    use super::*;
    use crate::model::ModelSpy;
    use crate::session::test_session;
    use crate::state::drain;
    use crate::tools::ToolsSpy;

    struct Harness {
        agent: Agent,
        model: ModelSpy,
        tools: ToolsSpy,
        events: broadcast::Receiver<ServerMsg>,
    }

    fn harness() -> Harness {
        let (session, store) = test_session(vec![json!({"role": "user", "content": "hi"})]);
        store.save.returns.set_fn(|_| Ok(()));
        let (wake, _) = mpsc::channel(1);
        let app = Arc::new(App::new(session, wake));
        let events = app.lock().connect_client().events;
        let (model, tools) = (ModelSpy::default(), ToolsSpy::default());
        tools
            .definitions
            .returns
            .set_fn(|_| vec![json!({"name": "echo"})]);
        let agent = Agent::new(app, Box::new(model.clone()), Box::new(tools.clone()));
        Harness {
            agent,
            model,
            tools,
            events,
        }
    }

    fn reply(stop_reason: &str, content: Vec<Value>) -> anyhow::Result<Response> {
        Ok(Response {
            content,
            stop_reason: Some(stop_reason.into()),
            stop_details: None,
        })
    }

    fn text(text: &str) -> Value {
        json!({"type": "text", "text": text})
    }

    fn tool_use(id: &str, input: Value) -> Value {
        json!({"type": "tool_use", "id": id, "name": "echo", "input": input})
    }

    fn messages(harness: &Harness) -> Vec<Value> {
        harness.agent.app.lock().messages()
    }

    #[tokio::test]
    async fn end_turn_commits_reply_and_stops() {
        let harness = harness();
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![text("hello")])]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
        assert_eq!(
            messages(&harness)[1],
            json!({"role": "assistant", "content": [text("hello")]})
        );
    }

    #[tokio::test]
    async fn sends_session_and_tool_definitions_to_model() {
        let harness = harness();
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![])]);
        harness.agent.run_turn().await;
        let (messages, tools, _) = harness.model.stream.arguments.take().remove(0);
        assert_eq!(messages, [json!({"role": "user", "content": "hi"})]);
        assert_eq!(tools, [json!({"name": "echo"})]);
    }

    #[tokio::test]
    async fn forwards_stream_events_to_clients() {
        let mut harness = harness();
        harness.model.stream.returns.set_fn(|(_, _, events)| {
            events
                .send(StreamEvent::BlockStart(BlockKind::Text))
                .unwrap();
            events.send(StreamEvent::Delta("hel".into())).unwrap();
            reply("end_turn", vec![text("hel")])
        });
        harness.agent.run_turn().await;
        assert_eq!(
            drain(&mut harness.events),
            [
                ServerMsg::BlockStart {
                    kind: BlockKind::Text
                },
                ServerMsg::Delta { text: "hel".into() }
            ]
        );
    }

    #[tokio::test]
    async fn runs_tools_and_continues() {
        let harness = harness();
        harness.model.stream.returns.set([
            reply("tool_use", vec![tool_use("t1", json!({"x": 1}))]),
            reply("end_turn", vec![text("done")]),
        ]);
        harness.tools.run.returns.set([Ok("out".into())]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
        assert_eq!(
            harness.tools.run.arguments,
            [("echo".to_owned(), json!({"x": 1}))]
        );
        assert_eq!(
            messages(&harness)[2],
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "out", "is_error": false}
            ]})
        );
    }

    #[tokio::test]
    async fn tool_failure_becomes_error_result() {
        let harness = harness();
        harness.model.stream.returns.set([
            reply("tool_use", vec![tool_use("t1", json!({}))]),
            reply("end_turn", vec![]),
        ]);
        harness.tools.run.returns.set([Err("boom".into())]);
        harness.agent.run_turn().await;
        assert_eq!(messages(&harness)[2]["content"][0]["is_error"], true);
        assert_eq!(messages(&harness)[2]["content"][0]["content"], "boom");
    }

    #[tokio::test]
    async fn invalid_tool_input_is_not_run() {
        let harness = harness();
        harness.model.stream.returns.set([
            reply(
                "tool_use",
                vec![tool_use("t1", json!({"__invalid_json": "{"}))],
            ),
            reply("end_turn", vec![]),
        ]);
        harness.agent.run_turn().await;
        assert!(harness.tools.run.arguments.is_empty());
        assert_eq!(
            messages(&harness)[2]["content"][0]["content"],
            "tool input was not valid JSON"
        );
    }

    #[tokio::test]
    async fn runs_every_tool_use_in_order() {
        let harness = harness();
        harness.model.stream.returns.set([
            reply(
                "tool_use",
                vec![
                    tool_use("a", json!(1)),
                    text("between"),
                    tool_use("b", json!(2)),
                ],
            ),
            reply("end_turn", vec![]),
        ]);
        harness
            .tools
            .run
            .returns
            .set([Ok("1".into()), Ok("2".into())]);
        harness.agent.run_turn().await;
        let ids: Vec<_> = messages(&harness)[2]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["tool_use_id"].clone())
            .collect();
        assert_eq!(ids, [json!("a"), json!("b")]);
    }

    #[tokio::test]
    async fn pause_turn_resends() {
        let harness = harness();
        harness.model.stream.returns.set([
            reply("pause_turn", vec![text("a")]),
            reply("end_turn", vec![text("b")]),
        ]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
        assert_eq!(harness.model.stream.arguments.len(), 2);
    }

    #[tokio::test]
    async fn refusal_discards_output_with_notice() {
        let mut harness = harness();
        harness.model.stream.returns.set([Ok(Response {
            content: vec![text("partial")],
            stop_reason: Some("refusal".into()),
            stop_details: Some(json!({"category": "cyber"})),
        })]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("refusal"));
        assert_eq!(messages(&harness).len(), 1);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Notice {
                text: "The request was declined (category: cyber); output discarded.".into()
            }]
        );
    }

    #[tokio::test]
    async fn refusal_without_category_says_unspecified() {
        let mut harness = harness();
        harness.model.stream.returns.set([reply("refusal", vec![])]);
        harness.agent.run_turn().await;
        let events = drain(&mut harness.events);
        assert!(matches!(&events[0], ServerMsg::Notice { text } if text.contains("unspecified")));
    }

    #[tokio::test]
    async fn model_error_is_reported() {
        let mut harness = harness();
        harness
            .model
            .stream
            .returns
            .set([Err(anyhow::anyhow!("overloaded"))]);
        assert_eq!(harness.agent.run_turn().await, None);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Error {
                message: "overloaded".into()
            }]
        );
    }

    #[tokio::test]
    async fn run_finishes_turn_when_woken() {
        let harness = harness();
        let mut events = harness.events.resubscribe();
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![])]);
        let (wake, woken) = mpsc::channel(1);
        wake.send(()).await.unwrap();
        drop(wake);
        harness.agent.run(woken).await;
        assert_eq!(
            drain(&mut events),
            [ServerMsg::TurnDone {
                stop_reason: Some("end_turn".into())
            }]
        );
    }

    #[test]
    fn tool_use_without_tool_blocks_stops() {
        let response = Response {
            stop_reason: Some("tool_use".into()),
            ..Response::default()
        };
        assert_eq!(next_action(&response), Action::Stop);
    }

    #[test]
    fn unknown_stop_reason_stops() {
        assert_eq!(next_action(&Response::default()), Action::Stop);
    }

    #[test]
    fn tool_result_block_shape() {
        assert_eq!(
            tool_result_block(&json!("id"), Ok("x".into())),
            json!({"type": "tool_result", "tool_use_id": "id", "content": "x", "is_error": false})
        );
    }
}
