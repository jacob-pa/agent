//! The chat clients' WebSocket, served by picoserve at `/ws` on the runner's port.

use alloc::vec;
use alloc::vec::Vec;
use core::convert::Infallible;
use core::future::pending;

use embassy_net::Stack;
use futures_util::{Sink, Stream};
use picoserve::extract::FromRequestParts;
use picoserve::futures::Either;
use picoserve::io::{Read, Write};
use picoserve::request::RequestParts;
use picoserve::response::StatusCode;
use picoserve::response::ws::{Message, SocketRx, SocketTx, WebSocketCallback, WebSocketUpgrade};
use picoserve::routing::get;
use picoserve::{Router, Server};
use runner::Hub;
use runner::clients::ClientsConfig;

pub const SERVER_TASKS: usize = 2;
pub const SOCKETS: usize = SERVER_TASKS;
pub const HTTP_BUFFER: usize = 2048;
pub const TCP_BUFFER: usize = 2048;
const MESSAGE_BUFFER: usize = 8192;

pub struct ClientServer {
    pub stack: Stack<'static>,
    pub hub: &'static Hub,
    pub clients: &'static ClientsConfig,
    pub port: u16,
}

impl ClientServer {
    /// Serves one client at a time; the firmware runs [`SERVER_TASKS`] of these.
    pub async fn serve(&self, task: usize) -> ! {
        let (hub, clients) = (self.hub, self.clients);
        let router = Router::new().route(
            "/ws",
            get(async move |origin: Origin, upgrade: WebSocketUpgrade| {
                admit(clients, &origin).map(|()| upgrade.on_upgrade(Client(hub)))
            }),
        );
        let config = picoserve::Config::const_default().keep_connection_alive();
        let mut http = [0; HTTP_BUFFER];
        let (mut rx, mut tx) = ([0; TCP_BUFFER], [0; TCP_BUFFER]);
        match Server::new(&router, &config, &mut http)
            .listen_and_serve(task, self.stack, self.port, &mut rx, &mut tx)
            .await {}
    }
}

pub fn admit(clients: &ClientsConfig, origin: &Origin) -> Result<(), StatusCode> {
    if clients.admits(origin.0.as_deref()) {
        return Ok(());
    }
    log::warn!("refused a page from an origin not in [runner].allowed_origins");
    Err(StatusCode::FORBIDDEN)
}

pub struct Origin(Option<Vec<u8>>);

impl<'r, State> FromRequestParts<'r, State> for Origin {
    type Rejection = Infallible;

    async fn from_request_parts(
        _state: &'r State,
        request_parts: &RequestParts<'r>,
    ) -> Result<Self, Self::Rejection> {
        let origin = request_parts.headers().get("Origin");
        Ok(Self(origin.map(|value| value.as_raw().to_vec())))
    }
}

struct Client(&'static Hub);

impl WebSocketCallback for Client {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        rx: SocketRx<R>,
        tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        runner::connection::serve(self.0, binary_sink(tx), frames(rx)).await;
        Ok(())
    }
}

pub fn binary_sink<W: Write>(tx: SocketTx<W>) -> impl Sink<Vec<u8>, Error = W::Error> {
    futures_util::sink::unfold(tx, async |mut tx, bytes: Vec<u8>| {
        tx.send_binary(&bytes).await.map(|()| tx)
    })
}

pub fn frames<R: Read>(rx: SocketRx<R>) -> impl Stream<Item = Vec<u8>> {
    futures_util::stream::unfold(
        (rx, vec![0; MESSAGE_BUFFER]),
        async |(mut rx, mut buffer)| {
            let frame = next_frame(&mut rx, &mut buffer).await?;
            Some((frame, (rx, buffer)))
        },
    )
}

