use std::io::Write;

use crate::async_client::AsyncClient;
use anyhow::{Context, bail};
use futures_util::{Sink, Stream};
use ui_protocol::client::{Event, Refusal};
use ui_protocol::{BlockKind, ClientMsg, ServerMsg};

pub struct Output<R, N> {
    pub reply: R,
    pub notes: N,
}

pub async fn ask<S, I, R, N>(
    client: &mut AsyncClient<S, I>,
    text: &str,
    output: &mut Output<R, N>,
) -> anyhow::Result<()>
where
    S: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    R: Write,
    N: Write,
{
    client.request(text).await?;
    print_reply(client, output).await
}

async fn print_reply<S, I, R, N>(
    client: &mut AsyncClient<S, I>,
    output: &mut Output<R, N>,
) -> anyhow::Result<()>
where
    S: Sink<ClientMsg, Error = anyhow::Error> + Unpin,
    I: Stream<Item = anyhow::Result<ServerMsg>> + Unpin,
    R: Write,
    N: Write,
{
    let mut reply = Reply::default();
    while let Some(event) = client.next_event().await? {
        let step = reply.step(event)?;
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
    wrote_text: bool,
}

impl Reply {
    fn step(&mut self, event: Event) -> anyhow::Result<Step> {
        Ok(match event {
            Event::BlockStarted { kind } => self.block_started(kind),
            Event::Delta { kind, text } => self.delta(kind, text),
            Event::TurnDone { .. } => Step::Done,
            Event::Notice { text } => Step::Note(text),
            Event::Error { message } | Event::Refused { message } => Step::Note(message),
            Event::Replaced => bail!(Refusal::Replaced),
            Event::Synced { .. } | Event::TurnStarted { .. } => Step::Reply(String::new()),
        })
    }

    fn block_started(&self, kind: BlockKind) -> Step {
        let separator = kind == BlockKind::Text && self.wrote_text;
        Step::Reply(if separator { "\n\n" } else { "" }.into())
    }

    fn delta(&mut self, kind: BlockKind, text: String) -> Step {
        if kind != BlockKind::Text {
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
    use crate::request::fixtures::{client, error, history, outbox, turn_started};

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
        let replies = [vec![history()], replies].concat();
        let result = ask(&mut client(&mut sent, replies), "hi", &mut output).await;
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
    async fn thinking_resumed_after_a_resync_stays_hidden() {
        let streaming = ServerMsg::History {
            entries: vec![ui_protocol::Entry {
                role: ui_protocol::Role::Assistant,
                blocks: vec![ui_protocol::Block::empty(BlockKind::Thinking)],
            }],
            busy: true,
        };
        let asked = ask_with(vec![
            turn_started(),
            block_start(BlockKind::Thinking),
            streaming,
            delta("hmm"),
            turn_done(),
        ])
        .await;
        assert_eq!(asked.reply, "\n");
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
        let replies =
            futures_util::stream::iter([Ok(history()), Ok(turn_started()), Ok(turn_done())])
                .chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        let mut client = AsyncClient::new(outbox(&mut sent), replies);
        ask(&mut client, "hi", &mut buffers()).await.unwrap();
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
        let asked = ask_with(vec![error("busy")]).await;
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
