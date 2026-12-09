use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use serde_json::{Value, json};

use crate::model::{Model, Response};
use crate::state::App;
use crate::tools::Tools;

pub struct Agent {
    app: &'static App,
    model: Box<dyn Model>,
    tools: Box<dyn Tools>,
    max_steps: u32,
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
    pub fn new(
        app: &'static App,
        model: Box<dyn Model>,
        tools: Box<dyn Tools>,
        max_steps: u32,
    ) -> Self {
        Self {
            app,
            model,
            tools,
            max_steps,
        }
    }

    pub async fn run(&self) {
        loop {
            self.serve_next_turn().await;
        }
    }

    async fn serve_next_turn(&self) {
        self.app.wait_for_turn().await;
        let stop_reason = self.run_turn().await;
        self.app.lock().await.finish_turn(stop_reason);
    }

    async fn run_turn(&self) -> Option<String> {
        match self.run_steps().await {
            Ok(stop_reason) => stop_reason,
            Err(error) => self.fail(error).await,
        }
    }

    async fn run_steps(&self) -> anyhow::Result<Option<String>> {
        for _ in 0..self.max_steps {
            if let Step::Stop(stop_reason) = self.step().await? {
                return Ok(stop_reason);
            }
        }
        Ok(self.stop_at_step_limit().await)
    }

    async fn stop_at_step_limit(&self) -> Option<String> {
        self.app.lock().await.notice(format!(
            "Stopped after {} model calls in one turn.",
            self.max_steps
        ));
        None
    }

    async fn step(&self) -> anyhow::Result<Step> {
        let response = self.call_model().await?;
        if is_refusal(&response) {
            return Ok(self.discard_refused_output(&response).await);
        }
        self.handle_response(response).await
    }

    async fn call_model(&self) -> anyhow::Result<Response> {
        let messages = self.app.lock().await.messages();
        let definitions = self.tools.definitions();
        self.model.stream(&messages, &definitions, self.app).await
    }

    async fn handle_response(&self, response: Response) -> anyhow::Result<Step> {
        let stop_reason = response.stop_reason.clone();
        let action = next_action(&response);
        self.app
            .lock()
            .await
            .commit_assistant_output(content_to_keep(response.content, &action))
            .await?;
        Ok(match action {
            Action::RunTools(tool_uses) => self.run_tools(&tool_uses).await?,
            Action::ResumePausedTurn => Step::Continue,
            Action::Stop => Step::Stop(stop_reason),
        })
    }

    async fn run_tools(&self, tool_uses: &[Value]) -> anyhow::Result<Step> {
        let mut results = Vec::new();
        for tool_use in tool_uses {
            results.push(self.tool_result(tool_use).await);
        }
        self.app
            .lock()
            .await
            .commit(json!({ "role": "user", "content": results }))
            .await?;
        Ok(Step::Continue)
    }

    async fn tool_result(&self, tool_use: &Value) -> Value {
        let outcome = self.run_tool(tool_use).await;
        tool_result_block(&tool_use["id"], outcome)
    }

    async fn run_tool(&self, tool_use: &Value) -> anyhow::Result<String> {
        if tool_use["input"].get("__invalid_json").is_some() {
            return Err(anyhow!("tool input was not valid JSON"));
        }
        let name = tool_use["name"].as_str().unwrap_or_default();
        self.tools.run(name, &tool_use["input"]).await
    }

    async fn discard_refused_output(&self, response: &Response) -> Step {
        let category = response
            .stop_details
            .as_ref()
            .and_then(|d| d["category"].as_str())
            .unwrap_or("unspecified");
        self.app.lock().await.notice(format!(
            "The request was declined (category: {category}); output discarded."
        ));
        Step::Stop(response.stop_reason.clone())
    }

