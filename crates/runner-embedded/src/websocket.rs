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
const HTTP_BUFFER: usize = 2048;
const TCP_BUFFER: usize = 2048;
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

fn admit(clients: &ClientsConfig, origin: &Origin) -> Result<(), StatusCode> {
    if clients.admits(origin.0.as_deref()) {
        return Ok(());
    }
    log::warn!("refused a page from an origin not in [runner].allowed_origins");
    Err(StatusCode::FORBIDDEN)
}

struct Origin(Option<Vec<u8>>);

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

fn binary_sink<W: Write>(tx: SocketTx<W>) -> impl Sink<Vec<u8>, Error = W::Error> {
    futures_util::sink::unfold(tx, async |mut tx, bytes: Vec<u8>| {
        tx.send_binary(&bytes).await.map(|()| tx)
    })
}

fn frames<R: Read>(rx: SocketRx<R>) -> impl Stream<Item = Vec<u8>> {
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
    use alloc::string::String;

    use embassy_futures::select::{Either, select};
    use embassy_net::tcp::TcpSocket;
    use embedded_io_async::Write as _;
    use runner::EVENT_BACKLOG;
    use runner::platform::store::MemoryStore;
    use runner::session::Session;
    use ui_protocol::{ClientMsg, ServerMsg};

    use super::*;
    use crate::loopback::{ADDRESS, on_stack};

    const PORT: u16 = 80;
    const BINARY: u8 = 0x2;
    const CLOSE: u8 = 0x8;
    const PING: u8 = 0x9;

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

    async fn open(stack: Stack<'static>, request: &[u8]) -> TcpSocket<'static> {
        let rx = Box::leak(vec![0; 16384].into_boxed_slice());
        let tx = Box::leak(vec![0; 16384].into_boxed_slice());
        let mut socket = TcpSocket::new(stack, rx, tx);
        socket.connect((ADDRESS, PORT)).await.unwrap();
        socket.write_all(request).await.unwrap();
        socket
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
        let origin = origin.map_or(String::new(), |origin| {
            alloc::format!("Origin: {origin}\r\n")
        });
        alloc::format!(
            "GET /ws HTTP/1.1\r\nHost: runner\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin}\r\n"
        )
        .into_bytes()
    }

    fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1, 2, 3, 4];
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            length @ 0..126 => frame.push(0x80 | length as u8),
            length => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(length as u16).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .zip(mask.iter().cycle())
                .map(|(byte, key)| byte ^ key),
        );
        frame
    }

    async fn read_status(socket: &mut TcpSocket<'static>) -> String {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).await.unwrap();
            head.push(byte[0]);
        }
        String::from_utf8(head)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .trim_end()
            .into()
    }

    async fn read_message(socket: &mut TcpSocket<'static>) -> ServerMsg {
        let mut header = [0; 2];
        socket.read_exact(&mut header).await.unwrap();
        let length = match header[1] {
            126 => {
                let mut extended = [0; 2];
                socket.read_exact(&mut extended).await.unwrap();
                usize::from(u16::from_be_bytes(extended))
            }
            length => usize::from(length),
        };
        let mut payload = vec![0; length];
        socket.read_exact(&mut payload).await.unwrap();
        ServerMsg::decode(&payload).unwrap()
    }

    async fn closed(socket: &mut TcpSocket<'static>) -> bool {
        let mut rest = [0; 64];
        loop {
            match socket.read(&mut rest).await {
                Ok(0) | Err(_) => return true,
                Ok(_) => {}
            }
        }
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
