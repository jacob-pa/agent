use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;

use crate::conversation::{Content, Message, ToolCall, ToolResult};
use crate::hub::{Hub, Work};
use crate::model::{Model, Response, StopReason};
use crate::tools::Toolbox;

pub struct Agent {
    hub: &'static Hub,
    model: Box<dyn Model>,
    tools: Toolbox,
    max_steps: u32,
}

#[derive(Debug, PartialEq)]
enum Step {
    Continue,
    Stop(Option<StopReason>),
}

#[derive(Debug, PartialEq)]
enum Action {
    RunTools(Vec<ToolCall>),
    ResumePausedTurn,
    Stop,
}

impl Agent {
    pub fn new(hub: &'static Hub, model: Box<dyn Model>, tools: Toolbox, max_steps: u32) -> Self {
        Self {
            hub,
            model,
            tools,
            max_steps,
        }
    }

    pub async fn run(&self) {
        while self.hub.next_work().await == Work::Turn {
            self.serve_turn().await;
        }
    }

    async fn serve_turn(&self) {
        let stop_reason = self.run_turn().await;
        self.hub.lock().await.finish_turn(stop_reason);
    }

    async fn run_turn(&self) -> Option<StopReason> {
        match self.run_steps().await {
            Ok(stop_reason) => stop_reason,
            Err(error) => self.fail(error).await,
        }
    }

    async fn run_steps(&self) -> anyhow::Result<Option<StopReason>> {
        for _ in 0..self.max_steps {
            if let Step::Stop(stop_reason) = self.step().await? {
                return Ok(stop_reason);
            }
        }
        Ok(self.stop_at_step_limit().await)
    }

    async fn stop_at_step_limit(&self) -> Option<StopReason> {
        self.hub.lock().await.notice(format!(
            "Stopped after {} model calls in one turn.",
            self.max_steps
        ));
        None
    }

    async fn step(&self) -> anyhow::Result<Step> {
        let response = self.call_model().await?;
        if let Some(StopReason::Refusal { category }) = &response.stop_reason {
            self.announce_discarded_refusal(category.as_deref()).await;
            return Ok(Step::Stop(response.stop_reason));
        }
        self.handle_response(response).await
    }

    async fn call_model(&self) -> anyhow::Result<Response> {
        let messages = self.hub.lock().await.messages();
        let definitions = self.tools.definitions();
        self.model.stream(&messages, &definitions, self.hub).await
    }

    async fn handle_response(&self, response: Response) -> anyhow::Result<Step> {
        let action = next_action(&response);
        self.hub
            .lock()
            .await
            .commit_assistant_output(content_to_keep(response.content, &action))
            .await?;
        Ok(match action {
            Action::RunTools(calls) => self.run_tools(&calls).await?,
            Action::ResumePausedTurn => Step::Continue,
            Action::Stop => Step::Stop(response.stop_reason),
        })
    }

    async fn run_tools(&self, calls: &[ToolCall]) -> anyhow::Result<Step> {
        let mut results = Vec::new();
        for call in calls {
            results.push(Content::ToolResult(self.tool_result(call).await));
        }
        self.hub.lock().await.commit(Message::user(results)).await?;
        Ok(Step::Continue)
    }

    async fn tool_result(&self, call: &ToolCall) -> ToolResult {
        let outcome = self.run_tool(call).await;
        ToolResult {
            call_id: call.id.clone(),
            name: call.name.clone(),
            is_error: outcome.is_err(),
            output: outcome.unwrap_or_else(|error| format!("{error:#}")),
        }
    }

    async fn run_tool(&self, call: &ToolCall) -> anyhow::Result<String> {
        if !call.has_valid_input() {
            return Err(anyhow!("tool input was not valid JSON"));
        }
        self.tools.run(&call.name, &call.input).await
    }

    async fn announce_discarded_refusal(&self, category: Option<&str>) {
        let category = category.unwrap_or("unspecified");
        self.hub.lock().await.notice(format!(
            "The request was declined (category: {category}); output discarded."
        ));
    }

    async fn fail(&self, error: anyhow::Error) -> Option<StopReason> {
        log::error!("{error:#}");
        self.hub.lock().await.report_error(format!("{error:#}"));
        None
    }
}

