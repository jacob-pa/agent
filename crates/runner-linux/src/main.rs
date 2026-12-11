//! The `runner` binary for Linux and other `std` platforms. It implements the platform traits of
//! `llm` and `runner` with reqwest, tokio and axum, serves the WebSocket clients connect to, and
//! appends each message to the session file as it happens. Delete that file while the runner is
//! stopped to start a new session.
//!
//! It reads `package/agent.toml`, or the file named by its first argument; the comments there
//! explain each setting. The config decides which of the tools in [`tools`] the agent gets (see
//! [`build_tools`]). To add a Linux-only tool, give it a folder of its own there and add it to
//! `build_tools`.
//!
//! It cross compiles to a static binary for a Raspberry Pi Zero 2 W, with zig as the C compiler
//! that `aws-lc-sys` needs:
//!
//! ```sh
//! cargo zigbuild --release -p runner-linux --target aarch64-unknown-linux-musl
//! ```

mod config;
#[cfg(test)]
mod log_capture;
mod platform;
#[cfg(any(test, feature = "stub"))]
mod stub;
mod tools;
mod websocket;

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use llm::config::LlmConfig;
use llm::model::Model;
use llm::transport::Transport;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::hub::{EVENT_BACKLOG, Hub};
use runner::session::Session;
use runner::tools::wait_for_agents::WaitForAgentsTool;
use runner::tools::wake_after::WakeAfterTool;
use runner::tools::{AnyTool, Toolbox};
use tokio::net::TcpListener;
use tokio::task::JoinError;

use config::{Config, PeerConfig, RunnerConfig};
use platform::clock::TokioClock;
use platform::credentials::{Auth, Environment, ProcessEnvironment};
use platform::http::ReqwestHttp;
use platform::memory::FileMemory;
use platform::store::FileStore;
use platform::timer::TokioTimer;
use tools::{
    AskAgentTool, ConfinedFolder, Journalctl, ReadTool, ServiceLogsTool, ServiceStatusTool,
    Systemctl,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing()?;
    run(&config_path(std::env::args()), &ProcessEnvironment).await
}

