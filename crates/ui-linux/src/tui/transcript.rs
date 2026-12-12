use ratatui::style::Style;
use ratatui::text::Line;
use ui_protocol::{Block, BlockKind, Incoming};

use ui_lib::chat::transcript::{Item, NoteKind, Transcript};

pub fn lines(transcript: &Transcript) -> Vec<Line<'_>> {
    let parts = transcript.items().iter().flat_map(item_parts);
    let mut lines = Vec::new();
    for part in parts {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(part);
    }
    lines
}

// The blocks of a reply are set apart like separate items.
fn item_parts(item: &Item) -> Vec<Vec<Line<'_>>> {
    match item {
        Item::Message(incoming) => vec![message_lines(incoming)],
        Item::Reply(blocks) => blocks.iter().map(block_lines).collect(),
        Item::Note { kind, text } => {
            vec![vec![Line::styled(format!("[{text}]"), note_style(*kind))]]
        }
    }
}

fn message_lines(Incoming { text, from }: &Incoming) -> Vec<Line<'_>> {
    if from.is_empty() {
        return user_lines(text);
    }
    let header = Line::styled(format!("[Reply from {from}]"), Style::new().bold());
    [header]
        .into_iter()
        .chain(styled_lines(text, Style::new()))
        .collect()
}

fn block_lines(block: &Block) -> Vec<Line<'_>> {
    styled_lines(&block.text, block_style(block.kind)).collect()
}

fn user_lines(text: &str) -> Vec<Line<'_>> {
    text.split('\n')
        .enumerate()
        .map(|(index, line)| {
            let prefix = if index == 0 { "> " } else { "  " };
            Line::styled(format!("{prefix}{line}"), Style::new().bold())
        })
        .collect()
}

fn styled_lines(text: &str, style: Style) -> impl Iterator<Item = Line<'_>> {
    text.split('\n').map(move |line| Line::styled(line, style))
}

fn block_style(kind: BlockKind) -> Style {
    match kind {
        BlockKind::Text => Style::new(),
        BlockKind::Thinking => Style::new().dim().italic(),
    }
}

fn note_style(kind: NoteKind) -> Style {
    match kind {
        NoteKind::Error => Style::new().red(),
        NoteKind::Notice => Style::new().dim(),
    }
}

#[cfg(test)]
mod tests {
    use ui_protocol::ServerMsg;

    use super::*;

    fn after(messages: &[ServerMsg]) -> Transcript {
        let mut transcript = Transcript::default();
        for message in messages {
            transcript.receive(message);
        }
        transcript
    }

    fn texts(transcript: &Transcript) -> Vec<String> {
        lines(transcript).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn items_and_the_blocks_of_a_reply_are_set_apart_by_blank_lines() {
        let transcript = after(&[
            ServerMsg::TurnStarted { text: "hi".into() },
            ServerMsg::BlockStart {
                kind: BlockKind::Thinking,
            },
            ServerMsg::Delta { text: "hm".into() },
            ServerMsg::BlockStart {
                kind: BlockKind::Text,
            },
            ServerMsg::Delta {
                text: "Hello".into(),
            },
        ]);
        assert_eq!(texts(&transcript), ["> hi", "", "hm", "", "Hello"]);
    }

    #[test]
    fn thinking_is_dim_italic_and_text_plain() {
        let block = |kind| Block {
            kind,
            text: "x".into(),
        };
        assert_eq!(
            block_lines(&block(BlockKind::Thinking))[0].style,
            Style::new().dim().italic()
        );
        assert_eq!(block_lines(&block(BlockKind::Text))[0].style, Style::new());
    }

    #[test]
    fn a_users_message_is_bold_and_its_later_lines_indented() {
        let message = Incoming::user("a\nb");
        let shown = message_lines(&message);
        let texts: Vec<String> = shown.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["> a", "  b"]);
        assert_eq!(shown[1].style, Style::new().bold());
    }

    #[test]
    fn a_reply_from_another_agent_is_headed_with_its_sender() {
        let reply = Incoming::from_peer("helper", "done\nok");
        let texts: Vec<String> = message_lines(&reply)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(texts, ["[Reply from helper]", "done", "ok"]);
    }

    #[test]
    fn notes_are_bracketed_notices_dim_and_errors_red() {
        let mut transcript = Transcript::default();
        transcript.note(NoteKind::Notice, "n");
        transcript.note(NoteKind::Error, "e");
        assert_eq!(texts(&transcript), ["[n]", "", "[e]"]);
        let shown = lines(&transcript);
        assert_eq!(shown[0].style, Style::new().dim());
        assert_eq!(shown[2].style, Style::new().red());
    }

    #[test]
    fn an_empty_transcript_has_no_lines() {
        assert!(lines(&Transcript::default()).is_empty());
    }
}
