mod ask;
mod chat;
mod config;
#[cfg(test)]
mod fake_runner;
#[cfg(test)]
mod log_capture;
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
    if cli.mode == Mode::Web {
        tracing_subscriber::fmt::init();
    }
    run(cli).await
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let config = FrontendConfig::load(&cli.config)?;
    match cli.mode {
        Mode::Web => serve_web(&config).await,
        Mode::Chat => chat::run(&config.runner_url).await,
        Mode::Ask { message } => ask::run(&config.runner_url, &message).await,
        Mode::Send { message } => send::run(&config.runner_url, &message).await,
    }
}

async fn serve_web(config: &FrontendConfig) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    serve(listener, config).await
}

async fn serve(listener: tokio::net::TcpListener, config: &FrontendConfig) -> anyhow::Result<()> {
    warn_if_frontend_missing(config);
    tracing::info!("UI on http://{}/", listener.local_addr()?);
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

    use futures_util::{SinkExt, StreamExt};
    use protocol::{ClientMsg, ServerMsg};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;

    use crate::fake_runner::{FakeRunner, Script, echo, idle_history};
    use crate::log_capture::Logs;

    struct Setup {
        _folder: tempfile::TempDir,
        config: FrontendConfig,
        config_file: PathBuf,
    }

    fn setup(runner_url: &str, listen: &str) -> Setup {
        let folder = tempfile::tempdir().unwrap();
        let static_dir = folder.path().join("dist");
        std::fs::create_dir(&static_dir).unwrap();
        std::fs::write(static_dir.join("index.html"), "<p>chat page</p>").unwrap();
        let config_file = folder.path().join("agent.toml");
        let config = FrontendConfig {
            listen: listen.into(),
            runner_url: runner_url.into(),
            static_dir,
        };
        std::fs::write(&config_file, config_toml(&config)).unwrap();
        Setup {
            _folder: folder,
            config,
            config_file,
        }
    }

    fn config_toml(config: &FrontendConfig) -> String {
        format!(
            "[frontend]\nlisten = {:?}\nrunner_url = {:?}\nstatic_dir = {:?}\n",
            config.listen, config.runner_url, config.static_dir
        )
    }

    async fn run_mode(runner: &FakeRunner, mode: Mode) -> anyhow::Result<()> {
        let setup = setup(&runner.url, "127.0.0.1:0");
        run(Cli {
            config: setup.config_file.clone(),
            mode,
        })
        .await
    }

    async fn serving(config: &FrontendConfig) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let config = config.clone();
        tokio::spawn(async move { serve(listener, &config).await });
        address
    }

    async fn unreachable_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}/ws", listener.local_addr().unwrap())
    }

    async fn next_server_message(
        browser: &mut (
                 impl futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
                 + Unpin
             ),
    ) -> ServerMsg {
        let Some(Ok(Message::Text(text))) = browser.next().await else {
            panic!("the browser got no message");
        };
        serde_json::from_str(&text).unwrap()
    }

    #[tokio::test]
    async fn send_mode_sends_the_message_and_detaches() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let mode = Mode::Send {
            message: "hi".into(),
        };
        run_mode(&runner, mode).await.unwrap();
        assert_eq!(
            runner.received().await,
            [
                ClientMsg::UserMessage { text: "hi".into() },
                ClientMsg::Detach
            ]
        );
    }

    #[tokio::test]
    async fn ask_mode_sends_the_message_without_detaching() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let mode = Mode::Ask {
            message: "hi".into(),
        };
        run_mode(&runner, mode).await.unwrap();
        assert_eq!(
            runner.received().await,
            [ClientMsg::UserMessage { text: "hi".into() }]
        );
    }

    #[tokio::test]
    async fn chat_mode_talks_to_the_configured_runner() {
        let runner = FakeRunner::start(Vec::new(), Script::HangUp).await;
        run_mode(&runner, Mode::Chat).await.unwrap();
        assert!(runner.received().await.is_empty());
    }

    #[tokio::test]
    async fn web_mode_fails_on_a_bad_listen_address() {
        let setup = setup("ws://127.0.0.1:1/ws", "not an address");
        let cli = Cli {
            config: setup.config_file.clone(),
            mode: Mode::Web,
        };
        assert!(run(cli).await.is_err());
    }

    #[tokio::test]
    async fn missing_config_is_an_error() {
        let cli = Cli {
            config: PathBuf::from("/no/such/agent.toml"),
            mode: Mode::Chat,
        };
        let error = run(cli).await.unwrap_err();
        assert!(error.to_string().starts_with("reading /no/such/agent.toml"));
    }

    #[tokio::test]
    async fn web_server_relays_the_browser_to_the_runner() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let setup = setup(&runner.url, "unused");
        let address = serving(&setup.config).await;
        let (mut browser, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .unwrap();
        assert_eq!(next_server_message(&mut browser).await, idle_history());
        let hi = serde_json::to_string(&ClientMsg::UserMessage { text: "hi".into() }).unwrap();
        browser.send(Message::text(hi)).await.unwrap();
        assert_eq!(
            next_server_message(&mut browser).await,
            ServerMsg::TurnStarted { text: "hi".into() }
        );
        browser.close(None).await.unwrap();
        assert_eq!(
            runner.received().await,
            [ClientMsg::UserMessage { text: "hi".into() }]
        );
    }

    #[tokio::test]
    async fn web_server_tells_the_browser_when_the_runner_is_unreachable() {
        let logs = Logs::capture();
        let address = serving(&setup(&unreachable_url().await, "unused").config).await;
        let (mut browser, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .unwrap();
        let ServerMsg::Error { message } = next_server_message(&mut browser).await else {
            panic!("expected an error");
        };
        assert!(message.starts_with("UI server cannot reach the agent runner"));
        assert!(
            logs.text()
                .contains("WARN frontend::relay: cannot reach runner at ws://")
        );
    }

    #[tokio::test]
    async fn web_server_serves_the_chat_page() {
        let logs = Logs::capture();
        let setup = setup("ws://127.0.0.1:1/ws", "unused");
        let address = serving(&setup.config).await;
        let mut http = tokio::net::TcpStream::connect(&address).await.unwrap();
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        http.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.ends_with("<p>chat page</p>"));
        assert!(
            logs.text()
                .contains(&format!("INFO frontend: UI on http://{address}/"))
        );
        assert!(!logs.text().contains("WARN"));
    }

    #[tokio::test]
    async fn web_server_runs_without_a_built_page() {
        let logs = Logs::capture();
        let mut config = setup("ws://127.0.0.1:1/ws", "unused").config;
        config.static_dir = PathBuf::from("/no/such/dist");
        let address = serving(&config).await;
        let mut http = tokio::net::TcpStream::connect(&address).await.unwrap();
        http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        http.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 404"));
        assert!(
            logs.text()
                .contains("WARN frontend: /no/such/dist has no index.html")
        );
    }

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