async fn run(config_path: &Path, env: &impl Environment) -> anyhow::Result<()> {
    let config = Config::load(config_path)?;
    let model = build_model(&config, env)?;
    let listener = tokio::net::TcpListener::bind(&config.runner.listen).await?;
    run_until_detached(&config, model, listener).await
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
) -> anyhow::Result<()> {
    let hub = Hub::start(load_session(config).await?, EVENT_BACKLOG);
    let agent = build_agent(hub, model, config)?;
    let server = Server {
        hub,
        clients: runner::leak(config.clients.clone()),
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

fn build_agent(hub: &'static Hub, model: Box<dyn Model>, config: &Config) -> anyhow::Result<Agent> {
    let tools = build_tools(hub, config)?;
    let max_steps = config.agent.max_steps_per_turn;
    Ok(Agent::new(
        hub,
        model,
        tools,
        Box::new(TokioClock::new()),
        max_steps,
    ))
}

fn build_tools(hub: &'static Hub, config: &Config) -> anyhow::Result<Toolbox> {
    let mut tools = runner_tools(&config.runner)?;
    tools.extend(peer_tools(hub, &config.peers));
    tools.push(Box::new(WakeAfterTool::new(hub)));
    Ok(Toolbox::new(tools))
}

fn runner_tools(runner: &RunnerConfig) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let tools = [
        read_tool(runner)?,
        service_logs_tool(runner),
        service_status_tool(runner),
    ];
    let mut tools: Vec<Box<dyn AnyTool>> = tools.into_iter().flatten().collect();
    tools.extend(memory_tools(runner)?);
    Ok(tools)
}

fn read_tool(runner: &RunnerConfig) -> anyhow::Result<Option<Box<dyn AnyTool>>> {
    let Some(folder) = &runner.read_folder else {
        return Ok(None);
    };
    tracing::info!(folder = %folder.display(), "the agent may read this folder");
    let folder = ConfinedFolder::open(folder)?;
    Ok(Some(Box::new(ReadTool::new(folder))))
}

fn service_logs_tool(runner: &RunnerConfig) -> Option<Box<dyn AnyTool>> {
    if !runner.service_logs {
        return None;
    }
    tracing::info!("the agent may read the logs of any service");
    Some(Box::new(ServiceLogsTool::new(Journalctl::new())))
}

fn service_status_tool(runner: &RunnerConfig) -> Option<Box<dyn AnyTool>> {
    if !runner.service_status {
        return None;
    }
    tracing::info!("the agent may read the status of any service");
    Some(Box::new(ServiceStatusTool::new(Systemctl::new())))
}

fn memory_tools(runner: &RunnerConfig) -> anyhow::Result<Vec<Box<dyn AnyTool>>> {
    let Some(folder) = &runner.memory_folder else {
        return Ok(Vec::new());
    };
    tracing::info!(folder = %folder.display(), "the agent keeps its memory in this folder");
    let memory = runner::leak(FileMemory::open(folder)?);
    Ok(runner::tools::memory::memory_tools(memory))
}

fn peer_tools(hub: &'static Hub, peers: &[PeerConfig]) -> Vec<Box<dyn AnyTool>> {
    if peers.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> = peers.iter().map(|peer| peer.name.clone()).collect();
    tracing::info!(agents = ?names, "the agent may ask other agents and wait for them");
    vec![
        Box::new(AskAgentTool::new(hub, peers.to_vec())),
        Box::new(WaitForAgentsTool::new(hub, names)),
    ]
}

fn agent_stopped(stopped: Result<(), JoinError>) -> anyhow::Result<()> {
    stopped.map_err(|error| anyhow!("the agent crashed: {error}"))?;
    tracing::info!("the client detached and the agent is done; stopping");
    Ok(())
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
    tracing::info!("runner listening on ws://{}/ws", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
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
        max_tokens = 10
        thinking_display = "omitted"
        system_prompt = "s"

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
        let session = folder.join("session.jsonl");
        let text = CONFIG
            .replace("LISTEN", listen)
            .replace("SESSION", &session.display().to_string());
        let path = folder.join("agent.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn config_in(folder: &Path) -> Config {
        Config::load(&write_config(folder, "unused")).unwrap()
    }

    fn runner_config(
        read_folder: Option<PathBuf>,
        service_logs: bool,
        service_status: bool,
    ) -> RunnerConfig {
        RunnerConfig {
            listen: "unused".into(),
            session_file: "unused".into(),
            read_folder,
            memory_folder: None,
            service_logs,
            service_status,
        }
    }

    fn tool_names(runner: &RunnerConfig) -> Vec<String> {
        runner_tools(runner)
            .unwrap()
            .iter()
            .map(|tool| tool.spec().name)
            .collect()
    }

    async fn idle_hub() -> &'static Hub {
        let store = Box::new(runner::platform::store::MemoryStore::default());
        Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG)
    }

    fn peer(name: &str) -> PeerConfig {
        PeerConfig {
            name: name.into(),
            url: "ws://unused/ws".into(),
            description: "d".into(),
            deadline_seconds: 1,
        }
    }

    #[tokio::test]
    async fn without_peers_there_are_no_peer_tools() {
        assert!(peer_tools(idle_hub().await, &[]).is_empty());
    }

    #[tokio::test]
    async fn with_peers_the_agent_may_ask_and_wait_for_them_and_that_is_logged() {
        let logs = Logs::capture();
        let tools = peer_tools(idle_hub().await, &[peer("a"), peer("b")]);
        let names: Vec<String> = tools.iter().map(|tool| tool.spec().name).collect();
        assert_eq!(names, ["ask_agent", "wait_for_agents"]);
        assert!(
            logs.text()
                .contains(r#"the agent may ask other agents and wait for them agents=["a", "b"]"#)
        );
    }

    #[tokio::test]
    async fn the_toolbox_holds_the_peer_tools_when_peers_are_configured() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = config_in(folder.path());
        config.peers = vec![peer("a")];
        let toolbox = build_tools(idle_hub().await, &config).unwrap();
        let names: Vec<String> = toolbox
            .definitions()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert_eq!(names, ["ask_agent", "wait_for_agents", "wake_after"]);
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
        let running = tokio::spawn(async move { run(&path, &api_key_env()).await });
        let mut client = connect_once_listening(&format!("ws://{address}/ws")).await;
        next_server_message(&mut client).await;
        let detach = ClientMsg::Detach.encode();
        client.send(Message::binary(detach)).await.unwrap();
        running.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn missing_config_is_an_error() {
        let error = run(Path::new("/no/such.toml"), &api_key_env())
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
        let error = run(&path, &empty_env()).await.unwrap_err();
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
        assert!(run(&path, &api_key_env()).await.is_err());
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
            tokio::spawn(async move { run_until_detached(&config, model, listener).await });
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
        let mut config = config_in(folder.path());
        config.runner.read_folder = Some("/no/such/folder".into());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = model(&config);
        assert!(run_until_detached(&config, model, listener).await.is_err());
    }

    #[tokio::test]
    async fn page_from_an_unlisted_origin_is_refused() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let config = config_in(folder.path());
        let model = model(&config);
        tokio::spawn(async move { run_until_detached(&config, model, listener).await });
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
                .contains("refused a page from an origin not in [clients].allowed_origins")
        );
    }

    #[tokio::test]
    async fn unreadable_session_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = config_in(folder.path());
        config.runner.session_file = folder.path().to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = model(&config);
        assert!(run_until_detached(&config, model, listener).await.is_err());
    }

    #[test]
    fn no_tools_unless_enabled() {
        assert!(tool_names(&runner_config(None, false, false)).is_empty());
    }

    #[test]
    fn enabled_tools_are_given_to_the_agent() {
        let folder = tempfile::tempdir().unwrap();
        let runner = runner_config(Some(folder.path().to_owned()), true, true);
        assert_eq!(
            tool_names(&runner),
            ["read", "service_logs", "service_status"]
        );
    }

    #[test]
    fn enabled_tools_are_logged() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        tool_names(&runner_config(Some(folder.path().to_owned()), true, true));
        let logs = logs.text();
        let folder = folder.path().display();
        assert!(logs.contains(&format!("the agent may read this folder folder={folder}")));
        assert!(logs.contains("the agent may read the logs of any service"));
        assert!(logs.contains("the agent may read the status of any service"));
    }

    #[test]
    fn a_memory_folder_gives_the_agent_the_memory_tools() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let memory = folder.path().join("memory");
        let runner = RunnerConfig {
            memory_folder: Some(memory.clone()),
            ..runner_config(None, true, false)
        };
        assert_eq!(
            tool_names(&runner),
            [
                "service_logs",
                "memory_list",
                "memory_get",
                "memory_set",
                "memory_delete"
            ]
        );
        assert!(memory.is_dir());
        let expected = format!(
            "the agent keeps its memory in this folder folder={}",
            memory.display()
        );
        assert!(logs.text().contains(&expected));
    }

    #[test]
    fn a_memory_folder_that_cannot_be_made_is_an_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let runner = RunnerConfig {
            memory_folder: Some(file.path().join("memory")),
            ..runner_config(None, false, false)
        };
        assert!(runner_tools(&runner).is_err());
    }

    #[test]
    fn missing_read_folder_is_an_error() {
        let runner = runner_config(Some("/no/such/folder".into()), false, false);
        assert!(runner_tools(&runner).is_err());
    }

    #[test]
    fn agent_finishing_is_a_clean_stop() {
        assert!(agent_stopped(Ok(())).is_ok());
    }

    #[tokio::test]
    async fn agent_crashing_is_an_error() {
        let crashed = tokio::spawn(async { panic!("boom") }).await;
        let error = agent_stopped(crashed).unwrap_err();
        assert!(error.to_string().starts_with("the agent crashed"));
    }
}
