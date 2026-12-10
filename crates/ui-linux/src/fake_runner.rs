use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use ui_protocol::{ClientMsg, ClientMsgRef, ServerMsg};

pub type Answer = fn(&ClientMsg) -> Vec<ServerMsg>;

pub enum Script {
    Answer(Answer),
    HangUp,
}

pub struct FakeRunner {
    pub url: String,
    task: JoinHandle<Vec<ClientMsg>>,
}

impl FakeRunner {
    pub async fn start(greeting: Vec<ServerMsg>, script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let task = tokio::spawn(serve(listener, greeting, script));
        Self { url, task }
    }

    pub async fn received(self) -> Vec<ClientMsg> {
        self.task.await.unwrap()
    }
}

pub fn idle_history() -> ServerMsg {
    ServerMsg::History {
        entries: Vec::new(),
        busy: false,
        queued: Vec::new(),
    }
}

pub fn echo(message: &ClientMsg) -> Vec<ServerMsg> {
    let ClientMsg::UserMessage { text } = message else {
        return Vec::new();
    };
    vec![
        ServerMsg::TurnStarted { text: text.clone() },
        ServerMsg::BlockStart {
            kind: ui_protocol::BlockKind::Text,
        },
        ServerMsg::Delta {
            text: format!("echo: {text}"),
        },
        ServerMsg::TurnDone,
    ]
}

async fn serve(listener: TcpListener, greeting: Vec<ServerMsg>, script: Script) -> Vec<ClientMsg> {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    for message in &greeting {
        send(&mut socket, message).await;
    }
    match script {
        Script::Answer(answer) => answer_until_closed(&mut socket, answer).await,
        Script::HangUp => hang_up(&mut socket).await,
    }
}

async fn hang_up<S>(socket: &mut WebSocketStream<S>) -> Vec<ClientMsg>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let _ = socket.close(None).await;
    while let Some(Ok(_)) = socket.next().await {}
    Vec::new()
}

async fn answer_until_closed<S>(socket: &mut WebSocketStream<S>, answer: Answer) -> Vec<ClientMsg>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut received = Vec::new();
    while let Some(Ok(frame)) = socket.next().await {
        let Message::Binary(bytes) = frame else {
            continue;
        };
        let message = owned(ClientMsgRef::decode(&bytes).unwrap());
        for reply in answer(&message) {
            send(socket, &reply).await;
        }
        received.push(message);
    }
    received
}

fn owned(message: ClientMsgRef) -> ClientMsg {
    match message {
        ClientMsgRef::UserMessage { text } => ClientMsg::UserMessage { text: text.into() },
        ClientMsgRef::Detach => ClientMsg::Detach,
        ClientMsgRef::Reset => ClientMsg::Reset,
    }
}

async fn send<S>(socket: &mut WebSocketStream<S>, message: &ServerMsg)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let _ = socket.send(Message::binary(message.clone().encode())).await;
}
