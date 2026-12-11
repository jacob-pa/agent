use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::ControlFlow;

use anyhow::anyhow;

use crate::hub::{Hub, Work};
use crate::shutdown::Ending;
use crate::tools::Toolbox;
use llm::conversation::{Content, Message, ToolCall, ToolResult};
use llm::model::{Model, Response, StopReason};

pub struct Agent {
    hub: &'static Hub,
    model: Box<dyn Model>,
    tools: Toolbox,
    max_steps: u32,
}

type Step = ControlFlow<()>;

impl Agent {
    pub fn new(hub: &'static Hub, model: Box<dyn Model>, tools: Toolbox, max_steps: u32) -> Self {
        Self {
            hub,
            model,
            tools,
            max_steps,
        }
    }

    pub async fn run(&self) -> Ending {
        loop {
            match self.hub.next_work().await {
                Work::Turn => self.serve_turn().await,
                Work::Stop(ending) => return ending,
            }
        }
    }

    async fn serve_turn(&self) {
        self.run_turn().await;
        self.hub.lock().await.finish_turn();
    }

    async fn run_turn(&self) {
        if let Err(error) = self.run_steps().await {
            self.fail(error).await;
        }
    }

    // Messages that arrive mid-turn are read before the next model call, and keep the turn going.
    async fn run_steps(&self) -> anyhow::Result<()> {
        for _ in 0..self.max_steps {
            if self.hub.lock().await.is_shutting_down() {
                return Ok(());
            }
            self.hub.lock().await.insert_queued().await?;
            if self.step().await?.is_break() && !self.hub.lock().await.has_queued() {
                return Ok(());
            }
        }
        self.stop_at_step_limit().await;
        Ok(())
    }

    async fn stop_at_step_limit(&self) {
        self.hub.lock().await.notice(format!(
            "Stopped after {} model calls in one turn.",
            self.max_steps
        ));
    }

    async fn step(&self) -> anyhow::Result<Step> {
        let response = self.call_model().await?;
        if let Some(StopReason::Refusal { category }) = &response.stop_reason {
            self.announce_discarded_refusal(category.as_deref()).await;
            return Ok(ControlFlow::Break(()));
        }
        self.handle_response(response).await
    }

    async fn call_model(&self) -> anyhow::Result<Response> {
        let messages = self.hub.lock().await.messages();
        let definitions = self.tools.definitions();
        self.model.stream(&messages, &definitions, self.hub).await
    }

    async fn handle_response(&self, response: Response) -> anyhow::Result<Step> {
        let calls = calls_to_run(&response);
        self.hub
            .lock()
            .await
            .commit_assistant_output(content_to_keep(response.content, &calls))
            .await?;
        if !calls.is_empty() {
            return self.run_tools(&calls).await;
        }
        Ok(match response.stop_reason {
            Some(StopReason::PauseTurn) => ControlFlow::Continue(()),
            _ => ControlFlow::Break(()),
        })
    }

