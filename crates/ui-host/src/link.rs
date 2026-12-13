use std::collections::{HashMap, VecDeque};
use std::fmt::Debug;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::anyhow;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use ui_protocol::tool_host::host::{Event, Host};
use ui_protocol::tool_host::{CallOutcome, HostMsg, RunnerMsg, ToolInfo};

#[derive(Clone)]
pub struct ExecutorLink(Arc<Shared>);

struct Shared {
    name: String,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    outbox: Option<UnboundedSender<HostMsg>>,
    host: Host,
    calls: HashMap<u64, oneshot::Sender<CallOutcome>>,
    listings: VecDeque<oneshot::Sender<Vec<ToolInfo>>>,
}

struct CancelOnDrop<'a> {
    link: &'a ExecutorLink,
    id: u64,
}

impl ExecutorLink {
    pub fn new(name: &str) -> Self {
        Self(Arc::new(Shared {
            name: name.into(),
            state: Mutex::default(),
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn run<S, I>(&self, sink: S, incoming: I) -> impl Future<Output = ()> + use<S, I>
    where
        S: Sink<Vec<u8>, Error: Debug> + Unpin,
        I: Stream<Item = Vec<u8>> + Unpin,
    {
        let outgoing = self.open();
        let link = self.clone();
        async move { link.pump(outgoing, sink, incoming).await }
    }

    async fn pump<S, I>(
        &self,
        mut outgoing: UnboundedReceiver<HostMsg>,
        mut sink: S,
        mut incoming: I,
    ) where
        S: Sink<Vec<u8>, Error: Debug> + Unpin,
        I: Stream<Item = Vec<u8>> + Unpin,
    {
        loop {
            match select(outgoing.next(), incoming.next()).await {
                Either::Left((Some(message), _)) => {
                    if sink.send(message.encode()).await.is_err() {
                        break;
                    }
                }
                Either::Right((Some(bytes), _)) => self.deliver(&bytes),
                Either::Left((None, _)) | Either::Right((None, _)) => break,
            }
        }
        self.close();
    }

    pub async fn list_tools(&self) -> anyhow::Result<Vec<ToolInfo>> {
        let receiver = self.ask_for_listing()?;
        receiver.await.map_err(|_| self.disconnected())
    }

    pub async fn call(&self, name: &str, input_json: &str) -> anyhow::Result<String> {
        let (id, receiver) = self.start(name, input_json)?;
        let guard = CancelOnDrop { link: self, id };
        let outcome = receiver.await;
        std::mem::forget(guard);
        match outcome.map_err(|_| self.disconnected())? {
            CallOutcome::Output(output) => Ok(output),
            CallOutcome::Error(error) => Err(anyhow!(error)),
        }
    }

    fn ask_for_listing(&self) -> anyhow::Result<oneshot::Receiver<Vec<ToolInfo>>> {
        let mut state = self.state();
        let outbox = self.outbox(&state)?;
        let _ = outbox.unbounded_send(state.host.list_tools());
        let (sender, receiver) = oneshot::channel();
        state.listings.push_back(sender);
        Ok(receiver)
    }

    fn start(
        &self,
        name: &str,
        input_json: &str,
    ) -> anyhow::Result<(u64, oneshot::Receiver<CallOutcome>)> {
        let mut state = self.state();
        let outbox = self.outbox(&state)?;
        let (id, message) = state.host.call(name, input_json);
        let (sender, receiver) = oneshot::channel();
        let _ = outbox.unbounded_send(message);
        state.calls.insert(id, sender);
        Ok((id, receiver))
    }

    fn open(&self) -> UnboundedReceiver<HostMsg> {
        let (sender, receiver) = unbounded();
        self.state().outbox = Some(sender);
        receiver
    }

    fn close(&self) {
        let mut state = self.state();
        state.outbox = None;
        state.host.disconnected();
        state.calls.clear();
        state.listings.clear();
    }

    fn deliver(&self, bytes: &[u8]) {
        let Ok(message) = RunnerMsg::decode(bytes) else {
            return;
        };
        let mut state = self.state();
        match state.host.receive(message) {
            Event::Tools(tools) => Self::answer_listing(&mut state, tools),
            Event::Finished { id, outcome } => Self::answer_call(&mut state, id, outcome),
            Event::Ignored => {}
        }
    }

    fn answer_listing(state: &mut State, tools: Vec<ToolInfo>) {
        let _ = state
            .listings
            .pop_front()
            .map(|waiting| waiting.send(tools));
    }

    fn answer_call(state: &mut State, id: u64, outcome: CallOutcome) {
        let _ = state.calls.remove(&id).map(|waiting| waiting.send(outcome));
    }

    fn outbox(&self, state: &State) -> anyhow::Result<UnboundedSender<HostMsg>> {
        state.outbox.clone().ok_or_else(|| self.not_connected())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .expect("the link state is never poisoned")
    }

    fn not_connected(&self) -> anyhow::Error {
        anyhow!("executor {} is not connected", self.name())
    }

    fn disconnected(&self) -> anyhow::Error {
        anyhow!("executor {} disconnected during the call", self.name())
    }
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        let mut state = self.link.state();
        state.calls.remove(&self.id);
        let outbox = state.outbox.clone();
        let cancel = state.host.cancel(self.id).zip(outbox);
        let _ = cancel.map(|(message, outbox)| outbox.unbounded_send(message));
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use runner::tools::{Tool, Toolbox};
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;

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

    struct Hang(&'static AtomicBool);

    struct SetOnDrop(&'static AtomicBool);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl Tool for Hang {
        type Input = Nothing;

        const NAME: &'static str = "hang";

        fn description(&self) -> String {
            "Never finishes".into()
        }

        async fn run(&self, _: Nothing) -> anyhow::Result<String> {
            let _dropped = SetOnDrop(self.0);
            std::future::pending().await
        }
    }

    pub fn toolbox(stopped: &'static AtomicBool) -> &'static Toolbox {
        runner::leak(Toolbox::new(vec![Box::new(Echo), Box::new(Hang(stopped))]))
    }

    pub fn flag() -> &'static AtomicBool {
        Box::leak(Box::new(AtomicBool::new(false)))
    }

    pub struct Connected {
        pub link: ExecutorLink,
        pub executor: tokio::task::JoinHandle<()>,
    }

    pub fn connect(name: &str, toolbox: &'static Toolbox) -> Connected {
        let link = ExecutorLink::new(name);
        let (to_executor, executor_in) = unbounded::<Vec<u8>>();
        let (to_host, host_in) = unbounded::<Vec<u8>>();
        tokio::spawn(link.run(to_executor, host_in));
        let executor = tokio::spawn(runner::executor::serve(toolbox, to_host, executor_in));
        Connected { link, executor }
    }

    async fn call_echo(link: &ExecutorLink, text: &str) -> anyhow::Result<String> {
        link.call("echo", &format!("{{\"text\":\"{text}\"}}")).await
    }

    async fn until(flag: &AtomicBool) {
        for _ in 0..200 {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(flag.load(Ordering::SeqCst), "the flag was never set");
    }

    #[tokio::test]
    async fn a_link_that_never_connected_refuses_calls_by_naming_the_executor() {
        let link = ExecutorLink::new("kitchen");
        let error = call_echo(&link, "x").await.unwrap_err();
        assert_eq!(error.to_string(), "executor kitchen is not connected");
        let error = link.list_tools().await.unwrap_err();
        assert_eq!(error.to_string(), "executor kitchen is not connected");
    }

    #[tokio::test]
    async fn lists_the_executors_tools() {
        let connected = connect("a", toolbox(flag()));
        let tools = connected.link.list_tools().await.unwrap();
        let names: Vec<_> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["echo", "hang"]);
    }

    #[tokio::test]
    async fn a_call_returns_the_output() {
        let connected = connect("a", toolbox(flag()));
        assert_eq!(call_echo(&connected.link, "hi").await.unwrap(), "hi");
    }

    #[tokio::test]
    async fn a_failing_tool_is_an_error_with_its_message() {
        let connected = connect("a", toolbox(flag()));
        let error = call_echo(&connected.link, "fail").await.unwrap_err();
        assert_eq!(error.to_string(), "it failed");
    }

    #[tokio::test]
    async fn calls_made_together_each_get_their_own_answer() {
        let connected = connect("a", toolbox(flag()));
        let (first, second) = futures_util::future::join(
            call_echo(&connected.link, "one"),
            call_echo(&connected.link, "two"),
        )
        .await;
        assert_eq!(
            (first.unwrap(), second.unwrap()),
            ("one".into(), "two".into())
        );
    }

    #[tokio::test]
    async fn dropping_a_call_cancels_it_on_the_executor() {
        let stopped = flag();
        let connected = connect("a", toolbox(stopped));
        let slow = connected.link.call("hang", "{}");
        let timed_out = tokio::time::timeout(Duration::from_millis(50), slow).await;
        assert!(timed_out.is_err());
        until(stopped).await;
        assert_eq!(call_echo(&connected.link, "after").await.unwrap(), "after");
    }

    #[tokio::test]
    async fn losing_the_executor_mid_call_fails_that_call_and_the_ones_after() {
        let connected = connect("a", toolbox(flag()));
        let link = connected.link.clone();
        let running = tokio::spawn(async move { link.call("hang", "{}").await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        connected.executor.abort();
        let error = running.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "executor a disconnected during the call");
        let error = call_echo(&connected.link, "x").await.unwrap_err();
        assert_eq!(error.to_string(), "executor a is not connected");
    }

    #[tokio::test]
    async fn losing_the_executor_before_it_lists_its_tools_is_an_error() {
        let link = ExecutorLink::new("a");
        let (to_executor, _executor_in) = unbounded::<Vec<u8>>();
        let (to_host, host_in) = unbounded::<Vec<u8>>();
        let running = tokio::spawn(link.run(to_executor, host_in));
        let listing = tokio::spawn({
            let link = link.clone();
            async move { link.list_tools().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(to_host);
        running.await.unwrap();
        let error = listing.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "executor a disconnected during the call");
    }

    #[tokio::test]
    async fn a_sink_that_fails_ends_the_connection() {
        let link = ExecutorLink::new("a");
        let sink = Box::pin(futures_util::sink::unfold((), |(), _: Vec<u8>| async {
            Err::<(), _>("closed")
        }));
        let (to_host, host_in) = unbounded::<Vec<u8>>();
        let running = tokio::spawn(link.run(sink, host_in));
        tokio::time::sleep(Duration::from_millis(20)).await;
        let sending = tokio::spawn({
            let link = link.clone();
            async move { call_echo(&link, "x").await }
        });
        running.await.unwrap();
        assert!(sending.await.unwrap().is_err());
        drop(to_host);
    }

    #[tokio::test]
    async fn frames_that_are_not_messages_are_ignored() {
        let link = ExecutorLink::new("a");
        let (to_executor, _executor_in) = unbounded::<Vec<u8>>();
        let stray = |message: RunnerMsg| message.encode();
        let unasked = RunnerMsg::Result {
            id: 9,
            outcome: CallOutcome::Output("x".into()),
        };
        let frames = vec![
            vec![0xff_u8],
            stray(unasked),
            stray(RunnerMsg::Tools(vec![])),
        ];
        link.run(to_executor, futures_util::stream::iter(frames))
            .await;
    }
}
