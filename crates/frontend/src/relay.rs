use axum::extract::ws::{Message as BrowserMessage, WebSocket};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio_tungstenite::tungstenite::Message as RunnerMessage;

#[derive(Debug, PartialEq)]
enum Forward<T> {
    Send(T),
    Skip,
    Close,
}

pub async fn relay(browser: WebSocket, runner_url: String) {
    let (browser_sink, browser_stream) = browser.split();
    match tokio_tungstenite::connect_async(&runner_url).await {
        Ok((runner, _)) => {
            let (runner_sink, runner_stream) = runner.split();
            pipe_both_ways(browser_stream, browser_sink, runner_stream, runner_sink).await;
        }
        Err(error) => {
            tracing::warn!("cannot reach runner at {runner_url}: {error}");
            report_unreachable_runner(browser_sink, &error.to_string()).await;
        }
    }
}

async fn pipe_both_ways<BrowserIn, BrowserOut, RunnerIn, RunnerOut, BrowserError, RunnerError>(
    browser_in: BrowserIn,
    browser_out: BrowserOut,
    runner_in: RunnerIn,
    runner_out: RunnerOut,
) where
    BrowserIn: Stream<Item = Result<BrowserMessage, BrowserError>> + Unpin,
    BrowserOut: Sink<BrowserMessage> + Unpin,
    RunnerIn: Stream<Item = Result<RunnerMessage, RunnerError>> + Unpin,
    RunnerOut: Sink<RunnerMessage> + Unpin,
{
    tokio::select! {
        _ = pump(browser_in, runner_out, browser_to_runner) => {},
        _ = pump(runner_in, browser_out, runner_to_browser) => {},
    }
}

async fn pump<In, Out, Source, Destination, Error>(
    mut source: Source,
    mut destination: Destination,
    convert: fn(In) -> Forward<Out>,
) where
    Source: Stream<Item = Result<In, Error>> + Unpin,
    Destination: Sink<Out> + Unpin,
{
    while let Some(Ok(message)) = source.next().await {
        if !deliver(&mut destination, convert(message)).await {
            break;
        }
    }
    let _ = destination.close().await;
}

async fn deliver<Out>(destination: &mut (impl Sink<Out> + Unpin), forward: Forward<Out>) -> bool {
    match forward {
        Forward::Send(message) => destination.send(message).await.is_ok(),
        Forward::Skip => true,
        Forward::Close => false,
    }
}

fn browser_to_runner(message: BrowserMessage) -> Forward<RunnerMessage> {
    match message {
        BrowserMessage::Text(text) => Forward::Send(RunnerMessage::text(text.as_str())),
        BrowserMessage::Close(_) => Forward::Close,
        _ => Forward::Skip,
    }
}

fn runner_to_browser(message: RunnerMessage) -> Forward<BrowserMessage> {
    match message {
        RunnerMessage::Text(text) => Forward::Send(BrowserMessage::Text(text.as_str().into())),
        RunnerMessage::Close(_) => Forward::Close,
        _ => Forward::Skip,
    }
}

async fn report_unreachable_runner(mut browser: impl Sink<BrowserMessage> + Unpin, error: &str) {
    let _ = browser.send(unreachable_runner_frame(error)).await;
    let _ = browser.close().await;
}

