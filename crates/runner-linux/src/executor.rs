//! The `executor` binary: serves this machine's tools to a UI that runs the agent, over a
//! WebSocket at `/tools`. It has no model, session or provider key. It reads the same file as the
//! runner, but only its `[executor]` and `[tools]` sections.

use std::path::Path;

use anyhow::Context;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use runner::clients::ClientsConfig;
use runner::tools::Toolbox;
use serde::Deserialize;
use tokio::net::TcpListener;

use crate::tools::{Deps, ToolsConfig};
use crate::websocket;

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Config {
    executor: ExecutorConfig,
    #[serde(default)]
    tools: ToolsConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ExecutorConfig {
    listen: String,
    #[serde(flatten)]
    clients: ClientsConfig,
}

#[derive(Clone, Copy)]
struct Server {
    toolbox: &'static Toolbox,
    clients: &'static ClientsConfig,
}

pub async fn main_with(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    crate::init_tracing()?;
    run(&crate::config_path(args)).await
}

async fn run(path: &Path) -> anyhow::Result<()> {
    let config = load(path)?;
    let listener = TcpListener::bind(&config.executor.listen).await?;
    serve(config, listener).await
}

fn load(path: &Path) -> anyhow::Result<Config> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading config {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))
}

async fn serve(config: Config, listener: TcpListener) -> anyhow::Result<()> {
    let tools = config.tools.build(&Deps { hub: None })?;
    let server = Server {
        toolbox: runner::leak(Toolbox::new(tools)),
        clients: runner::leak(config.executor.clients),
    };
    let router = Router::new()
        .route("/tools", get(ws_handler))
        .with_state(server);
    let address = listener.local_addr()?;
    tracing::info!("executor listening on ws://{address}/tools");
    Ok(axum::serve(listener, router).await?)
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(server): State<Server>,
) -> Response {
    match websocket::admit(server.clients, &headers) {
        Ok(()) => ws
            .on_upgrade(move |socket| websocket::serve_executor(server.toolbox, socket))
            .into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use ui_protocol::tool_host::{HostMsg, RunnerMsg};

    use super::*;

    const TIME_ONLY: &str = "[executor]\nlisten = \"127.0.0.1:0\"\n[tools.time]\n";

    fn config(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    async fn start(text: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/tools", listener.local_addr().unwrap());
        tokio::spawn(serve(config(text), listener));
        url
    }

    async fn ask(url: &str, message: HostMsg) -> RunnerMsg {
        let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        socket
            .send(Message::binary(message.encode()))
            .await
            .unwrap();
        let frame = socket.next().await.unwrap().unwrap();
        RunnerMsg::decode(&frame.into_data()).unwrap()
    }

    #[test]
    fn only_the_listen_address_is_required() {
        let config = config("[executor]\nlisten = \"127.0.0.1:1\"");
        assert_eq!(config.executor.listen, "127.0.0.1:1");
        assert_eq!(config.tools, ToolsConfig::default());
    }

    #[test]
    fn a_config_without_an_executor_section_is_refused() {
        assert!(toml::from_str::<Config>("[tools.time]").is_err());
    }

    #[test]
    fn a_missing_config_file_is_an_error() {
        let error = load(Path::new("/no/such.toml")).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("reading config /no/such.toml")
        );
    }

    #[test]
    fn a_bad_config_file_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("executor.toml");
        std::fs::write(&path, "[tools.time]").unwrap();
        assert!(
            load(&path)
                .unwrap_err()
                .to_string()
                .starts_with("parsing config")
        );
    }

    #[tokio::test]
    async fn an_unbindable_address_is_an_error() {
        let path = tempfile::tempdir().unwrap().keep().join("executor.toml");
        std::fs::write(&path, "[executor]\nlisten = \"not an address\"").unwrap();
        assert!(run(&path).await.is_err());
    }

    #[tokio::test]
    async fn serves_the_configured_tools_over_a_websocket() {
        let url = start(TIME_ONLY).await;
        let reply = ask(&url, HostMsg::ListTools).await;
        let shown = format!("{reply:?}");
        assert!(
            shown.starts_with("Tools([ToolInfo { name: \"get_time\""),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn runs_a_call_from_the_host() {
        let url = start(TIME_ONLY).await;
        let call = HostMsg::CallTool {
            id: 1,
            name: "get_time".into(),
            input_json: "{}".into(),
        };
        let reply = ask(&url, call).await;
        let shown = format!("{reply:?}");
        assert!(
            shown.starts_with("Result { id: 1, outcome: Output("),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn run_serves_on_the_configured_address() {
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = free.local_addr().unwrap();
        drop(free);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("executor.toml");
        std::fs::write(
            &path,
            format!("[executor]\nlisten = \"{address}\"\n[tools.time]"),
        )
        .unwrap();
        let running = tokio::spawn(async move { run(&path).await });
        let url = format!("ws://{address}/tools");
        let mut reply = None;
        for _ in 0..300 {
            if let Ok((mut socket, _)) = tokio_tungstenite::connect_async(&url).await {
                let ask = Message::binary(HostMsg::ListTools.encode());
                socket.send(ask).await.unwrap();
                reply = socket.next().await;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let reply = reply.expect("the executor answered").unwrap();
        assert!(RunnerMsg::decode(&reply.into_data()).is_ok());
        running.abort();
    }

    #[tokio::test]
    async fn a_kit_that_needs_an_agent_stops_the_executor_starting() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let error = serve(
            config("[executor]\nlisten = \"x\"\n[tools.shutdown]"),
            listener,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("needs an agent"));
    }

    #[tokio::test]
    async fn a_page_from_an_origin_that_is_not_allowed_is_refused() {
        let url = start("[executor]\nlisten = \"x\"\nallowed_origins = [\"http://ok:1\"]").await;
        let mut request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url)
                .unwrap();
        request
            .headers_mut()
            .insert("origin", "http://evil:1".parse().unwrap());
        assert!(tokio_tungstenite::connect_async(request).await.is_err());
    }
}
