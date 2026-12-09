use alloc::string::String;
use alloc::vec;
use core::future::pending;

use embassy_net::Stack;
use futures_util::{Sink, Stream, sink, stream};
use picoserve::futures::Either;
use picoserve::io::{Read, Write};
use picoserve::response::ws::{Message, SocketRx, SocketTx, WebSocketCallback, WebSocketUpgrade};
use picoserve::routing::get;
use picoserve::{Router, Server};
use runner::connection::{self, Frame};
use runner::state::App;

pub const SERVER_TASKS: usize = 2;
const HTTP_BUFFER: usize = 2048;
const TCP_BUFFER: usize = 2048;
const MESSAGE_BUFFER: usize = 8192;

#[embassy_executor::task(pool_size = SERVER_TASKS)]
pub async fn serve_clients(task: usize, stack: Stack<'static>, app: &'static App, port: u16) {
    let router = Router::new().route(
        "/ws",
        get(async move |upgrade: WebSocketUpgrade| upgrade.on_upgrade(Client(app))),
    );
    let config = picoserve::Config::const_default().keep_connection_alive();
    let mut http = [0; HTTP_BUFFER];
    let (mut rx, mut tx) = ([0; TCP_BUFFER], [0; TCP_BUFFER]);
    Server::new(&router, &config, &mut http)
        .listen_and_serve(task, stack, port, &mut rx, &mut tx)
        .await;
}

struct Client(&'static App);

impl WebSocketCallback for Client {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        rx: SocketRx<R>,
        tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        connection::serve(self.0, text_sink(tx), frames(rx)).await;
        Ok(())
    }
}

fn text_sink<W: Write>(tx: SocketTx<W>) -> impl Sink<String, Error = W::Error> {
    sink::unfold(tx, async |mut tx, text: String| {
        tx.send_text(&text).await.map(|()| tx)
    })
}

fn frames<R: Read>(rx: SocketRx<R>) -> impl Stream<Item = Frame> {
    stream::unfold(
        (rx, vec![0; MESSAGE_BUFFER]),
        async |(mut rx, mut buffer)| {
            let frame = next_frame(&mut rx, &mut buffer).await?;
            Some((frame, (rx, buffer)))
        },
    )
}

async fn next_frame<R: Read>(rx: &mut SocketRx<R>, buffer: &mut [u8]) -> Option<Frame> {
    match rx.next_message(buffer, pending::<()>()).await {
        Ok(Either::First(Ok(Message::Text(text)))) => Some(Frame::Text(text.into())),
        Ok(Either::First(Ok(Message::Close(_)) | Err(_))) | Err(_) => None,
        Ok(Either::First(Ok(_))) => Some(Frame::Other),
        Ok(Either::Second(())) => None,
    }
}