    async fn fail(&self, error: anyhow::Error) -> Option<String> {
        log::error!("{error:#}");
        self.app.lock().await.report_error(format!("{error:#}"));
        None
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
    after_last_fallback(content)
        .iter()
        .filter(|block| is_tool_use(block))
        .cloned()
        .collect()
}

// Blocks before a fallback are dropped from the next request, so their tool_uses must not be answered.
fn after_last_fallback(content: &[Value]) -> &[Value] {
    let start = content
        .iter()
        .rposition(|block| block["type"] == "fallback")
        .unwrap_or(0);
    content.get(start..).unwrap_or_default()
}

// A tool_use that is never run would leave the session without its tool_result, which the API rejects.
fn content_to_keep(content: Vec<Value>, action: &Action) -> Vec<Value> {
    match action {
        Action::RunTools(_) => content,
        Action::ResumePausedTurn | Action::Stop => without_tool_uses(content),
    }
}

fn without_tool_uses(content: Vec<Value>) -> Vec<Value> {
    content
        .into_iter()
        .filter(|block| !is_tool_use(block))
        .collect()
}

fn is_tool_use(block: &Value) -> bool {
    block["type"] == "tool_use"
}

fn tool_result_block(tool_use_id: &Value, outcome: anyhow::Result<String>) -> Value {
    let is_error = outcome.is_err();
    let content = outcome.unwrap_or_else(|error| format!("{error:#}"));
    json!({ "type": "tool_result", "tool_use_id": tool_use_id, "content": content, "is_error": is_error })
}

#[cfg(test)]
mod tests {
    use protocol::{BlockKind, ServerMsg};

    use super::*;
    use crate::broadcast::Receiver;
    use crate::model::{EventSink, ModelSpy, StreamEvent};
    use crate::state::{Event, drain, test_app};
    use crate::tools::ToolsSpy;

    struct Harness {
        agent: Agent,
        model: ModelSpy,
        tools: ToolsSpy,
        events: Receiver<'static, Event>,
    }

    async fn harness() -> Harness {
        let (app, store) = test_app(vec![json!({"role": "user", "content": "hi"})]);
        store.append.returns.set_fn(|_| Ok(()));
        let events = app.lock().await.connect_client().events;
        let (model, tools) = (ModelSpy::default(), ToolsSpy::default());
        tools
            .definitions
            .returns
            .set_fn(|_| vec![json!({"name": "echo"})]);
        let agent = Agent::new(app, Box::new(model.clone()), Box::new(tools.clone()), 3);
        Harness {
            agent,
            model,
            tools,
            events,
        }
    }

    // The spy does not capture the event sink, so streaming needs a hand-written model.
    struct StreamingModel;

    #[cfg_attr(feature = "send", async_trait::async_trait)]
    #[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
    impl Model for StreamingModel {
        async fn stream(
            &self,
            _messages: &[Value],
            _tools: &[Value],
            events: &dyn EventSink,
        ) -> anyhow::Result<Response> {
            events.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
            events.emit(StreamEvent::Delta("hel".into())).await;
            reply("end_turn", vec![text("hel")])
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

    async fn messages(harness: &Harness) -> Vec<Value> {
        harness.agent.app.lock().await.messages()
    }

    #[tokio::test]
    async fn end_turn_commits_reply_and_stops() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![text("hello")])]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
        assert_eq!(
            messages(&harness).await[1],
            json!({"role": "assistant", "content": [text("hello")]})
        );
    }