fn unreachable_runner_frame(error: &str) -> BrowserMessage {
    let frame = serde_json::json!({
        "type": "error",
        "message": format!("UI server cannot reach the agent runner ({error})."),
    });
    BrowserMessage::Text(frame.to_string().into())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    fn browser_text(text: &str) -> BrowserMessage {
        BrowserMessage::Text(text.into())
    }

    fn runner_text(text: &str) -> RunnerMessage {
        RunnerMessage::text(text)
    }

    fn ok<T>(
        messages: Vec<T>,
    ) -> futures_util::stream::Iter<std::vec::IntoIter<Result<T, Infallible>>> {
        futures_util::stream::iter(messages.into_iter().map(Ok).collect::<Vec<_>>())
    }

    #[test]
    fn browser_text_is_forwarded() {
        assert_eq!(
            browser_to_runner(browser_text("hi")),
            Forward::Send(runner_text("hi"))
        );
    }

    #[test]
    fn browser_close_closes() {
        assert_eq!(
            browser_to_runner(BrowserMessage::Close(None)),
            Forward::Close
        );
    }

    #[test]
    fn browser_binary_is_skipped() {
        assert_eq!(
            browser_to_runner(BrowserMessage::Binary(vec![1].into())),
            Forward::Skip
        );
    }

    #[test]
    fn runner_text_is_forwarded() {
        assert_eq!(
            runner_to_browser(runner_text("hi")),
            Forward::Send(browser_text("hi"))
        );
    }

    #[test]
    fn runner_close_closes() {
        assert_eq!(
            runner_to_browser(RunnerMessage::Close(None)),
            Forward::Close
        );
    }

    #[test]
    fn runner_ping_is_skipped() {
        assert_eq!(
            runner_to_browser(RunnerMessage::Ping(vec![].into())),
            Forward::Skip
        );
    }

    #[tokio::test]
    async fn pump_forwards_until_source_ends() {
        let mut out = Vec::new();
        pump(
            ok(vec![browser_text("a"), browser_text("b")]),
            &mut out,
            browser_to_runner,
        )
        .await;
        assert_eq!(out, [runner_text("a"), runner_text("b")]);
    }

    #[tokio::test]
    async fn pump_skips_what_it_cannot_forward_and_carries_on() {
        let mut to_runner = Vec::new();
        pump(
            ok(vec![
                BrowserMessage::Binary(vec![1].into()),
                browser_text("after"),
            ]),
            &mut to_runner,
            browser_to_runner,
        )
        .await;
        assert_eq!(to_runner, [runner_text("after")]);
    }

    #[tokio::test]
    async fn pump_stops_at_close() {
        let mut out = Vec::new();
        let source = ok(vec![
            browser_text("a"),
            BrowserMessage::Close(None),
            browser_text("b"),
        ]);
        pump(source, &mut out, browser_to_runner).await;
        assert_eq!(out, [runner_text("a")]);
    }

    #[tokio::test]
    async fn pump_stops_at_stream_error() {
        let mut out = Vec::new();
        let source = futures_util::stream::iter(vec![
            Ok(runner_text("a")),
            Err("broken"),
            Ok(runner_text("b")),
        ]);
        pump(source, &mut out, runner_to_browser).await;
        assert_eq!(out, [browser_text("a")]);
    }

    #[tokio::test]
    async fn pipe_relays_browser_to_runner_and_ends_with_browser() {
        let (mut to_runner, mut to_browser) = (Vec::new(), Vec::<BrowserMessage>::new());
        pipe_both_ways(
            ok(vec![browser_text("up")]),
            &mut to_browser,
            futures_util::stream::pending::<Result<RunnerMessage, Infallible>>(),
            &mut to_runner,
        )
        .await;
        assert_eq!(to_runner, [runner_text("up")]);
    }

    #[tokio::test]
    async fn pipe_relays_runner_to_browser_and_ends_with_runner() {
        let (mut to_runner, mut to_browser) = (Vec::<RunnerMessage>::new(), Vec::new());
        pipe_both_ways(
            futures_util::stream::pending::<Result<BrowserMessage, Infallible>>(),
            &mut to_browser,
            ok(vec![runner_text("down")]),
            &mut to_runner,
        )
        .await;
        assert_eq!(to_browser, [browser_text("down")]);
    }

    #[tokio::test]
    async fn unreachable_runner_sends_error_frame() {
        let mut out = Vec::new();
        report_unreachable_runner(&mut out, "refused").await;
        let BrowserMessage::Text(text) = &out[0] else {
            panic!()
        };
        let frame: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(frame["type"], "error");
        assert_eq!(
            frame["message"],
            "UI server cannot reach the agent runner (refused)."
        );
    }

    #[test]
    fn unreachable_runner_frame_parses_as_protocol_error() {
        let BrowserMessage::Text(text) = unreachable_runner_frame("x") else {
            panic!()
        };
        assert!(text.contains(r#""type":"error""#));
    }
}
