use std::io::Write;

use anyhow::{Context, bail};
use futures_util::{Sink, Stream, StreamExt};
use protocol::{BlockKind, ServerMsg};
use tokio_tungstenite::tungstenite::Message;

use crate::request::BoxedError;

pub async fn run(runner_url: &str, text: &str) -> anyhow::Result<()> {
    let text = crate::request::non_blank(text)?;
    let (mut sink, mut frames) = crate::request::connect(runner_url).await?.split();
    let mut output = Output {
        reply: std::io::stdout(),
        notes: std::io::stderr(),
    };
    ask(&mut sink, &mut frames, text, &mut output).await
}

struct Output<R, N> {
    reply: R,
    notes: N,
}

async fn ask<S, F, E, R, N>(
    sink: &mut S,
    frames: &mut F,
    text: &str,
    output: &mut Output<R, N>,
) -> anyhow::Result<()>
where
    S: Sink<Message> + Unpin,
    S::Error: Into<BoxedError>,
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
    R: Write,
    N: Write,
{
    crate::request::send_and_wait_until_accepted(sink, frames, text).await?;
    print_reply(frames, output).await
}

async fn print_reply<F, E, R, N>(frames: &mut F, output: &mut Output<R, N>) -> anyhow::Result<()>
where
    F: Stream<Item = Result<Message, E>> + Unpin,
    E: Into<BoxedError>,
    R: Write,
    N: Write,
{
    let mut reply = Reply::default();
    while let Some(message) = crate::request::next_message(frames).await? {
        let step = reply.step(message)?;
        write(output, &step).context("writing the reply")?;
        if step == Step::Done {
            return Ok(());
        }
    }
    bail!("the runner closed the connection before the reply was finished")
}

fn write<R: Write, N: Write>(output: &mut Output<R, N>, step: &Step) -> std::io::Result<()> {
    match step {
        Step::Reply(text) => write_flushed(&mut output.reply, text),
        Step::Note(text) => writeln!(output.notes, "[{text}]"),
        Step::Done => write_flushed(&mut output.reply, "\n"),
    }
}

fn write_flushed(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()
}

#[derive(Debug, PartialEq)]
enum Step {
    Reply(String),
    Note(String),
    Done,
}

#[derive(Default)]
struct Reply {
    in_text_block: bool,
    wrote_text: bool,
}

impl Reply {
    fn step(&mut self, message: ServerMsg) -> anyhow::Result<Step> {
        Ok(match message {
            ServerMsg::BlockStart { kind } => self.block_start(kind),
            ServerMsg::Delta { text } => self.delta(text),
            ServerMsg::TurnDone { .. } => Step::Done,
            ServerMsg::Notice { text } => Step::Note(text),
            ServerMsg::Error { message } => Step::Note(message),
            ServerMsg::Replaced => bail!("another client took over the session"),
            ServerMsg::History { .. } | ServerMsg::TurnStarted { .. } => Step::Reply(String::new()),
        })
    }

    fn block_start(&mut self, kind: BlockKind) -> Step {
        self.in_text_block = kind == BlockKind::Text;
        let separator = self.in_text_block && self.wrote_text;
        Step::Reply(if separator { "\n\n" } else { "" }.into())
    }

    fn delta(&mut self, text: String) -> Step {
        if !self.in_text_block {
            return Step::Reply(String::new());
        }
        self.wrote_text = true;
        Step::Reply(text)
    }
}

#[cfg(test)]
mod tests {
    use protocol::ClientMsg;
    use serde_json::json;

    use super::*;
    use crate::request::fixtures::{client, frames, history, server, turn_started};

    fn block_start(kind: &str) -> Message {
        server(json!({"type": "block_start", "kind": kind}))
    }

    fn delta(text: &str) -> Message {
        server(json!({"type": "delta", "text": text}))
    }

    fn turn_done() -> Message {
        server(json!({"type": "turn_done", "stop_reason": "end_turn"}))
    }

    struct Asked {
        result: anyhow::Result<()>,
        sent: Vec<Message>,
        reply: String,
        notes: String,
    }

    async fn ask_with(replies: Vec<Message>) -> Asked {
        let mut sent = Vec::new();
        let mut output = Output {
            reply: Vec::new(),
            notes: Vec::new(),
        };
        let result = ask(&mut sent, &mut frames(replies), "hi", &mut output).await;
        Asked {
            result,
            sent,
            reply: String::from_utf8(output.reply).unwrap(),
            notes: String::from_utf8(output.notes).unwrap(),
        }
    }

