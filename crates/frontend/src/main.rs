mod ask;
mod chat;
mod config;
mod relay;
mod request;
mod send;

use std::path::PathBuf;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::response::IntoResponse;
use axum::routing::get;
use clap::{Parser, Subcommand};
use tower_http::services::ServeDir;

use config::FrontendConfig;

/// Front ends for the agent runner.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Config file (reads its [frontend] section).
    #[arg(short, long, global = true, default_value = "package/agent.toml")]
    config: PathBuf,

    #[command(subcommand)]
    mode: Mode,
}

#[derive(Debug, PartialEq, Subcommand)]
enum Mode {
    /// Serve the browser chat page and relay it to the runner.
    Web,
    /// Chat with the runner from this terminal.
    Chat,
    /// Send one message, print the reply and exit; the runner keeps running.
    Ask {
        /// The message to send.
        message: String,
    },
    /// Send one message and leave; the runner finishes that turn and then stops.
    Send {
        /// The message to send.
        message: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config = FrontendConfig::load(&cli.config)?;
    match cli.mode {
        Mode::Web => serve_web(&config).await,
        Mode::Chat => chat::run(&config.runner_url).await,
        Mode::Ask { message } => ask::run(&config.runner_url, &message).await,
        Mode::Send { message } => send::run(&config.runner_url, &message).await,
    }
}

async fn serve_web(config: &FrontendConfig) -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    warn_if_frontend_missing(config);
    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    tracing::info!("UI on http://{}/", config.listen);
    axum::serve(listener, router(config)).await?;
    Ok(())
}

fn warn_if_frontend_missing(config: &FrontendConfig) {
    if !config.has_frontend() {
        tracing::warn!(
            "{} has no index.html; build the frontend with `trunk build` in crates/web",
            config.static_dir.display()
        );
    }
}

fn router(config: &FrontendConfig) -> Router {
    Router::new()
        .route("/ws", get(ws_handler))
        .fallback_service(ServeDir::new(&config.static_dir))
        .with_state(config.runner_url.clone())
}

async fn ws_handler(ws: WebSocketUpgrade, State(runner_url): State<String>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| relay::relay(socket, runner_url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_default_config() {
        let cli = Cli::try_parse_from(["frontend", "web"]).unwrap();
        assert_eq!(cli.mode, Mode::Web);
        assert_eq!(cli.config, PathBuf::from("package/agent.toml"));
        assert_eq!(
            Cli::try_parse_from(["frontend", "chat"]).unwrap().mode,
            Mode::Chat
        );
    }

    #[test]
    fn config_flag_works_after_subcommand() {
        let cli = Cli::try_parse_from(["frontend", "chat", "--config", "x.toml"]).unwrap();
        assert_eq!(cli.config, PathBuf::from("x.toml"));
    }

    #[test]
    fn ask_takes_the_message() {
        let cli = Cli::try_parse_from(["frontend", "ask", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Ask {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn send_takes_the_message() {
        let cli = Cli::try_parse_from(["frontend", "send", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Send {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn ask_and_send_need_a_message() {
        assert!(Cli::try_parse_from(["frontend", "ask"]).is_err());
        assert!(Cli::try_parse_from(["frontend", "send"]).is_err());
    }

    #[test]
    fn terminal_and_oneshot_are_gone() {
        assert!(Cli::try_parse_from(["frontend", "terminal"]).is_err());
        assert!(Cli::try_parse_from(["frontend", "oneshot", "hi"]).is_err());
    }

    #[test]
    fn mode_is_required() {
        assert!(Cli::try_parse_from(["frontend"]).is_err());
    }
}
