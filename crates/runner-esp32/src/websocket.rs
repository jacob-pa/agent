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
use runner::clients::ClientsConfig;
use runner::hub::Hub;

pub const SERVER_TASKS: usize = 2;
pub const SOCKETS: usize = SERVER_TASKS;
const HTTP_BUFFER: usize = 2048;
const TCP_BUFFER: usize = 2048;
const MESSAGE_BUFFER: usize = 8192;

#[embassy_executor::task(pool_size = SERVER_TASKS)]
pub async fn serve_clients(
    task: usize,
    stack: Stack<'static>,
    hub: &'static Hub,
    clients: &'static ClientsConfig,
    port: u16,
) {
    let router = Router::new().route(
        "/ws",
        get(async move |origin: Origin, upgrade: WebSocketUpgrade| {
            admit(clients, &origin).map(|()| upgrade.on_upgrade(Client(hub)))
        }),
    );
    let config = picoserve::Config::const_default().keep_connection_alive();
    let mut http = [0; HTTP_BUFFER];
    let (mut rx, mut tx) = ([0; TCP_BUFFER], [0; TCP_BUFFER]);
    Server::new(&router, &config, &mut http)
        .listen_and_serve(task, stack, port, &mut rx, &mut tx)
        .await;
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
        match rx.next_message(buffer, pending::<()>()).await {
            Ok(Either::First(Ok(Message::Binary(bytes)))) => return Some(bytes.to_vec()),
            Ok(Either::First(Ok(Message::Close(_)) | Err(_))) | Err(_) => return None,
            Ok(Either::First(Ok(_))) => {}
            Ok(Either::Second(())) => return None,
        }
    }
}