    #[tokio::test]
    async fn blank_message_is_refused_before_connecting() {
        let error = run("ws://127.0.0.1:1/ws", " ").await.unwrap_err();
        assert_eq!(error.to_string(), "the message is empty");
    }

    #[tokio::test]
    async fn unreachable_runner_is_an_error() {
        let error = run("ws://127.0.0.1:1/ws", "hi").await.unwrap_err();
        assert!(error.to_string().starts_with("connecting to the runner"));
    }

    #[tokio::test]
    async fn unwritable_output_is_an_error() {
        let mut output = Output {
            reply: crate::request::fixtures::BrokenOutput,
            notes: Vec::new(),
        };
        let replies = vec![turn_started(), block_start("text"), delta("hi")];
        let mut frames = crate::request::fixtures::frames(replies);
        let error = ask(&mut Vec::new(), &mut frames, "hi", &mut output)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("writing the reply"));
    }

    #[tokio::test]
    async fn read_error_mid_reply_is_an_error() {
        let mut frames = futures_util::stream::iter([Ok(turn_started()), Err("broken")]);
        let mut output = Output {
            reply: Vec::new(),
            notes: Vec::new(),
        };
        let error = ask(&mut Vec::new(), &mut frames, "hi", &mut output)
            .await
            .unwrap_err();
        assert_eq!(format!("{error:#}"), "reading from the runner: broken");
    }

    #[test]
    fn history_and_turn_start_add_nothing_to_the_reply() {
        let mut reply = Reply::default();
        let history = ServerMsg::History {
            entries: Vec::new(),
            busy: true,
        };
        let started = ServerMsg::TurnStarted { text: "hi".into() };
        assert_eq!(reply.step(history).unwrap(), Step::Reply(String::new()));
        assert_eq!(reply.step(started).unwrap(), Step::Reply(String::new()));
    }

    #[tokio::test]
    async fn prints_the_reply_text_without_thinking() {
        let asked = ask_with(vec![
            history(),
            turn_started(),
            block_start("thinking"),
            delta("hmm"),
            block_start("text"),
            delta("Hel"),
            delta("lo"),
            turn_done(),
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.reply, "Hello\n");
    }

    #[tokio::test]
    async fn sends_only_the_message() {
        let asked = ask_with(vec![turn_started(), turn_done()]).await;
        assert_eq!(
            asked.sent,
            [client(&ClientMsg::UserMessage { text: "hi".into() })]
        );
    }

    #[tokio::test]
    async fn text_blocks_are_separated_by_a_blank_line() {
        let asked = ask_with(vec![
            turn_started(),
            block_start("text"),
            delta("one"),
            block_start("thinking"),
            delta("hmm"),
            block_start("text"),
            delta("two"),
            turn_done(),
        ])
        .await;
        assert_eq!(asked.reply, "one\n\ntwo\n");
    }

    #[tokio::test]
    async fn stops_reading_once_the_turn_is_done() {
        let mut replies = futures_util::stream::iter(
            [turn_started(), turn_done()].map(Ok::<_, std::convert::Infallible>),
        )
        .chain(futures_util::stream::pending());
        let mut output = Output {
            reply: Vec::new(),
            notes: Vec::new(),
        };
        ask(&mut Vec::new(), &mut replies, "hi", &mut output)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn notices_and_errors_mid_turn_go_to_notes() {
        let asked = ask_with(vec![
            turn_started(),
            server(json!({"type": "notice", "text": "retrying"})),
            server(json!({"type": "error", "message": "saving session"})),
            turn_done(),
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.notes, "[retrying]\n[saving session]\n");
        assert_eq!(asked.reply, "\n");
    }

    #[tokio::test]
    async fn refusal_is_reported() {
        let busy = server(json!({"type": "error", "message": "busy"}));
        let asked = ask_with(vec![history(), busy]).await;
        assert!(asked.result.unwrap_err().to_string().contains("busy"));
        assert_eq!(asked.reply, "");
    }

    #[tokio::test]
    async fn replacement_mid_turn_is_an_error() {
        let asked = ask_with(vec![turn_started(), server(json!({"type": "replaced"}))]).await;
        assert!(asked.result.unwrap_err().to_string().contains("took over"));
    }

    #[tokio::test]
    async fn closed_connection_mid_turn_is_an_error() {
        let asked = ask_with(vec![turn_started(), block_start("text"), delta("par")]).await;
        assert!(
            asked
                .result
                .unwrap_err()
                .to_string()
                .contains("before the reply was finished")
        );
        assert_eq!(asked.reply, "par");
    }
}
