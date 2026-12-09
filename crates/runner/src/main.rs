mod agent;
mod auth;
mod claude;
mod config;
mod connection;
mod model;
mod session;
mod state;
mod tools;
mod transcript;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::response::IntoResponse;
use axum::routing::get;
use tokio::sync::mpsc;

use agent::Agent;
use auth::{Auth, InstalledAntCli, ProcessEnvironment};
use claude::Client;
use claude::http::ReqwestHttp;
use config::Config;
use session::{FileStore, Session};
use state::App;
use tools::Toolbox;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let config = Config::load(&config_path())?;
    let auth = Auth::detect(&ProcessEnvironment, Arc::new(InstalledAntCli))?;
    tracing::info!(model = %config.agent.model, auth = auth.describe(), "starting runner");
    let session = load_session(&config)?;
    let (wake_agent, woken) = mpsc::channel(1);
    let app = Arc::new(App::new(session, wake_agent));
    let max_steps = config.agent.max_steps_per_turn;
    let client = Client::new(Box::new(ReqwestHttp::new()?), auth, config.agent.clone());
    let agent = Agent::new(app.clone(), Box::new(client), Box::new(Toolbox), max_steps);
    tokio::spawn(agent.run(woken));
    serve(app, &config.runner.listen).await
}

fn init_tracing() {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn config_path() -> PathBuf {
    std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| "package/agent.toml".into())
}

fn load_session(config: &Config) -> anyhow::Result<Session> {
    let file = &config.runner.session_file;
    let session = Session::load(Box::new(FileStore::new(file)))?;
    tracing::info!(messages = session.messages().len(), file = %file.display(), "session loaded");
    Ok(session)
}

async fn serve(app: Arc<App>, listen: &str) -> anyhow::Result<()> {
    let router = Router::new().route("/ws", get(ws_handler)).with_state(app);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!("runner listening on ws://{listen}/ws");
    axum::serve(listener, router).await?;
    Ok(())
}

async fn ws_handler(ws: WebSocketUpgrade, State(app): State<Arc<App>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| connection::serve(app, socket))
}
