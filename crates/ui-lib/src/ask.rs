use std::io::Write;

use crate::async_client::AsyncClient;
use anyhow::{Context, bail};
use futures_util::{Sink, Stream};
use ui_protocol::client::Refusal;
use ui_protocol::{Block, BlockKind, ClientMsg, Entry, Role, ServerMsg};

const TEXT_BLOCK_SEPARATOR: &str = "\n\n";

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
    while let Some(message) = client.next_message().await? {
        let step = reply.step(message)?;
        write(output, &step).context("writing the reply")?;
        if let Step::Done(_) = step {
            return Ok(());
        }
    }
    bail!("the runner closed the connection before the reply was finished")
}

fn write<R: Write, N: Write>(output: &mut Output<R, N>, step: &Step) -> std::io::Result<()> {
    match step {
        Step::Reply(text) => write_flushed(&mut output.reply, text),
        Step::Note(text) => writeln!(output.notes, "[{text}]"),
        Step::Done(text) => write_flushed(&mut output.reply, &format!("{text}\n")),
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
    Done(String),
}

#[derive(Default)]
struct Reply {
    printed: String,
    block: Option<BlockKind>,
}

impl Reply {
    fn step(&mut self, message: ServerMsg) -> anyhow::Result<Step> {
        Ok(match message {
            ServerMsg::BlockStart { kind } => self.block_started(kind),
            ServerMsg::Delta { text } => self.delta(&text),
            ServerMsg::TurnDone => Step::Done(String::new()),
            ServerMsg::History { entries, busy } => self.resynced(&entries, busy),
            ServerMsg::Notice { text } => Step::Note(text),
            ServerMsg::Error { message } => Step::Note(message),
            ServerMsg::Replaced => bail!(Refusal::Replaced),
            ServerMsg::TurnStarted { .. } => Step::Reply(String::new()),
        })
    }

    fn block_started(&mut self, kind: BlockKind) -> Step {
        self.block = Some(kind);
        if kind == BlockKind::Text && !self.printed.is_empty() {
            return self.print(TEXT_BLOCK_SEPARATOR);
        }
        Step::Reply(String::new())
    }

    // The runner always starts a block before its deltas; a stray delta is shown rather than lost.
    fn delta(&mut self, text: &str) -> Step {
        if self.block == Some(BlockKind::Thinking) {
            return Step::Reply(String::new());
        }
        self.print(text)
    }

    fn print(&mut self, text: &str) -> Step {
        self.printed.push_str(text);
        Step::Reply(text.into())
    }

    // The runner resends the history to a client that fell behind; it holds the reply text that was missed.
    fn resynced(&mut self, entries: &[Entry], busy: bool) -> Step {
        let blocks = reply_blocks(entries);
        self.block = blocks.last().map(|block| block.kind);
        let full = reply_text(blocks);
        let missed = full.strip_prefix(self.printed.as_str()).unwrap_or_default();
        let missed = missed.to_owned();
        self.printed = full;
        if busy {
            Step::Reply(missed)
        } else {
            Step::Done(missed)
        }
    }
}

fn reply_blocks(entries: &[Entry]) -> &[Block] {
    match entries.last() {
        Some(entry) if entry.role == Role::Assistant => &entry.blocks,
        _ => &[],
    }
}

fn reply_text(blocks: &[Block]) -> String {
    let texts = blocks.iter().filter(|block| block.kind == BlockKind::Text);
    let texts: Vec<&str> = texts.map(|block| block.text.as_str()).collect();
    texts.join(TEXT_BLOCK_SEPARATOR)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::sink::SinkMapErr;
    use futures_util::{SinkExt, StreamExt};

    use super::*;

    type Inbox = futures_util::stream::Iter<std::vec::IntoIter<anyhow::Result<ServerMsg>>>;
    type Outbox<'a> = SinkMapErr<&'a mut Vec<ClientMsg>, fn(Infallible) -> anyhow::Error>;

    fn client(
        sent: &mut Vec<ClientMsg>,
        replies: Vec<ServerMsg>,
    ) -> AsyncClient<Outbox<'_>, Inbox> {
        let replies: Vec<_> = replies.into_iter().map(Ok).collect();
        AsyncClient::new(outbox(sent), futures_util::stream::iter(replies))
    }

    fn outbox(sent: &mut Vec<ClientMsg>) -> Outbox<'_> {
        sent.sink_map_err(anyhow::Error::from as fn(Infallible) -> anyhow::Error)
    }

    fn history(entries: Vec<Entry>, busy: bool) -> ServerMsg {
        ServerMsg::History { entries, busy }
    }

    fn idle_history() -> ServerMsg {
        history(vec![], false)
    }

    fn turn_started() -> ServerMsg {
        ServerMsg::TurnStarted { text: "hi".into() }
    }

    fn error(message: &str) -> ServerMsg {
        ServerMsg::Error {
            message: message.into(),
        }
    }

    fn block_start(kind: BlockKind) -> ServerMsg {
        ServerMsg::BlockStart { kind }
    }

    fn delta(text: &str) -> ServerMsg {
        ServerMsg::Delta { text: text.into() }
    }

    fn block(kind: BlockKind, text: &str) -> Block {
        Block {
            kind,
            text: text.into(),
        }
    }

    fn question() -> Entry {
        Entry {
            role: Role::User,
            blocks: vec![Block::text("hi")],
        }
    }

    fn answer(blocks: Vec<Block>) -> Entry {
        Entry {
            role: Role::Assistant,
            blocks,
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
        let replies = [vec![idle_history(), turn_started()], replies].concat();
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
            block_start(BlockKind::Thinking),
            delta("hmm"),
            block_start(BlockKind::Text),
            delta("Hel"),
            delta("lo"),
            ServerMsg::TurnDone,
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.reply, "Hello\n");
    }

    #[tokio::test]
    async fn text_blocks_are_separated_by_a_blank_line() {
        let asked = ask_with(vec![
            block_start(BlockKind::Text),
            delta("one"),
            block_start(BlockKind::Thinking),
            delta("hmm"),
            block_start(BlockKind::Text),
            delta("two"),
            ServerMsg::TurnDone,
        ])
        .await;
        assert_eq!(asked.reply, "one\n\ntwo\n");
    }

    #[tokio::test]
    async fn a_delta_before_any_block_is_printed() {
        let asked = ask_with(vec![delta("x"), ServerMsg::TurnDone]).await;
        assert_eq!(asked.reply, "x\n");
    }

    #[tokio::test]
    async fn a_turn_start_during_the_reply_prints_nothing() {
        let asked = ask_with(vec![
            block_start(BlockKind::Text),
            delta("Hel"),
            turn_started(),
            delta("lo"),
            ServerMsg::TurnDone,
        ])
        .await;
        assert_eq!(asked.reply, "Hello\n");
    }

    #[tokio::test]
    async fn a_resync_mid_reply_prints_the_missed_text() {
        let streamed = answer(vec![block(BlockKind::Thinking, "hm"), Block::text("Hello")]);
        let asked = ask_with(vec![
            block_start(BlockKind::Text),
            delta("Hel"),
            history(vec![question(), streamed], true),
            delta(" there"),
            ServerMsg::TurnDone,
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.reply, "Hello there\n");
    }

    #[tokio::test]
    async fn a_resync_after_the_turn_ended_finishes_the_reply() {
        let finished = answer(vec![Block::text("Hello"), Block::text("Bye")]);
        let asked = ask_with(vec![
            block_start(BlockKind::Text),
            delta("Hel"),
            history(vec![question(), finished], false),
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.reply, "Hello\n\nBye\n");
    }

    #[tokio::test]
    async fn a_resync_before_any_output_prints_nothing() {
        let asked = ask_with(vec![
            history(vec![question()], true),
            block_start(BlockKind::Text),
            delta("a"),
            ServerMsg::TurnDone,
        ])
        .await;
        assert_eq!(asked.reply, "a\n");
    }

    #[tokio::test]
    async fn thinking_resumed_after_a_resync_stays_hidden() {
        let thinking = answer(vec![Block::empty(BlockKind::Thinking)]);
        let asked = ask_with(vec![
            block_start(BlockKind::Thinking),
            history(vec![question(), thinking], true),
            delta("hmm"),
            ServerMsg::TurnDone,
        ])
        .await;
        assert_eq!(asked.reply, "\n");
    }

    #[tokio::test]
    async fn a_resync_that_disagrees_with_what_was_printed_adds_nothing() {
        let asked = ask_with(vec![
            delta("stray"),
            history(vec![question(), answer(vec![Block::text("kept")])], true),
            delta("!"),
            ServerMsg::TurnDone,
        ])
        .await;
        assert_eq!(asked.reply, "stray!\n");
    }

    #[tokio::test]
    async fn sends_only_the_message() {
        let asked = ask_with(vec![ServerMsg::TurnDone]).await;
        assert_eq!(asked.sent, [ClientMsg::UserMessage { text: "hi".into() }]);
    }

    #[tokio::test]
    async fn stops_reading_once_the_turn_is_done() {
        let replies = [idle_history(), turn_started(), ServerMsg::TurnDone];
        let replies =
            futures_util::stream::iter(replies.map(Ok)).chain(futures_util::stream::pending());
        let mut sent = Vec::new();
        let mut client = AsyncClient::new(outbox(&mut sent), replies);
        ask(&mut client, "hi", &mut buffers()).await.unwrap();
    }

    #[tokio::test]
    async fn notices_and_errors_mid_turn_go_to_notes() {
        let asked = ask_with(vec![
            ServerMsg::Notice {
                text: "retrying".into(),
            },
            error("saving session"),
            ServerMsg::TurnDone,
        ])
        .await;
        asked.result.unwrap();
        assert_eq!(asked.notes, "[retrying]\n[saving session]\n");
        assert_eq!(asked.reply, "\n");
    }

    #[tokio::test]
    async fn refusal_is_reported() {
        let mut sent = Vec::new();
        let replies = vec![idle_history(), error("busy")];
        let mut output = buffers();
        let result = ask(&mut client(&mut sent, replies), "hi", &mut output).await;
        assert!(result.unwrap_err().to_string().contains("busy"));
        assert!(output.reply.is_empty());
    }

    #[tokio::test]
    async fn replacement_mid_turn_is_an_error() {
        let asked = ask_with(vec![ServerMsg::Replaced]).await;
        assert!(asked.result.unwrap_err().to_string().contains("took over"));
    }

    #[tokio::test]
    async fn closed_connection_mid_turn_is_an_error() {
        let asked = ask_with(vec![block_start(BlockKind::Text), delta("par")]).await;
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
