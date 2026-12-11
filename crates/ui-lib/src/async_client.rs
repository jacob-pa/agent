use std::fmt::{Display, Formatter};

use futures_util::{Sink, SinkExt, Stream, StreamExt};

use ui_protocol::client::{Client, Refusal};
use ui_protocol::{ClientMsg, ServerMsg};

pub struct AsyncClient<S, I> {
    client: Client,
    outbox: S,
    inbox: I,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Closed,
    Refused(Refusal),
    RunnerRefused(String),
}

impl<S, I, E> AsyncClient<S, I>
where
    S: Sink<ClientMsg, Error = E> + Unpin,
    I: Stream<Item = Result<ServerMsg, E>> + Unpin,
    E: From<Failure>,
{
    pub fn new(outbox: S, inbox: I) -> Self {
        Self {
            client: Client::default(),
            outbox,
            inbox,
        }
    }

    pub fn state(&self) -> &Client {
        &self.client
    }

    pub async fn request(&mut self, text: &str) -> Result<(), E> {
        self.wait_until_synced().await?;
        self.submit(text).await?.map_err(Failure::Refused)?;
        self.wait_until_accepted().await
    }

    pub async fn submit(&mut self, text: &str) -> Result<Result<(), Refusal>, E> {
        let request = self.client.submit(text);
        self.send(request).await
    }

    pub async fn reset(&mut self) -> Result<Result<(), Refusal>, E> {
        let request = self.client.reset();
        self.send(request).await
    }

    async fn send(
        &mut self,
        request: Result<ClientMsg, Refusal>,
    ) -> Result<Result<(), Refusal>, E> {
        match request {
            Ok(message) => self.outbox.send(message).await.map(Ok),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    // Cancel-safe, so it can sit in a `select!`: a message is taken off the inbox and applied in one step.
    pub async fn next_message(&mut self) -> Result<Option<ServerMsg>, E> {
        let message = self.inbox.next().await.transpose()?;
        if let Some(message) = &message {
            self.client.receive(message);
        }
        Ok(message)
    }

    pub async fn send_and_detach(mut self, text: &str) -> Result<(), E> {
        self.request(text).await?;
        self.detach().await
    }

    // The runner finishes any turn under way, then stops.
    pub async fn detach(&mut self) -> Result<(), E> {
        self.outbox.send(ClientMsg::Detach).await?;
        self.outbox.close().await
    }

    async fn wait_until_synced(&mut self) -> Result<(), E> {
        loop {
            if let ServerMsg::History { .. } = self.expect_message().await? {
                return Ok(());
            }
        }
    }

    async fn wait_until_accepted(&mut self) -> Result<(), E> {
        loop {
            match self.expect_message().await? {
                ServerMsg::TurnStarted { .. } | ServerMsg::Queued(_) => return Ok(()),
                ServerMsg::Refused { message } => Err(Failure::RunnerRefused(message))?,
                ServerMsg::Replaced => Err(Failure::Refused(Refusal::Replaced))?,
                _ => {}
            }
        }
    }

    async fn expect_message(&mut self) -> Result<ServerMsg, E> {
        Ok(self.next_message().await?.ok_or(Failure::Closed)?)
    }
}

impl Display for Failure {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("the runner closed the connection"),
            Self::Refused(refusal) => refusal.fmt(f),
            Self::RunnerRefused(message) => write!(f, "the runner refused the message: {message}"),
        }
    }
}

