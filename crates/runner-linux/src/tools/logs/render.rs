use super::journal::{LogEnd, LogRequest};
use crate::tools::lines::{Page, text_of};

pub fn render(request: &LogRequest, page: &Page) -> String {
    if page.lines.is_empty() {
        return format!(
            "(no log entries for {} that this runner can see)",
            request.service
        );
    }
    let lines = in_time_order(request.from, marked_lines(page));
    let body = lines.join("\n") + "\n";
    match (page.more, request.from) {
        (false, _) => body,
        (true, LogEnd::Start) => body + "(later entries are not shown)\n",
        (true, LogEnd::End) => "(earlier entries are not shown)\n".to_owned() + &body,
    }
}

fn marked_lines(page: &Page) -> Vec<String> {
    let mut lines: Vec<String> = page.lines.iter().map(|line| text_of(line)).collect();
    if page.cut_short
        && let Some(last) = lines.last_mut()
    {
        last.push_str(" … (line cut short)");
    }
    lines
}

// The journal is read newest first from the end; continuation lines of a
// multi-line message are indented and must stay below the line they continue.
fn in_time_order(from: LogEnd, lines: Vec<String>) -> Vec<String> {
    match from {
        LogEnd::Start => lines,
        LogEnd::End => entries(lines).into_iter().rev().flatten().collect(),
    }
}

fn entries(lines: Vec<String>) -> Vec<Vec<String>> {
    let mut entries: Vec<Vec<String>> = Vec::new();
    for line in lines {
        match entries.last_mut() {
            Some(entry) if line.starts_with(' ') => entry.push(line),
            _ => entries.push(vec![line]),
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(from: LogEnd) -> LogRequest {
        LogRequest {
            service: "web".into(),
            from,
            limit: 10,
        }
    }

    fn page(lines: &[&str], more: bool) -> Page {
        Page {
            lines: lines
                .iter()
                .map(|line| format!("{line}\n").into())
                .collect(),
            cut_short: false,
            more,
        }
    }

    #[test]
    fn no_lines_says_so() {
        assert_eq!(
            render(&request(LogEnd::End), &page(&[], false)),
            "(no log entries for web that this runner can see)"
        );
    }

    #[test]
    fn lines_from_the_start_keep_their_order() {
        assert_eq!(
            render(&request(LogEnd::Start), &page(&["a", "b"], false)),
            "a\nb\n"
        );
    }

    #[test]
    fn lines_from_the_end_are_put_back_in_time_order() {
        assert_eq!(
            render(&request(LogEnd::End), &page(&["c", "b", "a"], false)),
            "a\nb\nc\n"
        );
    }

    #[test]
    fn continuation_lines_stay_below_their_entry() {
        let newest_first = page(&["new", "  new more", "old", "  old more"], false);
        assert_eq!(
            render(&request(LogEnd::End), &newest_first),
            "old\n  old more\nnew\n  new more\n"
        );
    }

    #[test]
    fn more_from_the_start_is_noted_after() {
        assert_eq!(
            render(&request(LogEnd::Start), &page(&["a"], true)),
            "a\n(later entries are not shown)\n"
        );
    }

    #[test]
    fn more_from_the_end_is_noted_before() {
        assert_eq!(
            render(&request(LogEnd::End), &page(&["a"], true)),
            "(earlier entries are not shown)\na\n"
        );
    }

    #[test]
    fn a_cut_line_is_marked() {
        let cut = Page {
            lines: vec![b"b\n".to_vec(), b"aaa".to_vec()],
            cut_short: true,
            more: true,
        };
        assert_eq!(
            render(&request(LogEnd::End), &cut),
            "(earlier entries are not shown)\naaa … (line cut short)\nb\n"
        );
    }
}
