mod auth;
mod config;
mod file_store;
mod reqwest_http;
mod tokio_timer;
mod websocket;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::anyhow;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::response::IntoResponse;
use axum::routing::get;
use runner::agent::Agent;
use runner::providers;
use runner::session::Session;
use runner::state::{App, EVENT_BACKLOG, Events};
use runner::tools::Toolbox;
use runner::transport::Transport;
use tokio::task::JoinError;

use auth::{Auth, InstalledAntCli, ProcessEnvironment};
use config::Config;
use file_store::FileStore;
use reqwest_http::ReqwestHttp;
use tokio_timer::TokioTimer;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing()?;
    let config = Config::load(&config_path())?;
    let auth = Auth::detect(
        config.agent.provider,
        &ProcessEnvironment,
        Arc::new(InstalledAntCli),
    )?;
    tracing::info!(
        provider = ?config.agent.provider,
        model = %config.agent.model,
        auth = auth.describe(),
        "starting runner"
    );
    let events = leak(Events::new(EVENT_BACKLOG));
    let app = leak(App::new(load_session(&config).await?, events));
    let agent = build_agent(app, auth, &config)?;
    tokio::select! {
        served = serve(app, &config.runner.listen) => served,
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

// The app lives as long as the process, as it will on embedded targets, so it is never freed.
fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

async fn load_session(config: &Config) -> anyhow::Result<Session> {
    let file = &config.runner.session_file;
    let session = Session::load(Box::new(FileStore::new(file))).await?;
    tracing::info!(messages = session.messages().len(), file = %file.display(), "session loaded");
    Ok(session)
}

fn build_agent(app: &'static App, auth: Auth, config: &Config) -> anyhow::Result<Agent> {
    let transport = Transport::new(
        Box::new(ReqwestHttp::new()?),
        Box::new(auth),
        Box::new(TokioTimer),
    );
    let model = providers::model(config.agent.clone(), transport);
    let max_steps = config.agent.max_steps_per_turn;
    Ok(Agent::new(app, model, Box::new(Toolbox), max_steps))
}

fn agent_stopped(stopped: Result<(), JoinError>) -> anyhow::Result<()> {
    match stopped {
        Ok(()) => Err(anyhow!("the agent stopped")),
        Err(error) => Err(anyhow!("the agent crashed: {error}")),
    }
}

async fn serve(app: &'static App, listen: &str) -> anyhow::Result<()> {
    let router = Router::new().route("/ws", get(ws_handler)).with_state(app);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!("runner listening on ws://{listen}/ws");
    axum::serve(listener, router).await?;
    Ok(())
}

async fn ws_handler(ws: WebSocketUpgrade, State(app): State<&'static App>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| websocket::serve(app, socket))
}