impl std::error::Error for Failure {}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use futures_util::FutureExt;

    use super::*;
    use ui_protocol::Pending;
    use ui_protocol::client::Phase;

    #[derive(Debug, PartialEq)]
    enum TestError {
        Failure(Failure),
        Broken,
    }

    impl From<Failure> for TestError {
        fn from(failure: Failure) -> Self {
            Self::Failure(failure)
        }
    }

    #[derive(Default)]
    struct Outbox {
        sent: Vec<ClientMsg>,
        closed: bool,
        broken_after: Option<usize>,
    }

    impl Sink<ClientMsg> for Outbox {
        type Error = TestError;

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), TestError>> {
            let broken = self
                .broken_after
                .is_some_and(|limit| self.sent.len() >= limit);
            Poll::Ready(if broken {
                Err(TestError::Broken)
            } else {
                Ok(())
            })
        }

        fn start_send(mut self: Pin<&mut Self>, message: ClientMsg) -> Result<(), TestError> {
            self.sent.push(message);
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), TestError>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Result<(), TestError>> {
            self.closed = true;
            Poll::Ready(Ok(()))
        }
    }

    type Inbox = futures_util::stream::Iter<std::vec::IntoIter<Result<ServerMsg, TestError>>>;

    fn client(replies: Vec<ServerMsg>) -> AsyncClient<Outbox, Inbox> {
        let replies: Vec<_> = replies.into_iter().map(Ok).collect();
        AsyncClient::new(Outbox::default(), futures_util::stream::iter(replies))
    }

    fn history(busy: bool) -> ServerMsg {
        ServerMsg::History {
            entries: vec![],
            busy,
            queued: vec![],
        }
    }

    fn turn_started() -> ServerMsg {
        ServerMsg::TurnStarted { text: "hi".into() }
    }

    fn error(message: &str) -> ServerMsg {
        ServerMsg::Error {
            message: message.into(),
        }
    }

    fn refused(message: &str) -> ServerMsg {
        ServerMsg::Refused {
            message: message.into(),
        }
    }

    fn user_message(text: &str) -> ClientMsg {
        ClientMsg::UserMessage { text: text.into() }
    }

    fn request(client: &mut AsyncClient<Outbox, Inbox>) -> Result<(), TestError> {
        client.request("hi").now_or_never().unwrap()
    }

    fn failure(failure: Failure) -> Result<(), TestError> {
        Err(TestError::Failure(failure))
    }

    #[test]
    fn request_sends_once_synced_and_returns_once_accepted() {
        let mut client = client(vec![history(false), turn_started(), error("later")]);
        assert_eq!(request(&mut client), Ok(()));
        assert_eq!(client.outbox.sent, [user_message("hi")]);
        assert_eq!(client.state().phase(), Phase::Running);
        assert_eq!(client.inbox.size_hint(), (1, Some(1)));
    }

    #[test]
    fn request_waits_for_the_history_before_sending() {
        let notice = ServerMsg::Notice { text: "n".into() };
        let mut client = client(vec![notice, history(false), turn_started()]);
        assert_eq!(request(&mut client), Ok(()));
    }

    #[test]
    fn request_skips_other_events_and_errors_while_waiting_to_be_accepted() {
        let notice = ServerMsg::Notice { text: "n".into() };
        let mut client = client(vec![history(false), notice, error("e"), turn_started()]);
        assert_eq!(request(&mut client), Ok(()));
    }

    #[test]
    fn request_to_a_busy_agent_is_accepted_once_queued() {
        let queued = ServerMsg::Queued(Pending::user("hi"));
        let mut client = client(vec![history(true), queued]);
        assert_eq!(request(&mut client), Ok(()));
        assert_eq!(client.outbox.sent, [user_message("hi")]);
        assert_eq!(client.state().queued(), [Pending::user("hi")]);
    }

    #[test]
    fn request_refused_by_the_runner() {
        let mut client = client(vec![history(false), refused("disk full")]);
        assert_eq!(
            request(&mut client),
            failure(Failure::RunnerRefused("disk full".into()))
        );
    }

    #[test]
    fn request_interrupted_by_another_client() {
        let mut client = client(vec![history(false), ServerMsg::Replaced]);
        assert_eq!(
            request(&mut client),
            failure(Failure::Refused(Refusal::Replaced))
        );
    }

    #[test]
    fn request_fails_when_the_runner_closes_before_the_history() {
        assert_eq!(request(&mut client(vec![])), failure(Failure::Closed));
    }

    #[test]
    fn request_fails_when_the_runner_closes_before_accepting() {
        let mut client = client(vec![history(false)]);
        assert_eq!(request(&mut client), failure(Failure::Closed));
    }

    #[test]
    fn request_waits_while_nothing_arrives() {
        let mut client = AsyncClient::new(Outbox::default(), futures_util::stream::pending());
        assert!(client.request("hi").now_or_never().is_none());
        assert!(client.outbox.sent.is_empty());
    }

    #[test]
    fn submit_sends_when_ready() {
        let mut client = client(vec![history(false)]);
        client.next_message().now_or_never().unwrap().unwrap();
        let submitted = client.submit(" hi ").now_or_never().unwrap();
        assert_eq!(submitted, Ok(Ok(())));
        assert_eq!(client.outbox.sent, [user_message("hi")]);
    }

    #[test]
    fn submit_reports_a_refusal_without_sending() {
        let submitted = client(vec![]).submit("hi").now_or_never().unwrap();
        assert_eq!(submitted, Ok(Err(Refusal::NotConnected)));
    }

    #[test]
    fn submit_reports_a_broken_outbox() {
        let mut client = client(vec![history(false)]);
        client.outbox.broken_after = Some(0);
        client.next_message().now_or_never().unwrap().unwrap();
        let submitted = client.submit("hi").now_or_never().unwrap();
        assert_eq!(submitted, Err(TestError::Broken));
    }

    #[test]
    fn reset_sends_when_ready() {
        let mut client = client(vec![history(true)]);
        client.next_message().now_or_never().unwrap().unwrap();
        let reset = client.reset().now_or_never().unwrap();
        assert_eq!(reset, Ok(Ok(())));
        assert_eq!(client.outbox.sent, [ClientMsg::Reset]);
    }

    #[test]
    fn reset_reports_a_refusal_without_sending() {
        let mut client = client(vec![]);
        let reset = client.reset().now_or_never().unwrap();
        assert_eq!(reset, Ok(Err(Refusal::NotConnected)));
        assert!(client.outbox.sent.is_empty());
    }

    #[test]
    fn detach_sends_detach_and_closes() {
        let mut client = client(vec![]);
        assert_eq!(client.detach().now_or_never().unwrap(), Ok(()));
        assert_eq!(client.outbox.sent, [ClientMsg::Detach]);
        assert!(client.outbox.closed);
    }

    #[test]
    fn messages_pass_through_the_state_machine() {
        let mut client = client(vec![history(true), error("e")]);
        let synced = client.next_message().now_or_never().unwrap();
        assert_eq!(synced, Ok(Some(history(true))));
        assert_eq!(client.state().phase(), Phase::Running);
        let message = client.next_message().now_or_never().unwrap();
        assert_eq!(message, Ok(Some(error("e"))));
        assert_eq!(client.next_message().now_or_never().unwrap(), Ok(None));
    }

    #[test]
    fn a_broken_inbox_is_an_error() {
        let mut client = AsyncClient::new(
            Outbox::default(),
            futures_util::stream::iter([Err(TestError::Broken)]),
        );
        let event = client.next_message().now_or_never().unwrap();
        assert_eq!(event, Err(TestError::Broken));
    }

    fn accepting() -> futures_util::stream::Iter<std::vec::IntoIter<Result<ServerMsg, TestError>>> {
        futures_util::stream::iter(vec![Ok(history(false)), Ok(turn_started())])
    }

    #[test]
    fn send_and_detach_detaches_and_closes_once_accepted() {
        let mut outbox = Outbox::default();
        let client = AsyncClient::new(
            &mut outbox,
            accepting().chain(futures_util::stream::pending()),
        );
        let sent = client.send_and_detach("hi").now_or_never().unwrap();
        assert_eq!(sent, Ok(()));
        assert_eq!(outbox.sent, [user_message("hi"), ClientMsg::Detach]);
        assert!(outbox.closed);
    }

    #[test]
    fn send_and_detach_does_not_detach_after_a_refusal() {
        let mut outbox = Outbox::default();
        let replies = futures_util::stream::iter(vec![Ok(history(false)), Ok(refused("busy"))]);
        let client = AsyncClient::new(&mut outbox, replies);
        let sent = client.send_and_detach("hi").now_or_never().unwrap();
        assert_eq!(sent, failure(Failure::RunnerRefused("busy".into())));
        assert_eq!(outbox.sent, [user_message("hi")]);
        assert!(!outbox.closed);
    }

    #[test]
    fn send_and_detach_reports_an_outbox_broken_before_detaching() {
        let mut outbox = Outbox {
            broken_after: Some(1),
            ..Outbox::default()
        };
        let client = AsyncClient::new(&mut outbox, accepting());
        let sent = client.send_and_detach("hi").now_or_never().unwrap();
        assert_eq!(sent, Err(TestError::Broken));
        assert!(!outbox.closed);
    }

    #[test]
    fn failures_explain_themselves() {
        let text = |failure: Failure| failure.to_string();
        assert_eq!(text(Failure::Closed), "the runner closed the connection");
        assert_eq!(
            text(Failure::Refused(Refusal::Blank)),
            Refusal::Blank.to_string()
        );
        assert_eq!(
            text(Failure::RunnerRefused("busy".into())),
            "the runner refused the message: busy"
        );
    }
}
