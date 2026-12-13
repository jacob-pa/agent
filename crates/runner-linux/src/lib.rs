//! The `runner` and `executor` binaries for Linux and other `std` platforms. `executor` serves the
//! `[tools]` of the config file, and no agent, at `ws://<address>/tools` for a `ui-linux host` to use;
//! its `[executor]` section holds `listen` and `allowed_origins`.
//!
//! `runner` implements the platform traits of `llm` and `runner` with reqwest, tokio and axum,
//! serves the WebSocket clients connect to, and appends each message to the session file as it
//! happens. Delete that file while the runner is
//! stopped to start a new session.
//!
//! It reads `package/agent.toml`, or the file named by its first argument; the comments there
//! explain each setting. Its `[tools]` sections decide which of the kits in `tools` the agent
//! gets; `wake_after` and `wake_at` it always has.
//!
//! It cross compiles to a static binary for a Raspberry Pi Zero 2 W, with zig as the C compiler
//! that `aws-lc-sys` needs:
//!
//! ```sh
//! cargo zigbuild --release -p runner-linux --target aarch64-unknown-linux-musl
//! ```

mod config;
mod executor;
#[cfg(test)]
mod log_capture;
mod platform;
#[cfg(any(test, feature = "stub"))]
mod stub;
mod tools;
mod websocket;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::anyhow;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use llm::Transport;
use llm::config::LlmConfig;
use llm::model::Model;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::session::Session;
use runner::shutdown::Ending;
use runner::tools::wake_after::WakeAfterTool;
use runner::tools::wake_at::WakeAtTool;
use runner::tools::{AnyTool, Toolbox};
use runner::{EVENT_BACKLOG, Hub};
use tokio::net::TcpListener;
use tokio::task::JoinError;

use config::Config;
use platform::clock::TokioClock;
use platform::credentials::{Auth, Environment, ProcessEnvironment};
use platform::http::ReqwestHttp;
use platform::store::FileStore;
use platform::timer::TokioTimer;
use platform::wall_clock::SystemClock;
use tools::Deps;

pub use executor::main_with as executor_main;

pub async fn main_with(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    init_tracing()?;
    run(&config_path(args), &ProcessEnvironment, Vec::new()).await
}

pub async fn drive(config_path: &Path, remote: Vec<Box<dyn AnyTool>>) -> anyhow::Result<()> {
    run(config_path, &ProcessEnvironment, remote).await
}

async fn run(
    config_path: &Path,
    env: &impl Environment,
    remote: Vec<Box<dyn AnyTool>>,
) -> anyhow::Result<()> {
    let config = Config::load(config_path)?;
    let model = build_model(&config, env)?;
    let listener = tokio::net::TcpListener::bind(&config.runner.listen).await?;
    run_until_detached(&config, model, listener, remote).await
}

fn build_model(config: &Config, env: &impl Environment) -> anyhow::Result<Box<dyn Model>> {
    #[cfg(any(test, feature = "stub"))]
    if let Some(stub) = &config.stub {
        return stub::model(stub);
    }
    provider_model(&config.agent.llm, env)
}

fn provider_model(llm: &LlmConfig, env: &impl Environment) -> anyhow::Result<Box<dyn Model>> {
    let auth = Auth::detect(&llm.provider.profile().credentials, env)?;
    log_start(llm, &auth);
    let transport = Transport::new(
        Box::new(ReqwestHttp::new()?),
        Box::new(auth),
        Box::new(TokioTimer),
    );
    Ok(llm::build_model(llm.clone(), transport))
}

fn init_tracing() -> anyhow::Result<()> {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init()
        .map_err(|error| anyhow!("starting logging: {error}"))
}

fn config_path(mut args: impl Iterator<Item = String>) -> PathBuf {
    args.nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| "package/agent.toml".into())
}

fn log_start(llm: &LlmConfig, auth: &Auth) {
    tracing::info!(
        provider = ?llm.provider,
        model = %llm.model,
        auth = auth.describe(),
        "starting runner"
    );
}

async fn run_until_detached(
    config: &Config,
    model: Box<dyn Model>,
    listener: TcpListener,
    remote: Vec<Box<dyn AnyTool>>,
) -> anyhow::Result<()> {
    let hub = Hub::start(load_session(config).await?, EVENT_BACKLOG);
    let agent = build_agent(hub, model, config, remote)?;
    let server = Server {
        hub,
        clients: runner::leak(config.runner.clients.clone()),
    };
    tokio::select! {
        served = serve(server, listener) => served,
        stopped = tokio::spawn(async move { agent.run().await }) => agent_stopped(stopped),
    }
}

