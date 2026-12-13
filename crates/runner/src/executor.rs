//! Serves a [`Toolbox`] over the tool-host link, for a device that only runs tools. Calls run one
//! at a time in the order they arrive; a cancel drops the call that is running, or removes one
//! that is still waiting.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Debug;
use core::pin::pin;

use anyhow::anyhow;
use embassy_futures::select::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::Value;
use ui_protocol::tool_host::executor::{Action, Executor};
use ui_protocol::tool_host::{CallOutcome, HostMsg, RunnerMsg, ToolInfo};

use crate::tools::Toolbox;

#[derive(Debug, PartialEq)]
enum Flow {
    Continue,
    Stop,
}

struct Call {
    id: u64,
    name: String,
    input_json: String,
}

pub async fn serve<S, I>(toolbox: &Toolbox, sink: S, incoming: I)
where
    S: Sink<Vec<u8>, Error: Debug>,
    I: Stream<Item = Vec<u8>>,
{
    log::info!("host connected");
    let mut server = Server {
        toolbox,
        sink: pin!(sink),
        state: Executor::default(),
        waiting: VecDeque::new(),
    };
    if let Err(error) = server.relay(pin!(incoming)).await {
        log::warn!("host connection failed: {error:#}");
    }
    let _ = server.sink.close().await;
    log::info!("host disconnected");
}

struct Server<'a, S> {
    toolbox: &'a Toolbox,
    sink: S,
    state: Executor,
    waiting: VecDeque<Call>,
}

impl<S: Sink<Vec<u8>, Error: Debug> + Unpin> Server<'_, S> {
    async fn relay<I: Stream<Item = Vec<u8>> + Unpin>(
        &mut self,
        mut incoming: I,
    ) -> anyhow::Result<()> {
        loop {
            let flow = match self.waiting.pop_front() {
                Some(call) => self.run_call(call, &mut incoming).await?,
                None => self.on_frame(incoming.next().await).await?,
            };
            if flow == Flow::Stop {
                self.state.disconnected();
                return Ok(());
            }
        }
    }

    async fn run_call<I: Stream<Item = Vec<u8>> + Unpin>(
        &mut self,
        call: Call,
        incoming: &mut I,
    ) -> anyhow::Result<Flow> {
        let toolbox = self.toolbox;
        let mut running = pin!(run_tool(toolbox, &call));
        loop {
            match select(running.as_mut(), incoming.next()).await {
                Either::First(outcome) => return self.finish(call.id, outcome).await,
                Either::Second(frame) => {
                    if self.on_frame(frame).await? == Flow::Stop {
                        return Ok(Flow::Stop);
                    }
                    if !self.state.is_running(call.id) {
                        return Ok(Flow::Continue);
                    }
                }
            }
        }
    }

    async fn finish(&mut self, id: u64, outcome: CallOutcome) -> anyhow::Result<Flow> {
        let message = self.state.finished(id, outcome);
        self.send(message.expect("a call that finishes was running"))
            .await?;
        Ok(Flow::Continue)
    }

    async fn on_frame(&mut self, frame: Option<Vec<u8>>) -> anyhow::Result<Flow> {
        let Some(bytes) = frame else {
            return Ok(Flow::Stop);
        };
        match HostMsg::decode(&bytes) {
            Ok(message) => self.on_message(message).await,
            Err(error) => {
                log::warn!("bad host message: {error}");
                Ok(Flow::Continue)
            }
        }
    }

    async fn on_message(&mut self, message: HostMsg) -> anyhow::Result<Flow> {
        match self.state.receive(message) {
            Action::ListTools => self.send(RunnerMsg::Tools(self.tool_infos())).await?,
            Action::Run {
                id,
                name,
                input_json,
            } => self.waiting.push_back(Call {
                id,
                name,
                input_json,
            }),
            Action::Abort { id } => self.waiting.retain(|call| call.id != id),
            Action::Refuse(message) => self.send(message).await?,
            Action::Ignore => {}
        }
        Ok(Flow::Continue)
    }

    fn tool_infos(&self) -> Vec<ToolInfo> {
        self.toolbox
            .definitions()
            .into_iter()
            .map(|spec| ToolInfo {
                name: spec.name,
                description: spec.description,
                input_schema_json: spec.input_schema.to_string(),
            })
            .collect()
    }

    async fn send(&mut self, message: RunnerMsg) -> anyhow::Result<()> {
        self.sink
            .send(message.encode())
            .await
            .map_err(|error| anyhow!("sending to the host: {error:?}"))
    }
}