    async fn run_tools(&self, calls: &[ToolCall]) -> anyhow::Result<Step> {
        let mut results = Vec::new();
        for call in calls {
            results.push(Content::ToolResult(self.tool_result(call).await));
        }
        self.hub.lock().await.commit(Message::user(results)).await?;
        Ok(ControlFlow::Continue(()))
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

    async fn fail(&self, error: anyhow::Error) {
        log::error!("{error:#}");
        self.hub.lock().await.report_error(format!("{error:#}"));
    }
}

fn calls_to_run(response: &Response) -> Vec<ToolCall> {
    match response.stop_reason {
        Some(StopReason::ToolUse) => tool_calls(&response.content),
        _ => Vec::new(),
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
fn content_to_keep(content: Vec<Content>, calls: &[ToolCall]) -> Vec<Content> {
    if calls.is_empty() {
        without_tool_calls(content)
    } else {
        content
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
    use ui_protocol::{BlockKind, Incoming, ServerMsg};

    use super::*;
    use crate::broadcast::Receiver;
    use crate::hub::{drain, test_hub};
    use crate::platform::store::StoreSpy;
    use crate::tools::{Tool, ToolSpy};
    use llm::conversation::{ToolSpec, parse_tool_input};
    use llm::model::{EventSink, Model, StreamEvent};

    #[autospy::autospy(external)]
    #[async_trait::async_trait]
    trait Model {
        async fn stream(
            &self,
            messages: &[Message],
            tools: &[ToolSpec],
            #[autospy(ignore)] events: &dyn EventSink,
        ) -> anyhow::Result<Response>;
    }

    struct Harness {
        agent: Agent,
        model: ModelSpy,
        tools: ToolSpy,
        store: StoreSpy,
        events: Receiver<'static, ServerMsg>,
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

    struct InterruptedModel {
        hub: &'static Hub,
        spy: ModelSpy,
        interrupted: core::sync::atomic::AtomicBool,
    }

    #[cfg_attr(feature = "send", async_trait::async_trait)]
    #[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
    impl Model for InterruptedModel {
        async fn stream(
            &self,
            messages: &[Message],
            tools: &[ToolSpec],
            events: &dyn EventSink,
        ) -> anyhow::Result<Response> {
            if !self
                .interrupted
                .swap(true, core::sync::atomic::Ordering::Relaxed)
            {
                self.hub.submit("also").await.unwrap();
            }
            self.spy.stream(messages, tools, events).await
        }
    }

    fn interrupted_agent(harness: &Harness) -> Agent {
        let model = InterruptedModel {
            hub: harness.agent.hub,
            spy: harness.model.clone(),
            interrupted: core::sync::atomic::AtomicBool::new(false),
        };
        Agent::new(
            harness.agent.hub,
            Box::new(model),
            toolbox(&harness.tools),
            3,
        )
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
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
            .set([reply(refusal, vec![text("partial")])]);
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
        harness.agent.run_turn().await;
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
                ServerMsg::TurnDone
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
        assert_eq!(harness.agent.run().await, Ending::Detached);
        assert_eq!(harness.tools.run.arguments.len(), 1);
        assert_eq!(
            drain(&mut harness.events).last(),
            Some(&ServerMsg::TurnDone)
        );
    }

    #[tokio::test]
    async fn a_message_sent_mid_turn_reaches_the_next_model_call() {
        let harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::ToolUse, vec![tool_call("t1", json!({}))]),
            reply(StopReason::EndTurn, vec![]),
        ]);
        harness.tools.run.returns.set([Ok("out".into())]);
        harness.agent.hub.submit("go").await.unwrap();
        interrupted_agent(&harness).serve_turn().await;
        let (seen, _) = harness.model.stream.arguments.take().remove(1);
        assert_eq!(
            seen[3..],
            [
                Message::user(vec![tool_result("t1", "out", false)]),
                Message::user_text("also")
            ]
        );
    }

    #[tokio::test]
    async fn a_message_waiting_when_the_model_stops_keeps_the_turn_going() {
        let mut harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::EndTurn, vec![text("first")]),
            reply(StopReason::EndTurn, vec![text("second")]),
        ]);
        harness.agent.hub.submit("go").await.unwrap();
        interrupted_agent(&harness).serve_turn().await;
        assert_eq!(
            messages(&harness).await[2..],
            [
                Message::assistant(vec![text("first")]),
                Message::user_text("also"),
                Message::assistant(vec![text("second")])
            ]
        );
        assert_eq!(
            drain(&mut harness.events),
            [
                ServerMsg::TurnStarted { text: "go".into() },
                ServerMsg::Queued(Incoming::user("also")),
                ServerMsg::Inserted(Incoming::user("also")),
                ServerMsg::TurnDone
            ]
        );
    }

    fn shutdown_call() -> Content {
        Content::ToolCall(ToolCall {
            id: "s1".into(),
            name: "shutdown".into(),
            input: json!({}),
            extra: None,
        })
    }

    fn shutting_down_agent(harness: &Harness) -> Agent {
        let hub = harness.agent.hub;
        let tool = crate::tools::shutdown::ShutdownTool::new(hub);
        let tools = Toolbox::new(vec![Box::new(tool) as Box<dyn Tool>]);
        Agent::new(hub, Box::new(harness.model.clone()), tools, 3)
    }

    #[tokio::test]
    async fn a_shutdown_ends_the_turn_and_the_run_once_its_result_is_saved() {
        let mut harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::ToolUse, vec![shutdown_call()])]);
        harness.agent.hub.submit("go").await.unwrap();
        let ending = shutting_down_agent(&harness).run().await;
        assert_eq!(ending, Ending::Shutdown(crate::shutdown::Shutdown::Stop));
        let result = Content::ToolResult(ToolResult {
            call_id: "s1".into(),
            name: "shutdown".into(),
            output: "Shutting down.".into(),
            is_error: false,
        });
        assert_eq!(
            messages(&harness).await[2..],
            [
                Message::assistant(vec![shutdown_call()]),
                Message::user(vec![result])
            ]
        );
        assert_eq!(
            drain(&mut harness.events)[1..],
            [
                ServerMsg::Notice {
                    text: "Shutting down.".into()
                },
                ServerMsg::TurnDone
            ]
        );
    }

    #[tokio::test]
    async fn run_returns_at_once_when_detached_while_idle() {
        let harness = harness().await;
        harness.agent.hub.detach().await;
        assert_eq!(harness.agent.run().await, Ending::Detached);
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
        harness.agent.run_turn().await;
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
        let mut harness = harness().await;
        harness.model.stream.returns.set([
            reply(StopReason::PauseTurn, vec![]),
            reply(StopReason::PauseTurn, vec![]),
            reply(StopReason::EndTurn, vec![]),
        ]);
        harness.agent.run_turn().await;
        assert_eq!(harness.model.stream.arguments.len(), 3);
        assert_eq!(drain(&mut harness.events), []);
    }

    #[tokio::test]
    async fn tool_use_without_tool_calls_stops() {
        let harness = harness().await;
        harness
            .model
            .stream
            .returns
            .set([reply(StopReason::ToolUse, vec![text("hi")])]);
        harness.agent.run_turn().await;
        assert_eq!(harness.model.stream.arguments.len(), 1);
    }

    #[tokio::test]
    async fn missing_stop_reason_stops() {
        let harness = harness().await;
        harness.model.stream.returns.set([Ok(Response::default())]);
        harness.agent.run_turn().await;
        assert_eq!(harness.model.stream.arguments.len(), 1);
    }

    #[test]
    fn other_stop_reason_stops() {
        let response = Response {
            stop_reason: Some(StopReason::Other("safety".into())),
            content: vec![tool_call("t", json!({}))],
        };
        assert!(calls_to_run(&response).is_empty());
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
            calls_to_run(&response),
            [call("a", json!({})), call("b", json!({}))]
        );
    }
}
