use std::collections::BTreeMap;
use std::future::ready;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, anyhow};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use runner::tools::AnyTool;
use serde::Deserialize;
use tokio_tungstenite::tungstenite::Message;
use ui_host::ExecutorLink;
use ui_host::remote_tool::remote_tools;

const RETRY_AFTER: Duration = Duration::from_secs(1);
const FIRST_CONNECTION_WITHIN: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorSettings {
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct Config {
    #[serde(default)]
    executors: BTreeMap<String, ExecutorSettings>,
}

pub fn load(path: &Path) -> anyhow::Result<BTreeMap<String, ExecutorSettings>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let config: Config = toml::from_str(&text).context("parsing [executors]")?;
    Ok(config.executors)
}

pub async fn connect_all(
    executors: &BTreeMap<String, ExecutorSettings>,
) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let mut tools = Vec::new();
    for (name, settings) in executors {
        let link = ExecutorLink::new(name);
        tokio::spawn(keep_connected(link.clone(), settings.url.clone()));
        tools.extend(tools_of(&link, &settings.url).await?);
    }
    Ok(tools)
}

async fn tools_of(link: &ExecutorLink, url: &str) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let waiting = tokio::time::timeout(FIRST_CONNECTION_WITHIN, list_when_connected(link));
    waiting
        .await
        .map_err(|_| anyhow!("executor {} did not answer at {url}", link.name()))?
}

async fn list_when_connected(link: &ExecutorLink) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    loop {
        match remote_tools(link).await {
            Ok(tools) => return Ok(tools),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn keep_connected(link: ExecutorLink, url: String) {
    loop {
        match tokio_tungstenite::connect_async(&url).await {
            Ok((socket, _)) => serve_link(&link, socket).await,
            Err(error) => tracing::warn!(executor = link.name(), "connecting to {url}: {error}"),
        }
        tokio::time::sleep(RETRY_AFTER).await;
    }
}

async fn serve_link<S>(link: &ExecutorLink, socket: tokio_tungstenite::WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    tracing::info!(executor = link.name(), "executor connected");
    let (frames_out, frames_in) = socket.split();
    link.run(outbox(frames_out), inbox(frames_in)).await;
    tracing::warn!(executor = link.name(), "executor disconnected");
}

fn outbox<S: Sink<Message> + Unpin>(frames: S) -> impl Sink<Vec<u8>, Error = S::Error> + Unpin {
    frames.with(|bytes: Vec<u8>| ready(Ok(Message::binary(bytes))))
}

fn inbox<E>(
    frames: impl Stream<Item = Result<Message, E>> + Unpin,
) -> impl Stream<Item = Vec<u8>> + Unpin {
    frames
        .take_while(|frame| ready(!matches!(frame, Err(_) | Ok(Message::Close(_)))))
        .filter_map(|frame| ready(binary(frame.ok())))
}

fn binary(frame: Option<Message>) -> Option<Vec<u8>> {
    match frame {
        Some(Message::Binary(bytes)) => Some(bytes.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use runner::tools::{Tool, Toolbox};
    use schemars::JsonSchema;
    use tokio::net::TcpListener;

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
            Ok(input.text)
        }
    }

    async fn start_executor(address: &str) -> String {
        let listener = TcpListener::bind(address).await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        tokio::spawn(accept_hosts(listener));
        url
    }

    async fn accept_hosts(listener: TcpListener) {
        let toolbox: &'static Toolbox = runner::leak(Toolbox::new(vec![Box::new(Echo)]));
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (frames_out, frames_in) = socket.split();
            runner::executor::serve(toolbox, outbox(frames_out), inbox(frames_in)).await;
        }
    }

    fn settings(url: &str) -> BTreeMap<String, ExecutorSettings> {
        let executor = ExecutorSettings { url: url.into() };
        BTreeMap::from([("kitchen".to_owned(), executor)])
    }

    fn write(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("agent.toml");
        std::fs::write(&path, text).unwrap();
        (folder, path)
    }

    #[test]
    fn executors_are_read_from_their_section() {
        let (_folder, path) = write("[executors.kitchen]\nurl = \"ws://k:1/tools\"\n[ui]\nx = 1");
        assert_eq!(load(&path).unwrap(), settings("ws://k:1/tools"));
    }

    #[test]
    fn no_section_means_no_executors() {
        let (_folder, path) = write("[ui]\nlisten = \"x\"");
        assert!(load(&path).unwrap().is_empty());
    }

    #[test]
    fn an_executor_needs_a_url_and_nothing_else() {
        let (_folder, path) = write("[executors.kitchen]\nport = 1");
        let error = load(&path).unwrap_err();
        assert_eq!(error.to_string(), "parsing [executors]");
    }

    #[test]
    fn a_missing_config_is_an_error() {
        let error = load(Path::new("/no/such.toml")).unwrap_err();
        assert!(error.to_string().starts_with("reading /no/such.toml"));
    }

    #[tokio::test]
    async fn an_executors_tools_are_offered_under_its_name_and_run_there() {
        let url = start_executor("127.0.0.1:0").await;
        let tools = connect_all(&settings(&format!("{url}/tools")))
            .await
            .unwrap();
        assert_eq!(tools[0].name(), "kitchen_echo");
        let output = tools[0]
            .call(&serde_json::json!({"text": "hi"}))
            .await
            .unwrap();
        assert_eq!(output, "hi");
    }

    #[tokio::test]
    async fn no_executors_means_no_tools() {
        assert!(connect_all(&BTreeMap::new()).await.unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_executor_that_never_answers_stops_the_host_starting() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/tools", listener.local_addr().unwrap());
        drop(listener);
        let error = connect_all(&settings(&url)).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            format!("executor kitchen did not answer at {url}")
        );
    }

    #[tokio::test]
    async fn the_host_reconnects_after_the_executor_restarts() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("ws://{address}/tools");
        let first = tokio::spawn(accept_hosts(listener));
        let tools = connect_all(&settings(&url)).await.unwrap();
        first.abort();
        let _ = first.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        start_executor(&address.to_string()).await;
        let input = serde_json::json!({"text": "back"});
        let mut result = tools[0].call(&input).await;
        for _ in 0..40 {
            if result.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            result = tools[0].call(&input).await;
        }
        assert_eq!(result.unwrap(), "back");
    }

    #[tokio::test]
    async fn frames_other_than_binary_are_skipped_and_a_close_ends_the_stream() {
        let frames = vec![
            Ok::<_, ()>(Message::text("hi")),
            Ok(Message::binary(vec![1])),
            Ok(Message::Close(None)),
            Ok(Message::binary(vec![2])),
        ];
        let got: Vec<Vec<u8>> = inbox(futures_util::stream::iter(frames)).collect().await;
        assert_eq!(got, [vec![1]]);
    }

    #[tokio::test]
    async fn messages_are_sent_as_binary_frames() {
        let mut sent: Vec<Message> = Vec::new();
        outbox(&mut sent).send(vec![7]).await.unwrap();
        assert_eq!(sent, [Message::binary(vec![7])]);
    }
}