async fn run_tool(toolbox: &Toolbox, call: &Call) -> CallOutcome {
    let outcome = match serde_json::from_str::<Value>(&call.input_json) {
        Ok(input) => toolbox.run(&call.name, &input).await,
        Err(error) => Err(anyhow!("tool input was not valid JSON: {error}")),
    };
    match outcome {
        Ok(output) => CallOutcome::Output(output),
        Err(error) => CallOutcome::Error(format!("{error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::vec;

    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;
    use crate::tools::Tool;

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Text {
        text: String,
    }

    struct Echo;

    #[async_trait::async_trait]
    impl Tool for Echo {
        type Input = Text;

        const NAME: &'static str = "echo";

        fn description(&self) -> String {
            "Echoes".into()
        }

        async fn run(&self, input: Text) -> anyhow::Result<String> {
            match input.text.as_str() {
                "fail" => Err(anyhow!("it failed")),
                _ => Ok(input.text),
            }
        }
    }

    #[derive(Deserialize, JsonSchema)]
    struct Nothing {}

    struct Hang;

    #[async_trait::async_trait]
    impl Tool for Hang {
        type Input = Nothing;

        const NAME: &'static str = "hang";

        fn description(&self) -> String {
            "Never finishes".into()
        }

        async fn run(&self, _input: Nothing) -> anyhow::Result<String> {
            core::future::pending().await
        }
    }

    struct Slow;

    #[async_trait::async_trait]
    impl Tool for Slow {
        type Input = Nothing;

        const NAME: &'static str = "slow";

        fn description(&self) -> String {
            "Takes a moment".into()
        }

        async fn run(&self, _input: Nothing) -> anyhow::Result<String> {
            tokio::task::yield_now().await;
            Ok("slept".into())
        }
    }

    fn toolbox() -> Toolbox {
        Toolbox::new(vec![Box::new(Echo), Box::new(Hang), Box::new(Slow)])
    }

    fn call(id: u64, name: &str, input_json: &str) -> HostMsg {
        HostMsg::CallTool {
            id,
            name: name.into(),
            input_json: input_json.into(),
        }
    }

    fn echo(id: u64, text: &str) -> HostMsg {
        call(id, "echo", &format!("{{\"text\":\"{text}\"}}"))
    }

    fn output(id: u64, text: &str) -> RunnerMsg {
        RunnerMsg::Result {
            id,
            outcome: CallOutcome::Output(text.into()),
        }
    }

    fn error(id: u64, text: &str) -> RunnerMsg {
        RunnerMsg::Result {
            id,
            outcome: CallOutcome::Error(text.into()),
        }
    }

    async fn serve_all(frames: Vec<Vec<u8>>) -> Vec<RunnerMsg> {
        let mut out = Vec::new();
        serve(&toolbox(), &mut out, futures_util::stream::iter(frames)).await;
        out.iter()
            .map(|bytes| RunnerMsg::decode(bytes).unwrap())
            .collect()
    }

    async fn serve_messages(messages: Vec<HostMsg>) -> Vec<RunnerMsg> {
        serve_all(messages.into_iter().map(HostMsg::encode).collect()).await
    }

    #[tokio::test]
    async fn lists_every_tool_with_its_schema() {
        let sent = serve_messages(vec![HostMsg::ListTools]).await;
        let shown = format!("{sent:?}");
        for expected in [
            "\"echo\"",
            "\"hang\"",
            "\"slow\"",
            "Echoes",
            "Never finishes",
        ] {
            assert!(shown.contains(expected), "{expected} not in {shown}");
        }
        assert!(shown.contains("required"), "{shown}");
    }

    #[tokio::test]
    async fn runs_a_call_and_sends_its_output() {
        assert_eq!(serve_messages(vec![echo(4, "hi")]).await, [output(4, "hi")]);
    }

    #[tokio::test]
    async fn calls_run_in_order() {
        let sent = serve_messages(vec![echo(1, "a"), echo(2, "b")]).await;
        assert_eq!(sent, [output(1, "a"), output(2, "b")]);
    }

    #[tokio::test]
    async fn a_failing_tool_sends_an_error() {
        let sent = serve_messages(vec![echo(1, "fail")]).await;
        assert_eq!(sent, [error(1, "it failed")]);
    }

    #[tokio::test]
    async fn an_unknown_tool_sends_an_error() {
        let sent = serve_messages(vec![call(1, "nope", "{}")]).await;
        assert_eq!(sent, [error(1, "unknown tool: nope")]);
    }

    #[tokio::test]
    async fn input_that_is_not_json_sends_an_error() {
        let sent = serve_messages(vec![call(1, "echo", "{")]).await;
        let text = format!("{sent:?}");
        assert!(text.contains("tool input was not valid JSON"), "{text}");
    }

    #[tokio::test]
    async fn invalid_tool_input_sends_an_error() {
        let sent = serve_messages(vec![call(1, "echo", "{}")]).await;
        assert_eq!(sent, [error(1, "invalid input: missing field `text`")]);
    }

    #[tokio::test]
    async fn cancelling_the_running_call_drops_it_and_sends_no_result() {
        let sent = serve_messages(vec![
            call(1, "hang", "{}"),
            HostMsg::CancelCall { id: 1 },
            echo(2, "after"),
        ])
        .await;
        assert_eq!(sent, [output(2, "after")]);
    }

    #[tokio::test]
    async fn cancelling_a_waiting_call_removes_it() {
        let sent = serve_messages(vec![
            call(1, "hang", "{}"),
            echo(2, "never"),
            HostMsg::CancelCall { id: 2 },
            HostMsg::CancelCall { id: 1 },
            echo(3, "last"),
        ])
        .await;
        assert_eq!(sent, [output(3, "last")]);
    }

    #[tokio::test]
    async fn a_repeated_call_id_is_refused_and_the_first_call_goes_on() {
        let sent = serve_messages(vec![call(1, "slow", "{}"), echo(1, "again")]).await;
        assert_eq!(
            sent,
            [error(1, "call 1 is already running"), output(1, "slept")]
        );
    }

    #[tokio::test]
    async fn the_host_can_list_tools_while_a_call_runs() {
        let sent = serve_messages(vec![call(1, "slow", "{}"), HostMsg::ListTools]).await;
        assert!(matches!(sent[0], RunnerMsg::Tools(_)));
        assert_eq!(sent[1], output(1, "slept"));
    }

    #[tokio::test]
    async fn cancelling_a_call_that_is_not_running_changes_nothing() {
        let sent = serve_messages(vec![HostMsg::CancelCall { id: 9 }, echo(1, "ok")]).await;
        assert_eq!(sent, [output(1, "ok")]);
    }

    #[tokio::test]
    async fn malformed_frames_are_ignored() {
        let frames = vec![vec![0xff], echo(1, "ok").encode()];
        assert_eq!(serve_all(frames).await, [output(1, "ok")]);
    }

    #[tokio::test]
    async fn the_link_dropping_stops_a_running_call() {
        assert_eq!(serve_messages(vec![call(1, "hang", "{}")]).await, []);
    }

    #[tokio::test]
    async fn a_sink_that_fails_ends_the_connection() {
        let sink = futures_util::sink::unfold((), |(), _message: Vec<u8>| async {
            Err::<(), _>(anyhow!("closed"))
        });
        let frames = vec![HostMsg::ListTools.encode(), echo(1, "x").encode()];
        serve(&toolbox(), sink, futures_util::stream::iter(frames)).await;
    }
}
