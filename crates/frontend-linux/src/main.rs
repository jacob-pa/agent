mod chat;
mod config;
mod web;
mod websocket;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use frontend::ask::Output;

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
    /// Serve the browser chat page, which then talks to the runner itself.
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
        Mode::Web => web::serve(&config).await,
        Mode::Chat => chat::run(&config.runner_url).await,
        Mode::Ask { message } => ask(&config.runner_url, &message).await,
        Mode::Send { message } => send(&config.runner_url, &message).await,
    }
}

async fn ask(runner_url: &str, message: &str) -> anyhow::Result<()> {
    let text = frontend::request::non_blank(message)?;
    let (mut outbox, mut inbox) = websocket::connect(runner_url).await?;
    let mut output = Output {
        reply: std::io::stdout(),
        notes: std::io::stderr(),
    };
    frontend::ask::ask(&mut outbox, &mut inbox, text, &mut output).await
}

async fn send(runner_url: &str, message: &str) -> anyhow::Result<()> {
    let text = frontend::request::non_blank(message)?;
    let (outbox, mut inbox) = websocket::connect(runner_url).await?;
    frontend::send::send_and_detach(outbox, &mut inbox, text).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_default_config() {
        let cli = Cli::try_parse_from(["frontend-linux", "web"]).unwrap();
        assert_eq!(cli.mode, Mode::Web);
        assert_eq!(cli.config, PathBuf::from("package/agent.toml"));
        assert_eq!(
            Cli::try_parse_from(["frontend-linux", "chat"])
                .unwrap()
                .mode,
            Mode::Chat
        );
    }

    #[test]
    fn config_flag_works_after_subcommand() {
        let cli = Cli::try_parse_from(["frontend-linux", "chat", "--config", "x.toml"]).unwrap();
        assert_eq!(cli.config, PathBuf::from("x.toml"));
    }

    #[test]
    fn ask_takes_the_message() {
        let cli = Cli::try_parse_from(["frontend-linux", "ask", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Ask {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn send_takes_the_message() {
        let cli = Cli::try_parse_from(["frontend-linux", "send", "do it"]).unwrap();
        assert_eq!(
            cli.mode,
            Mode::Send {
                message: "do it".into()
            }
        );
    }

    #[test]
    fn ask_and_send_need_a_message() {
        assert!(Cli::try_parse_from(["frontend-linux", "ask"]).is_err());
        assert!(Cli::try_parse_from(["frontend-linux", "send"]).is_err());
    }

    #[test]
    fn mode_is_required() {
        assert!(Cli::try_parse_from(["frontend-linux"]).is_err());
    }

    #[tokio::test]
    async fn blank_message_is_refused_before_connecting() {
        let error = ask("ws://127.0.0.1:1/ws", "  ").await.unwrap_err();
        assert_eq!(error.to_string(), "the message is empty");
    }
}