fn next_action(response: &Response) -> Action {
    match response.stop_reason {
        Some(StopReason::ToolUse) => run_tools_or_stop(tool_calls(&response.content)),
        Some(StopReason::PauseTurn) => Action::ResumePausedTurn,
        _ => Action::Stop,
    }
}

fn run_tools_or_stop(calls: Vec<ToolCall>) -> Action {
    if calls.is_empty() {
        Action::Stop
    } else {
        Action::RunTools(calls)
    }
}

fn tool_calls(content: &[Content]) -> Vec<ToolCall> {
    content
        .iter()
        .filter_map(|block| match block {
            Content::ToolCall(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

// A tool call that is never run would leave the session without its result, which APIs reject.
fn content_to_keep(content: Vec<Content>, action: &Action) -> Vec<Content> {
    match action {
        Action::RunTools(_) => content,
        Action::ResumePausedTurn | Action::Stop => without_tool_calls(content),
    }
}

fn without_tool_calls(content: Vec<Content>) -> Vec<Content> {
    content
        .into_iter()
        .filter(|block| !matches!(block, Content::ToolCall(_)))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use ui_protocol::{BlockKind, ServerMsg};

    use super::*;
    use crate::broadcast::Receiver;
    use crate::conversation::{ToolSpec, parse_tool_input};
    use crate::hub::{Event, drain, test_hub};
    use crate::model::{EventSink, ModelSpy, StreamEvent};
    use crate::platform::store::StoreSpy;
    use crate::tools::{Tool, ToolSpy};

    struct Harness {
        agent: Agent,
        model: ModelSpy,
        tools: ToolSpy,
        store: StoreSpy,
        events: Receiver<'static, Event>,
    }

    fn echo_spec() -> ToolSpec {
        ToolSpec {
            name: "echo".into(),
            description: "Echoes".into(),
            input_schema: json!({"type": "object"}),
        }
    }

    async fn harness() -> Harness {
        let (hub, store) = test_hub(vec![Message::user_text("hi")]);
        store.append.returns.set_fn(|_| Ok(()));
        let events = hub.lock().await.connect_client().events;
        let (model, tools) = (ModelSpy::default(), ToolSpy::default());
        tools.spec.returns.set_fn(|_| echo_spec());
        let agent = Agent::new(hub, Box::new(model.clone()), toolbox(&tools), 3);
        Harness {
            agent,
            model,
            tools,
            store,
            events,
        }
    }

    fn toolbox(tool: &ToolSpy) -> Toolbox {
        Toolbox::new(vec![Box::new(tool.clone()) as Box<dyn Tool>])
    }

    // The spy does not capture the event sink, so streaming needs a hand-written model.
    struct StreamingModel;

    #[cfg_attr(feature = "send", async_trait::async_trait)]
    #[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
    impl Model for StreamingModel {
        async fn stream(
            &self,
            _messages: &[Message],
            _tools: &[ToolSpec],
            events: &dyn EventSink,
        ) -> anyhow::Result<Response> {
            events.emit(StreamEvent::BlockStart(BlockKind::Text)).await;
            events.emit(StreamEvent::Delta("hel".into())).await;
            reply(StopReason::EndTurn, vec![text("hel")])
        }
    }

    fn reply(stop_reason: StopReason, content: Vec<Content>) -> anyhow::Result<Response> {
        Ok(Response {
            content,
            stop_reason: Some(stop_reason),
        })
    }

    fn text(text: &str) -> Content {
        Content::text(text)
    }

    fn call(id: &str, input: Value) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "echo".into(),
            input,
            extra: None,
        }
    }

    fn tool_call(id: &str, input: Value) -> Content {
        Content::ToolCall(call(id, input))
    }

    fn tool_result(id: &str, output: &str, is_error: bool) -> Content {
        Content::ToolResult(ToolResult {
            call_id: id.into(),
            name: "echo".into(),
            output: output.into(),
            is_error,
        })
    }

    async fn messages(harness: &Harness) -> Vec<Message> {
        harness.agent.hub.lock().await.messages()
    }

    #[tokio::test]
    async fn end_turn_commits_reply_and_stops() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::EndTurn, vec![text("hello")])]);
        assert_eq!(harness.agent.run_turn().await, Some(StopReason::EndTurn));
        assert_eq!(
            messages(&harness).await[1],
            Message::assistant(vec![text("hello")])
        );
    }

    #[tokio::test]
    async fn sends_session_and_tool_definitions_to_model() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::EndTurn, vec![])]);
        harness.agent.run_turn().await;
        let (messages, tools) = harness.model.stream.arguments.take().remove(0);
        assert_eq!(messages, [Message::user_text("hi")]);
        assert_eq!(tools, [echo_spec()]);
    }

    #[tokio::test]
    async fn forwards_stream_events_to_clients() {
        let mut harness = harness().await;
        let agent = Agent::new(
            harness.agent.hub,
            Box::new(StreamingModel),
            toolbox(&harness.tools),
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
            reply(StopReason::ToolUse, vec![tool_call("t1", json!({"x": 1}))]),
            reply(StopReason::EndTurn, vec![text("done")]),
        ]);
        harness.tools.run.returns.set([Ok("out".into())]);
        assert_eq!(harness.agent.run_turn().await, Some(StopReason::EndTurn));
        assert_eq!(harness.tools.run.arguments, [json!({"x": 1})]);
        assert_eq!(
            messages(&harness).await[2],
            Message::user(vec![tool_result("t1", "out", false)])
        );
    }

    #[tokio::test]
    async fn tool_failure_becomes_error_result() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::ToolUse, vec![tool_call("t1", json!({}))]),
            reply(StopReason::EndTurn, vec![]),
        ]);
        harness.tools.run.returns.set([Err(anyhow!("boom"))]);
        harness.agent.run_turn().await;
        assert_eq!(
            messages(&harness).await[2],
            Message::user(vec![tool_result("t1", "boom", true)])
        );
    }

    #[tokio::test]
    async fn invalid_tool_input_is_not_run() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(
                StopReason::ToolUse,
                vec![tool_call("t1", parse_tool_input("{"))],
            ),
            reply(StopReason::EndTurn, vec![]),
        ]);
        harness.agent.run_turn().await;
        assert!(harness.tools.run.arguments.is_empty());
        assert_eq!(
            messages(&harness).await[2],
            Message::user(vec![tool_result(
                "t1",
                "tool input was not valid JSON",
                true
            )])
        );
    }

    #[tokio::test]
    async fn runs_every_tool_call_in_order() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(
                StopReason::ToolUse,
                vec![
                    tool_call("a", json!(1)),
                    text("between"),
                    tool_call("b", json!(2)),
                ],
            ),
            reply(StopReason::EndTurn, vec![]),
        ]);
        harness
            .tools
            .run
            .returns
            .set([Ok("1".into()), Ok("2".into())]);
        harness.agent.run_turn().await;
        assert_eq!(
            messages(&harness).await[2],
            Message::user(vec![
                tool_result("a", "1", false),
                tool_result("b", "2", false)
            ])
        );
    }

    #[tokio::test]
    async fn tool_call_cut_off_by_max_tokens_is_not_kept() {
        let harness = harness().await;
        harness.model.stream.returns.set([reply(
            StopReason::MaxTokens,
            vec![text("checking"), tool_call("t1", parse_tool_input("{\"a"))],
        )]);
        assert_eq!(harness.agent.run_turn().await, Some(StopReason::MaxTokens));
        assert!(harness.tools.run.arguments.is_empty());
        assert_eq!(
            messages(&harness).await[1],
            Message::assistant(vec![text("checking")])
        );
    }

    #[tokio::test]
    async fn reply_that_is_only_a_cut_off_tool_call_is_not_committed() {
        let harness = harness().await;
        harness.model.stream.returns.set([reply(
            StopReason::MaxTokens,
            vec![tool_call("t1", json!({}))],
        )]);
        harness.agent.run_turn().await;
        assert_eq!(messages(&harness).await.len(), 1);
    }

    #[tokio::test]
    async fn pause_turn_resends() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::PauseTurn, vec![text("a")]),
            reply(StopReason::EndTurn, vec![text("b")]),
        ]);
        assert_eq!(harness.agent.run_turn().await, Some(StopReason::EndTurn));
        assert_eq!(harness.model.stream.arguments.len(), 2);
    }

    #[tokio::test]
    async fn refusal_discards_output_with_notice() {
        let mut harness = harness().await;
        let refusal = StopReason::Refusal {
            category: Some("cyber".into()),
        };
        harness
            .model
            .stream
            .returns
            .set([reply(refusal.clone(), vec![text("partial")])]);
        assert_eq!(harness.agent.run_turn().await, Some(refusal));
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
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::Refusal { category: None }, vec![])]);
        harness.agent.run_turn().await;
        let events = drain(&mut harness.events);
        assert!(matches!(&events[0], ServerMsg::Notice { text } if text.contains("unspecified")));
    }

    fn saving_fails_from(harness: &Harness, first_failing_save: usize) {
        let saves = std::sync::atomic::AtomicUsize::new(0);
        harness.store.append.returns.set_fn(move |_| {
            match saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < first_failing_save {
                true => Ok(()),
                false => Err(anyhow!("disk full")),
            }
        });
    }

    #[tokio::test]
    async fn reply_that_cannot_be_saved_ends_the_turn_with_an_error() {
        let mut harness = harness().await;
        saving_fails_from(&harness, 0);
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::EndTurn, vec![text("hello")])]);
        assert_eq!(harness.agent.run_turn().await, None);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Error {
                message: "saving session: disk full".into()
            }]
        );
    }

    #[tokio::test]
    async fn tool_results_that_cannot_be_saved_end_the_turn_with_an_error() {
        let mut harness = harness().await;
        saving_fails_from(&harness, 1);
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::ToolUse, vec![tool_call("t1", json!({}))])]);
        harness.tools.run.returns.set([Ok("out".into())]);
        assert_eq!(harness.agent.run_turn().await, None);
        assert_eq!(harness.model.stream.arguments.len(), 1);
        assert_eq!(
            drain(&mut harness.events),
            [ServerMsg::Error {
                message: "saving session: disk full".into()
            }]
        );
    }

    #[tokio::test]
    async fn model_error_is_logged() {
        crate::test_log::capture();
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([Err(anyhow::anyhow!("overloaded"))]);
        harness.agent.run_turn().await;
        assert!(crate::test_log::logged("ERROR overloaded"));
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
            .set([reply(StopReason::EndTurn, vec![])]);
        harness.agent.hub.submit("go").await.unwrap();
        harness.agent.serve_turn().await;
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
    async fn run_finishes_the_submitted_turn_then_returns_once_detached() {
        let mut harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::ToolUse, vec![tool_call("t1", json!({}))]),
            reply(StopReason::EndTurn, vec![text("done")]),
        ]);
        harness.tools.run.returns.set([Ok("out".into())]);
        harness.agent.hub.submit("go").await.unwrap();
        harness.agent.hub.detach().await;
        harness.agent.run().await;
        assert_eq!(harness.tools.run.arguments.len(), 1);
        assert_eq!(
            drain(&mut harness.events).last(),
            Some(&ServerMsg::TurnDone {
                stop_reason: Some("end_turn".into())
            })
        );
    }

    #[tokio::test]
    async fn run_returns_at_once_when_detached_while_idle() {
        let harness = harness().await;
        harness.agent.hub.detach().await;
        harness.agent.run().await;
        assert!(harness.model.stream.arguments.is_empty());
    }

    #[tokio::test]
    async fn turn_stops_at_the_step_limit() {
        let mut harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set_fn(|_| reply(StopReason::PauseTurn, vec![]));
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
            reply(StopReason::PauseTurn, vec![]),
            reply(StopReason::PauseTurn, vec![]),
            reply(StopReason::EndTurn, vec![]),
        ]);
        assert_eq!(harness.agent.run_turn().await, Some(StopReason::EndTurn));
    }

    #[test]
    fn tool_use_without_tool_calls_stops() {
        let response = Response {
            stop_reason: Some(StopReason::ToolUse),
            ..Response::default()
        };
        assert_eq!(next_action(&response), Action::Stop);
    }

    #[test]
    fn missing_stop_reason_stops() {
        assert_eq!(next_action(&Response::default()), Action::Stop);
    }

    #[test]
    fn other_stop_reason_stops() {
        let response = Response {
            stop_reason: Some(StopReason::Other("safety".into())),
            content: vec![tool_call("t", json!({}))],
        };
        assert_eq!(next_action(&response), Action::Stop);
    }

    #[test]
    fn tool_use_runs_every_call() {
        let response = Response {
            stop_reason: Some(StopReason::ToolUse),
            content: vec![
                tool_call("a", json!({})),
                text("x"),
                tool_call("b", json!({})),
            ],
        };
        assert_eq!(
            next_action(&response),
            Action::RunTools(vec![call("a", json!({})), call("b", json!({}))])
        );
    }
}