async fn load_session(config: &Config) -> anyhow::Result<Session> {
    let file = &config.runner.session_file;
    let session = Session::load(Box::new(FileStore::new(file))).await?;
    tracing::info!(messages = session.messages().len(), file = %file.display(), "session loaded");
    Ok(session)
}

fn build_agent(
    hub: &'static Hub,
    model: Box<dyn Model>,
    config: &Config,
    remote: Vec<Box<dyn AnyTool>>,
) -> anyhow::Result<Agent> {
    let tools = build_tools(hub, config, remote)?;
    let max_steps = config.agent.max_steps_per_turn;
    Ok(Agent::new(
        hub,
        model,
        tools,
        Box::new(TokioClock::new()),
        max_steps,
    ))
}

fn build_tools(
    hub: &'static Hub,
    config: &Config,
    remote: Vec<Box<dyn AnyTool>>,
) -> anyhow::Result<Toolbox> {
    let mut tools = config.tools.build(&Deps { hub: Some(hub) })?;
    tools.extend(remote);
    tools.push(Box::new(WakeAfterTool::new(hub)));
    tools.push(Box::new(WakeAtTool::new(hub, &SystemClock)));
    Ok(Toolbox::new(tools))
}

fn agent_stopped(stopped: Result<Ending, JoinError>) -> anyhow::Result<()> {
    let ending = stopped.map_err(|error| anyhow!("the agent crashed: {error}"))?;
    tracing::info!("{}; stopping", ending_reason(ending));
    Ok(())
}

fn ending_reason(ending: Ending) -> &'static str {
    match ending {
        Ending::Detached => "the client detached and the agent is done",
        Ending::Shutdown(_) => "the agent shut the runner down",
    }
}

#[derive(Clone, Copy)]
struct Server {
    hub: &'static Hub,
    clients: &'static ClientsConfig,
}

async fn serve(server: Server, listener: TcpListener) -> anyhow::Result<()> {
    let router = Router::new()
        .route("/ws", get(ws_handler))
        .with_state(server);
    let address = listener.local_addr()?;
    tracing::info!("runner listening on ws://{address}/ws");
    warn_if_reachable_from_other_machines(address);
    axum::serve(listener, router).await?;
    Ok(())
}