async fn next_frame<R: Read>(rx: &mut SocketRx<R>, buffer: &mut [u8]) -> Option<Vec<u8>> {
    loop {
        match rx.next_message(buffer, pending::<Infallible>()).await {
            Ok(Either::First(Ok(Message::Binary(bytes)))) => return Some(bytes.to_vec()),
            Ok(Either::First(Ok(Message::Close(_)) | Err(_))) | Err(_) => return None,
            Ok(Either::First(Ok(_))) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use embassy_futures::select::{Either, select};
    use embassy_net::tcp::TcpSocket;
    use runner::EVENT_BACKLOG;
    use runner::platform::store::MemoryStore;
    use runner::session::Session;
    use ui_protocol::{ClientMsg, ServerMsg};

    use super::*;
    use crate::loopback::on_stack;

    use crate::ws_client::{self, BINARY, CLOSE, PING, PORT, closed, frame, open, read_status};

    async fn hub() -> &'static Hub {
        let store = Box::new(MemoryStore::default());
        Hub::start(Session::load(store).await.unwrap(), EVENT_BACKLOG)
    }

    fn clients() -> &'static ClientsConfig {
        runner::leak(ClientsConfig {
            allowed_origins: vec!["http://chat.lan".into()],
        })
    }

    /// Runs `client` beside a server for `hub` on the stack.
    async fn beside_server<T>(
        hub: &'static Hub,
        client: impl AsyncFnOnce(Stack<'static>) -> T,
    ) -> T {
        on_stack(async |stack| {
            let server = ClientServer {
                stack,
                hub,
                clients: clients(),
                port: PORT,
            };
            let Either::Second(output) = select(server.serve(0), client(stack)).await;
            output
        })
        .await
    }

    /// Opens a connection to the server, sends `request`, and runs `client` on it.
    async fn connect<T>(
        hub: &'static Hub,
        request: &[u8],
        client: impl AsyncFnOnce(&mut TcpSocket<'static>) -> T,
    ) -> T {
        beside_server(hub, async |stack| {
            client(&mut open(stack, request).await).await
        })
        .await
    }

    fn upgrade(origin: Option<&str>) -> Vec<u8> {
        ws_client::upgrade("/ws", origin)
    }

    async fn read_message(socket: &mut TcpSocket<'static>) -> ServerMsg {
        ServerMsg::decode(&ws_client::read_payload(socket).await).unwrap()
    }

    #[tokio::test]
    async fn a_page_from_an_allowed_origin_is_upgraded_and_sent_the_history() {
        let hub = hub().await;
        let request = upgrade(Some("http://chat.lan"));
        let (status, first) = connect(hub, &request, async |socket| {
            (read_status(socket).await, read_message(socket).await)
        })
        .await;
        assert_eq!(status, "HTTP/1.1 101");
        assert!(matches!(first, ServerMsg::History { .. }));
    }

    #[tokio::test]
    async fn a_client_with_no_origin_is_admitted() {
        let status = connect(hub().await, &upgrade(None), read_status).await;
        assert_eq!(status, "HTTP/1.1 101");
    }

    #[tokio::test]
    async fn a_page_from_another_origin_is_refused() {
        let request = upgrade(Some("http://evil.example"));
        let status = connect(hub().await, &request, read_status).await;
        assert_eq!(status, "HTTP/1.1 403");
    }

    #[tokio::test]
    async fn a_binary_message_reaches_the_hub_and_other_frames_are_skipped() {
        let hub = hub().await;
        let message = ClientMsg::UserMessage { text: "hi".into() }.encode();
        let mut request = upgrade(None);
        request.extend(frame(PING, b"are you there"));
        request.extend(frame(BINARY, &message));
        let started = connect(hub, &request, async |socket| {
            read_status(socket).await;
            read_message(socket).await;
            read_message(socket).await
        })
        .await;
        assert_eq!(started, ServerMsg::TurnStarted { text: "hi".into() });
    }

    #[tokio::test]
    async fn a_close_frame_ends_the_connection() {
        let mut request = upgrade(None);
        request.extend(frame(CLOSE, &[]));
        let ended = connect(hub().await, &request, async |socket| {
            read_status(socket).await;
            read_message(socket).await;
            closed(socket).await
        })
        .await;
        assert!(ended);
    }

    #[tokio::test]
    async fn a_message_too_big_for_the_buffer_ends_the_connection() {
        let mut request = upgrade(None);
        request.extend(frame(BINARY, &vec![0; MESSAGE_BUFFER + 1]));
        let ended = connect(hub().await, &request, async |socket| {
            read_status(socket).await;
            read_message(socket).await;
            closed(socket).await
        })
        .await;
        assert!(ended);
    }

    #[tokio::test]
    async fn a_client_that_drops_the_connection_is_let_go_for_the_next() {
        let status = beside_server(hub().await, async |stack| {
            let mut dropped = open(stack, &upgrade(None)).await;
            read_status(&mut dropped).await;
            read_message(&mut dropped).await;
            dropped.abort();
            let _ = dropped.flush().await;
            read_status(&mut open(stack, &upgrade(None)).await).await
        })
        .await;
        assert_eq!(status, "HTTP/1.1 101");
    }
}
