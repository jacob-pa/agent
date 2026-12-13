//! The `ui-linux` binary: the terminal clients for a runner, and the server for the web page.
//! `ui-linux --help` lists its commands.
//!
//! `web` serves the page and a `config.json` naming the runner, and the page then opens its own
//! WebSocket to that runner. So the runner must be reachable from the browser's machine and list
//! the page's origin in `[runner].allowed_origins`. Add `?runner=ws://<host>:<port>/ws` to the
//! page's address to point it at another runner.
//!
//! `host` runs the agent in this process, with the model called from here, and uses the tools of the
//! executors in the `[executors.<name>]` sections: `url = "ws://<host>:<port>/tools"` each. Their
//! tools are offered to the model as `<name>_<tool>`. Chat and the page then connect to it like to
//! any runner, at `[runner].listen`.
//!
//! In a terminal, `chat` is full screen: Enter sends a line, Ctrl+R starts a new session, Ctrl+D
//! ends the session (the runner finishes and stops) and Ctrl+C only disconnects. A line sent
//! while the agent works is queued and read before its next model call.
//! Piped input instead waits for each turn to finish and exits when the input ends, which suits
//! scripts: `printf 'hello\n' | ui-linux chat`. `ask` prints only the reply's text to stdout, and
//! notices and errors to stderr. `send` detaches once the runner has accepted the message: the
//! runner refuses further messages, finishes the turn and its tool calls, saves it and exits (an
//! ESP32 restarts).

mod chat;
mod config;
mod executors;
#[cfg(test)]
mod fake_runner;
#[cfg(test)]
mod log_capture;
mod tui;
mod web;
mod websocket;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use ui_lib::ask::Output;

use config::UiConfig;

/// Front ends for the agent runner.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Config file (reads its `[ui]` section).
    #[arg(short, long, global = true, default_value = "package/agent.toml")]
    config: PathBuf,

    #[command(subcommand)]
    mode: Mode,
}

#[derive(Debug, PartialEq, Subcommand)]
enum Mode {
    /// Serve the browser chat page, which then talks to the runner itself.
    Web,
    /// Run the agent here and use the tools of the `[executors]` in the config file.
    Host,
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
    if matches!(cli.mode, Mode::Web | Mode::Host) {
        tracing_subscriber::fmt::init();
    }
    run(cli).await
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let config = UiConfig::load(&cli.config)?;
    match cli.mode {
        Mode::Host => host(&cli.config).await,
        Mode::Web => web::serve(&config).await,
        Mode::Chat => chat::run(&config.runner_url).await,
        Mode::Ask { message } => ask(&config.runner_url, &message).await,
        Mode::Send { message } => send(&config.runner_url, &message).await,
    }
}

async fn host(config: &std::path::Path) -> anyhow::Result<()> {
    let remote = executors::connect_all(&executors::load(config)?).await?;
    runner_linux::drive(config, remote).await
}

async fn ask(runner_url: &str, message: &str) -> anyhow::Result<()> {
    let mut client = websocket::connect(runner_url).await?;
    let mut output = Output {
        reply: std::io::stdout(),
        notes: std::io::stderr(),
    };
    ui_lib::ask::ask(&mut client, message, &mut output).await
}

async fn send(runner_url: &str, message: &str) -> anyhow::Result<()> {
    let client = websocket::connect(runner_url).await?;
    client.send_and_detach(message).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_default_config() {
        let cli = Cli::try_parse_from(["ui-linux", "web"]).unwrap();
        assert_eq!(cli.mode, Mode::Web);
        assert_eq!(cli.config, PathBuf::from("package/agent.toml"));
        assert_eq!(
            Cli::try_parse_from(["ui-linux", "chat"]).unwrap().mode,
            Mode::Chat
        );
    }

    #[test]
    fn host_is_a_mode() {
        assert_eq!(
            Cli::try_parse_from(["ui-linux", "host"]).unwrap().mode,
            Mode::Host
        );
    }

    #[tokio::test]
    async fn host_mode_needs_a_readable_config() {
        let cli = Cli {
            config: PathBuf::from("/no/such/agent.toml"),
            mode: Mode::Host,
        };
        let error = run(cli).await.unwrap_err();
        assert!(error.to_string().starts_with("reading /no/such/agent.toml"));
    }

    #[tokio::test]
    async fn host_mode_needs_the_agent_and_runner_sections() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("agent.toml");
        std::fs::write(
            &config,
            "[ui]\nlisten = \"x\"\nrunner_url = \"x\"\nstatic_dir = \"x\"\n",
        )
        .unwrap();
        let cli = Cli {
            config,
            mode: Mode::Host,
        };
        let error = run(cli).await.unwrap_err();
        assert!(error.to_string().contains("parsing config"), "{error:#}");
    }

    #[test]
    fn config_flag_works_after_subcommand() {
        let cli = Cli::try_parse_from(["ui-linux", "chat", "--config", "x.toml"]).unwrap();
        assert_eq!(cli.config, PathBuf::from("x.toml"));
    }

    #[test]
    fn ask_takes_the_message() {
        let cli = Cli::try_parse_from(["ui-linux", "ask", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Ask {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn send_takes_the_message() {
        let cli = Cli::try_parse_from(["ui-linux", "send", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Send {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn ask_and_send_need_a_message() {
        assert!(Cli::try_parse_from(["ui-linux", "ask"]).is_err());
        assert!(Cli::try_parse_from(["ui-linux", "send"]).is_err());
    }

    #[test]
    fn mode_is_required() {
        assert!(Cli::try_parse_from(["ui-linux"]).is_err());
    }

    use ui_protocol::ClientMsg;

    use crate::fake_runner::{FakeRunner, Script, echo, idle_history};

    struct Setup {
        _folder: tempfile::TempDir,
        config_file: PathBuf,
    }

    fn setup(runner_url: &str, listen: &str) -> Setup {
        let folder = tempfile::tempdir().unwrap();
        let config_file = folder.path().join("agent.toml");
        let text = format!(
            "[ui]\nlisten = {listen:?}\nrunner_url = {runner_url:?}\nstatic_dir = \"dist\"\n"
        );
        std::fs::write(&config_file, text).unwrap();
        Setup {
            _folder: folder,
            config_file,
        }
    }

    async fn run_mode(runner: &FakeRunner, mode: Mode) -> anyhow::Result<()> {
        let setup = setup(&runner.url, "127.0.0.1:0");
        run(Cli {
            config: setup.config_file.clone(),
            mode,
        })
        .await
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
    async fn blank_send_is_refused_without_sending() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let error = send(&runner.url, "  ").await.unwrap_err();
        assert_eq!(error.to_string(), "the message is empty");
        assert!(runner.received().await.is_empty());
    }

    #[tokio::test]
    async fn unreachable_runner_is_an_error_for_ask_and_send() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        drop(listener);
        assert!(ask(&url, "hi").await.is_err());
        assert!(send(&url, "hi").await.is_err());
    }

    #[tokio::test]
    async fn blank_question_is_refused_without_sending() {
        let runner = FakeRunner::start(vec![idle_history()], Script::Answer(echo)).await;
        let error = ask(&runner.url, "  ").await.unwrap_err();
        assert_eq!(error.to_string(), "the message is empty");
        assert!(runner.received().await.is_empty());
    }
}