fn warn_if_reachable_from_other_machines(address: SocketAddr) {
    if !address.ip().is_loopback() {
        tracing::warn!(
            %address,
            "the runner is reachable from other machines, and anyone who reaches it can drive the agent and its tools"
        );
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(server): State<Server>,
) -> Response {
    match websocket::admit(server.clients, &headers) {
        Ok(()) => ws
            .on_upgrade(move |socket| websocket::serve(server.hub, socket))
            .into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use futures_util::{SinkExt, StreamExt};
    use platform::credentials::EnvironmentSpy;

    use crate::log_capture::Logs;
    use tokio_tungstenite::tungstenite::Message;
    use ui_protocol::{ClientMsg, ServerMsg};

    const CONFIG: &str = r#"
        [agent]
        model = "m"

        [runner]
        listen = "LISTEN"
        session_file = "SESSION"
    "#;

    fn api_key_env() -> EnvironmentSpy {
        let env = EnvironmentSpy::default();
        env.var
            .returns
            .set_fn(|name| (name == "ANTHROPIC_API_KEY").then(|| "key".to_owned()));
        env
    }

    fn empty_env() -> EnvironmentSpy {
        let env = EnvironmentSpy::default();
        env.var.returns.set_fn(|_| None);
        env
    }

    fn write_config(folder: &Path, listen: &str) -> PathBuf {
        write_config_with(folder, listen, "")
    }

    fn write_config_with(folder: &Path, listen: &str, extra: &str) -> PathBuf {
        let session = folder.join("session.jsonl");
        let text = CONFIG
            .replace("LISTEN", listen)
            .replace("SESSION", &session.display().to_string())
            + extra;
        let path = folder.join("agent.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn config_in(folder: &Path) -> Config {
        config_with(folder, "")
    }

    fn config_with(folder: &Path, extra: &str) -> Config {
        Config::load(&write_config_with(folder, "unused", extra)).unwrap()
    }

    async fn idle_hub() -> &'static Hub {
        let store = Box::new(runner::platform::store::MemoryStore::default());
        Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG)
    }

    fn tool_names(toolbox: &Toolbox) -> Vec<String> {
        toolbox
            .definitions()
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    }

    #[tokio::test]
    async fn without_tool_kits_the_agent_may_only_wake_itself() {
        let folder = tempfile::tempdir().unwrap();
        let toolbox = build_tools(idle_hub().await, &config_in(folder.path()), Vec::new()).unwrap();
        assert_eq!(tool_names(&toolbox), ["wake_after", "wake_at"]);
    }

    #[tokio::test]
    async fn the_toolbox_holds_the_tools_of_the_configured_kits() {
        let folder = tempfile::tempdir().unwrap();
        let config = config_with(folder.path(), "[tools.services]\nservices = \"all\"\n");
        let toolbox = build_tools(idle_hub().await, &config, Vec::new()).unwrap();
        assert_eq!(
            tool_names(&toolbox),
            ["service_logs", "service_status", "wake_after", "wake_at"]
        );
    }

    struct Remote;

    #[async_trait::async_trait]
    impl runner::tools::Tool for Remote {
        type Input = runner::tools::input::NoToolConfig;

        const NAME: &'static str = "kitchen_ping";

        fn description(&self) -> String {
            "Pings".into()
        }

        async fn run(&self, _: runner::tools::input::NoToolConfig) -> anyhow::Result<String> {
            Ok("pong".into())
        }
    }

    #[tokio::test]
    async fn remote_tools_join_the_agents_tools() {
        let folder = tempfile::tempdir().unwrap();
        let remote: Vec<Box<dyn AnyTool>> = vec![Box::new(Remote)];
        let toolbox = build_tools(idle_hub().await, &config_in(folder.path()), remote).unwrap();
        assert_eq!(
            tool_names(&toolbox),
            ["kitchen_ping", "wake_after", "wake_at"]
        );
        let output = toolbox.run("kitchen_ping", &serde_json::json!({})).await;
        assert_eq!(output.unwrap(), "pong");
    }

    #[tokio::test]
    async fn driving_with_a_missing_config_is_an_error() {
        let error = drive(Path::new("/no/such.toml"), Vec::new())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("reading config /no/such.toml")
        );
    }

    fn model(config: &Config) -> Box<dyn Model> {
        build_model(config, &api_key_env()).unwrap()
    }

    async fn next_server_message(
        client: &mut (
                 impl futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
                 + Unpin
             ),
    ) -> ServerMsg {
        let Some(Ok(Message::Binary(bytes))) = client.next().await else {
            panic!("the client got no message");
        };
        ServerMsg::decode(&bytes).unwrap()
    }

    #[test]
    fn config_path_is_the_first_argument() {
        let args = ["runner", "my.toml"].map(String::from).into_iter();
        assert_eq!(config_path(args), PathBuf::from("my.toml"));
    }

    #[test]
    fn config_path_defaults_to_the_package_config() {
        let args = ["runner"].map(String::from).into_iter();
        assert_eq!(config_path(args), PathBuf::from("package/agent.toml"));
    }

    #[test]
    fn logging_cannot_be_started_twice() {
        Logs::capture();
        let error = init_tracing().unwrap_err();
        assert!(error.to_string().starts_with("starting logging: "));
    }

    #[tokio::test]
    async fn the_runner_stops_at_once_when_logging_cannot_start() {
        Logs::capture();
        let error = main_with(std::iter::empty()).await.unwrap_err();
        assert!(error.to_string().starts_with("starting logging: "));
    }

    #[tokio::test]
    async fn the_executor_stops_at_once_when_logging_cannot_start() {
        Logs::capture();
        let error = executor_main(std::iter::empty()).await.unwrap_err();
        assert!(error.to_string().starts_with("starting logging: "));
    }

    async fn free_address() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().to_string()
    }

    async fn connect_once_listening(
        url: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        loop {
            if let Ok((client, _)) = tokio_tungstenite::connect_async(url).await {
                return client;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn run_serves_on_the_configured_address_until_the_client_detaches() {
        let folder = tempfile::tempdir().unwrap();
        let address = free_address().await;
        let path = write_config(folder.path(), &address);
        let running = tokio::spawn(async move { run(&path, &api_key_env(), Vec::new()).await });
        let mut client = connect_once_listening(&format!("ws://{address}/ws")).await;
        next_server_message(&mut client).await;
        let detach = ClientMsg::Detach.encode();
        client.send(Message::binary(detach)).await.unwrap();
        running.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn missing_config_is_an_error() {
        let error = run(Path::new("/no/such.toml"), &api_key_env(), Vec::new())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("reading config /no/such.toml")
        );
    }

    #[tokio::test]
    async fn missing_credentials_are_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = write_config(folder.path(), "127.0.0.1:0");
        let error = run(&path, &empty_env(), Vec::new()).await.unwrap_err();
        assert!(error.to_string().contains("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn a_configured_stub_replaces_the_model_and_needs_no_credentials() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("script.json");
        std::fs::write(&script, "[]").unwrap();
        let mut config = config_in(folder.path());
        config.stub = Some(stub::StubConfig {
            script,
            record: folder.path().join("record.jsonl"),
        });
        assert!(build_model(&config, &empty_env()).is_ok());
        assert!(logs.text().contains("replying from a script, not a model"));
    }

    #[tokio::test]
    async fn bad_listen_address_is_an_error_after_logging_the_start() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let path = write_config(folder.path(), "not an address");
        assert!(run(&path, &api_key_env(), Vec::new()).await.is_err());
        assert!(
            logs.text()
                .contains(r#"starting runner provider=Anthropic model=m auth="ANTHROPIC_API_KEY""#)
        );
    }

    #[tokio::test]
    async fn runner_serves_the_session_and_stops_once_the_client_detaches() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let config = config_in(folder.path());
        let model = model(&config);
        let running =
            tokio::spawn(
                async move { run_until_detached(&config, model, listener, Vec::new()).await },
            );
        let (mut client, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        assert_eq!(
            next_server_message(&mut client).await,
            ServerMsg::History {
                entries: Vec::new(),
                busy: false,
                queued: vec![]
            }
        );
        let detach = ClientMsg::Detach.encode();
        client.send(Message::binary(detach)).await.unwrap();
        running.await.unwrap().unwrap();
        let logs = logs.text();
        assert!(logs.contains("session loaded messages=0"));
        assert!(logs.contains("runner listening on ws://127.0.0.1:"));
        assert!(logs.contains("the client detached and the agent is done; stopping"));
    }

    #[tokio::test]
    async fn bad_tool_config_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let config = config_with(
            folder.path(),
            "[tools.files]\nfolder = \"/no/such/folder\"\nread_only = true\n",
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = model(&config);
        assert!(
            run_until_detached(&config, model, listener, Vec::new())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn page_from_an_unlisted_origin_is_refused() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let config = config_in(folder.path());
        let model = model(&config);
        tokio::spawn(async move { run_until_detached(&config, model, listener, Vec::new()).await });
        let mut request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url)
                .unwrap();
        request
            .headers_mut()
            .insert("origin", "http://evil.example".parse().unwrap());
        let Err(tokio_tungstenite::tungstenite::Error::Http(response)) =
            tokio_tungstenite::connect_async(request).await
        else {
            panic!("the page was let in");
        };
        assert_eq!(response.status(), 403);
        assert!(
            logs.text()
                .contains("refused a page from an origin not in [runner].allowed_origins")
        );
    }

    #[tokio::test]
    async fn unreadable_session_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = config_in(folder.path());
        config.runner.session_file = folder.path().to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = model(&config);
        assert!(
            run_until_detached(&config, model, listener, Vec::new())
                .await
                .is_err()
        );
    }

    const EXPOSED: &str = "the runner is reachable from other machines";

    #[test]
    fn listening_on_a_network_address_is_warned_about() {
        let logs = Logs::capture();
        warn_if_reachable_from_other_machines("0.0.0.0:7801".parse().unwrap());
        assert!(
            logs.text()
                .contains(&format!("{EXPOSED}, and anyone who reaches it"))
        );
        assert!(logs.text().contains("address=0.0.0.0:7801"));
    }

    #[test]
    fn listening_on_loopback_is_not_warned_about() {
        let logs = Logs::capture();
        warn_if_reachable_from_other_machines("127.0.0.1:7801".parse().unwrap());
        warn_if_reachable_from_other_machines("[::1]:7801".parse().unwrap());
        assert!(!logs.text().contains(EXPOSED));
    }

    #[test]
    fn agent_finishing_is_a_clean_stop() {
        assert!(agent_stopped(Ok(Ending::Detached)).is_ok());
    }

    #[test]
    fn the_log_says_why_the_runner_stopped() {
        let detached = "the client detached and the agent is done";
        assert_eq!(ending_reason(Ending::Detached), detached);
        let shutdown = Ending::Shutdown(runner::shutdown::Shutdown::Stop);
        assert_eq!(ending_reason(shutdown), "the agent shut the runner down");
    }

    #[tokio::test]
    async fn agent_crashing_is_an_error() {
        let crashed = tokio::spawn(async { panic!("boom") }).await;
        let error = agent_stopped(crashed).unwrap_err();
        assert!(error.to_string().starts_with("the agent crashed"));
    }
}