    #[tokio::test]
    async fn sends_session_and_tool_definitions_to_model() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![])]);
        harness.agent.run_turn().await;
        let (messages, tools) = harness.model.stream.arguments.take().remove(0);
        assert_eq!(messages, [json!({"role": "user", "content": "hi"})]);
        assert_eq!(tools, [json!({"name": "echo"})]);
    }

    #[tokio::test]
    async fn forwards_stream_events_to_clients() {
        let mut harness = harness().await;
        let agent = Agent::new(
            harness.agent.app,
            Box::new(StreamingModel),
            Box::new(harness.tools.clone()),
            3,
        );
        agent.run_turn().await;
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
        let harness = harness().await;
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
            messages(&harness).await[2],
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "out", "is_error": false}
            ]})
        );
    }

    #[tokio::test]
    async fn tool_failure_becomes_error_result() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply("tool_use", vec![tool_use("t1", json!({}))]),
            reply("end_turn", vec![]),
        ]);
        harness.tools.run.returns.set([Err(anyhow!("boom"))]);
        harness.agent.run_turn().await;
        assert_eq!(messages(&harness).await[2]["content"][0]["is_error"], true);
        assert_eq!(messages(&harness).await[2]["content"][0]["content"], "boom");
    }

    #[tokio::test]
    async fn invalid_tool_input_is_not_run() {
        let harness = harness().await;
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
            messages(&harness).await[2]["content"][0]["content"],
            "tool input was not valid JSON"
        );
    }

    #[tokio::test]
    async fn runs_every_tool_use_in_order() {
        let harness = harness().await;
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
        let ids: Vec<_> = messages(&harness).await[2]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["tool_use_id"].clone())
            .collect();
        assert_eq!(ids, [json!("a"), json!("b")]);
    }

    #[tokio::test]
    async fn tool_use_cut_off_by_max_tokens_is_not_kept() {
        let harness = harness().await;
        harness.model.stream.returns.set([reply(
            "max_tokens",
            vec![
                text("checking"),
                tool_use("t1", json!({"__invalid_json": "{\"a"})),
            ],
        )]);
        assert_eq!(
            harness.agent.run_turn().await.as_deref(),
            Some("max_tokens")
        );
        assert!(harness.tools.run.arguments.is_empty());
        assert_eq!(
            messages(&harness).await[1],
            json!({"role": "assistant", "content": [text("checking")]})
        );
    }

    #[tokio::test]
    async fn reply_that_is_only_a_cut_off_tool_use_is_not_committed() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply("max_tokens", vec![tool_use("t1", json!({}))])]);
        harness.agent.run_turn().await;
        assert_eq!(messages(&harness).await.len(), 1);
    }

    #[tokio::test]
    async fn tool_uses_before_a_fallback_are_not_run() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(
                "tool_use",
                vec![
                    tool_use("declined", json!({})),
                    json!({"type": "fallback"}),
                    tool_use("live", json!({})),
                ],
            ),
            reply("end_turn", vec![]),
        ]);
        harness.tools.run.returns.set([Ok("out".into())]);
        harness.agent.run_turn().await;
        let results = messages(&harness).await[2]["content"].clone();
        assert_eq!(results.as_array().unwrap().len(), 1);
        assert_eq!(results[0]["tool_use_id"], "live");
    }

    #[test]
    fn only_tool_uses_after_the_last_fallback_count() {
        let content = [
            tool_use("a", json!({})),
            json!({"type": "fallback"}),
            tool_use("b", json!({})),
            json!({"type": "fallback"}),
            tool_use("c", json!({})),
        ];
        assert_eq!(tool_uses(&content), [tool_use("c", json!({}))]);
    }

    #[tokio::test]
    async fn pause_turn_resends() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply("pause_turn", vec![text("a")]),
            reply("end_turn", vec![text("b")]),
        ]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
        assert_eq!(harness.model.stream.arguments.len(), 2);
    }

    #[tokio::test]
    async fn refusal_discards_output_with_notice() {
        let mut harness = harness().await;
        harness.model.stream.returns.set([Ok(Response {
            content: vec![text("partial")],
            stop_reason: Some("refusal".into()),
            stop_details: Some(json!({"category": "cyber"})),
        })]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("refusal"));
        assert_eq!(messages(&harness).await.len(), 1);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Notice {
                text: "The request was declined (category: cyber); output discarded.".into()
            }]
        );
    }

    #[tokio::test]
    async fn refusal_without_category_says_unspecified() {
        let mut harness = harness().await;
        harness.model.stream.returns.set([reply("refusal", vec![])]);
        harness.agent.run_turn().await;
        let events = drain(&mut harness.events);
        assert!(matches!(&events[0], ServerMsg::Notice { text } if text.contains("unspecified")));
    }

    #[tokio::test]
    async fn model_error_is_reported() {
        let mut harness = harness().await;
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
    async fn submitted_message_is_answered_and_the_turn_finished() {
        let mut harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply("end_turn", vec![])]);
        harness.agent.app.submit("go").await.unwrap();
        harness.agent.serve_next_turn().await;
        assert_eq!(
            drain(&mut harness.events),
            [
                ServerMsg::TurnStarted { text: "go".into() },
                ServerMsg::TurnDone {
                    stop_reason: Some("end_turn".into())
                }
            ]
        );
    }

    #[tokio::test]
    async fn turn_stops_at_the_step_limit() {
        let mut harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set_fn(|_| reply("pause_turn", vec![]));
        assert_eq!(harness.agent.run_turn().await, None);
        assert_eq!(harness.model.stream.arguments.len(), 3);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Notice {
                text: "Stopped after 3 model calls in one turn.".into()
            }]
        );
    }

    #[tokio::test]
    async fn turn_may_use_every_step() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply("pause_turn", vec![]),
            reply("pause_turn", vec![]),
            reply("end_turn", vec![]),
        ]);
        assert_eq!(harness.agent.run_turn().await.as_deref(), Some("end_turn"));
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
