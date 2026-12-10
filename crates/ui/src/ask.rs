use std::io::Write;

use anyhow::{Context, bail};
use futures_util::{Sink, Stream};
use ui_protocol::{BlockKind, ClientMsg, ServerMsg};

pub struct Output<R, N> {
    pub reply: R,
    pub notes: N,
}

pub async fn ask<S, I, R, N>(
    outbox: &mut S,
    inbox: &mut I,
    text: &str,
    output: &mut Output<R, N>,
) -> anyhow::Result<()>
where
    S: Sink<ClientMsg> + Unpin,
    S::Error: Into<anyhow::Error>,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    R: Write,
    N: Write,
{
    crate::request::send_and_wait_until_accepted(outbox, inbox, text).await?;
    print_reply(inbox, output).await
}

async fn print_reply<I, R, N>(inbox: &mut I, output: &mut Output<R, N>) -> anyhow::Result<()>
where
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    R: Write,
    N: Write,
{
    let mut reply = Reply::default();
    while let Some(message) = crate::request::next_message(inbox).await? {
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
    use futures_util::StreamExt;

    use super::*;
    use crate::request::fixtures::{error, history, inbox, turn_started};

    fn block_start(kind: BlockKind) -> ServerMsg {
        ServerMsg::BlockStart { kind }
    }

    fn delta(text: &str) -> ServerMsg {
        ServerMsg::Delta { text: text.into() }
    }

    fn turn_done() -> ServerMsg {
        ServerMsg::TurnDone {
            stop_reason: Some("end_turn".into()),
        }
    }

    fn buffers() -> Output<Vec<u8>, Vec<u8>> {
        Output {
            reply: Vec::new(),
            notes: Vec::new(),
        }
    }

    struct Asked {
        result: anyhow::Result<()>,
        sent: Vec<ClientMsg>,
        reply: String,
        notes: String,
    }

    async fn ask_with(replies: Vec<ServerMsg>) -> Asked {
        let mut sent = Vec::new();
        let mut output = buffers();
        let result = ask(&mut sent, &mut inbox(replies), "hi", &mut output).await;
        Asked {
            result,
            sent,
            reply: String::from_utf8(output.reply).unwrap(),
            notes: String::from_utf8(output.notes).unwrap(),
        }
    }

    #[tokio::test]
    async fn prints_the_reply_text_without_thinking() {
        let asked = ask_with(vec![
            history(),
            turn_started(),
            block_start(BlockKind::Thinking),
            delta("hmm"),
            block_start(BlockKind::Text),
            delta("Hel"),
            delta("lo"),
            turn_done(),
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.reply, "Hello\n");
    }

    #[tokio::test]
    async fn history_and_turn_starts_during_the_reply_print_nothing() {
        let asked = ask_with(vec![
            turn_started(),
            block_start(BlockKind::Text),
            delta("Hel"),
            history(),
            turn_started(),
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
        assert_eq!(asked.sent, [ClientMsg::UserMessage { text: "hi".into() }]);
    }

    #[tokio::test]
    async fn text_blocks_are_separated_by_a_blank_line() {
        let asked = ask_with(vec![
            turn_started(),
            block_start(BlockKind::Text),
            delta("one"),
            block_start(BlockKind::Thinking),
            delta("hmm"),
            block_start(BlockKind::Text),
            delta("two"),
            turn_done(),
        ])
        .await;
        assert_eq!(asked.reply, "one\n\ntwo\n");
    }

    #[tokio::test]
    async fn stops_reading_once_the_turn_is_done() {
        let mut replies = futures_util::stream::iter([Ok(turn_started()), Ok(turn_done())])
            .chain(futures_util::stream::pending());
        ask(&mut Vec::new(), &mut replies, "hi", &mut buffers())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn notices_and_errors_mid_turn_go_to_notes() {
        let asked = ask_with(vec![
            turn_started(),
            ServerMsg::Notice {
                text: "retrying".into(),
            },
            error("saving session"),
            turn_done(),
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.notes, "[retrying]\n[saving session]\n");
        assert_eq!(asked.reply, "\n");
    }

    #[tokio::test]
    async fn refusal_is_reported() {
        let asked = ask_with(vec![history(), error("busy")]).await;
        assert!(asked.result.unwrap_err().to_string().contains("busy"));
        assert_eq!(asked.reply, "");
    }

    #[tokio::test]
    async fn replacement_mid_turn_is_an_error() {
        let asked = ask_with(vec![turn_started(), ServerMsg::Replaced]).await;
        assert!(asked.result.unwrap_err().to_string().contains("took over"));
    }

    #[tokio::test]
    async fn closed_connection_mid_turn_is_an_error() {
        let asked = ask_with(vec![
            turn_started(),
            block_start(BlockKind::Text),
            delta("par"),
        ])
        .await;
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
