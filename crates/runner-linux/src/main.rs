mod config;
mod platform;
mod tools;
mod websocket;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::anyhow;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use runner::agent::Agent;
use runner::clients::ClientsConfig;
use runner::hub::{EVENT_BACKLOG, Events, Hub};
use runner::session::Session;
use runner::tools::{Tool, Toolbox};
use runner::transport::Transport;
use tokio::task::JoinError;

use config::{Config, RunnerConfig};
use platform::credentials::{Auth, ProcessEnvironment};
use platform::http::ReqwestHttp;
use platform::store::FileStore;
use platform::timer::TokioTimer;
use tools::{ConfinedFolder, Journalctl, ReadTool, ServiceLogsTool, ServiceStatusTool, Systemctl};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing()?;
    let config = Config::load(&config_path())?;
    let auth = Auth::detect(
        &config.agent.provider.profile().credentials,
        &ProcessEnvironment,
    )?;
    tracing::info!(
        provider = ?config.agent.provider,
        model = %config.agent.model,
        auth = auth.describe(),
        "starting runner"
    );
    let events = leak(Events::new(EVENT_BACKLOG));
    let hub = leak(Hub::new(load_session(&config).await?, events));
    let agent = build_agent(hub, auth, &config)?;
    let server = Server {
        hub,
        clients: leak(config.clients.clone()),
    };
    tokio::select! {
        served = serve(server, &config.runner.listen) => served,
        stopped = tokio::spawn(async move { agent.run().await }) => agent_stopped(stopped),
    }
}

fn init_tracing() -> anyhow::Result<()> {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init()
        .map_err(|error| anyhow!("starting logging: {error}"))
}

fn config_path() -> PathBuf {
    std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| "package/agent.toml".into())
}

// The hub lives as long as the process, as it will on embedded targets, so it is never freed.
fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

async fn load_session(config: &Config) -> anyhow::Result<Session> {
    let file = &config.runner.session_file;
    let session = Session::load(Box::new(FileStore::new(file))).await?;
    tracing::info!(messages = session.messages().len(), file = %file.display(), "session loaded");
    Ok(session)
}

fn build_agent(hub: &'static Hub, auth: Auth, config: &Config) -> anyhow::Result<Agent> {
    let transport = Transport::new(
        Box::new(ReqwestHttp::new()?),
        Box::new(auth),
        Box::new(TokioTimer),
    );
    let model = runner::providers::build_model(config.agent.clone(), transport);
    let max_steps = config.agent.max_steps_per_turn;
    Ok(Agent::new(
        hub,
        model,
        build_tools(&config.runner)?,
        max_steps,
    ))
}

fn build_tools(runner: &RunnerConfig) -> anyhow::Result<Toolbox> {
    let tools = [
        read_tool(runner)?,
        service_logs_tool(runner),
        service_status_tool(runner),
    ];
    Ok(Toolbox::new(tools.into_iter().flatten().collect()))
}

fn read_tool(runner: &RunnerConfig) -> anyhow::Result<Option<Box<dyn Tool>>> {
    let Some(folder) = &runner.read_folder else {
        return Ok(None);
    };
    tracing::info!(folder = %folder.display(), "the agent may read this folder");
    let folder = Arc::new(ConfinedFolder::open(folder)?);
    Ok(Some(Box::new(ReadTool::new(folder))))
}

fn service_logs_tool(runner: &RunnerConfig) -> Option<Box<dyn Tool>> {
    if !runner.service_logs {
        return None;
    }
    tracing::info!("the agent may read the logs of any service");
    Some(Box::new(ServiceLogsTool::new(Arc::new(Journalctl::new()))))
}

fn service_status_tool(runner: &RunnerConfig) -> Option<Box<dyn Tool>> {
    if !runner.service_status {
        return None;
    }
    tracing::info!("the agent may read the status of any service");
    Some(Box::new(ServiceStatusTool::new(Arc::new(Systemctl::new()))))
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

async fn serve(server: Server, listen: &str) -> anyhow::Result<()> {
    let router = Router::new()
        .route("/ws", get(ws_handler))
        .with_state(server);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!("runner listening on ws://{listen}/ws");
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
