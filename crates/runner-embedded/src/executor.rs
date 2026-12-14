//! The tool host's WebSocket, served by picoserve at `/tools`: a host that runs the agent calls
//! this device's tools over it, with [`runner::executor`].

use embassy_net::Stack;
use picoserve::io::{Read, Write};
use picoserve::response::ws::{SocketRx, SocketTx, WebSocketCallback, WebSocketUpgrade};
use picoserve::routing::get;
use picoserve::{Router, Server};
use runner::clients::ClientsConfig;
use runner::tools::Toolbox;

use crate::websocket::{HTTP_BUFFER, Origin, TCP_BUFFER, admit, binary_sink, frames};

pub const SERVER_TASKS: usize = 2;
pub const SOCKETS: usize = SERVER_TASKS;

pub struct ToolServer {
    pub stack: Stack<'static>,
    pub toolbox: &'static Toolbox,
    pub clients: &'static ClientsConfig,
    pub port: u16,
}

impl ToolServer {
    /// Serves one host at a time; the firmware runs [`SERVER_TASKS`] of these.
    pub async fn serve(&self, task: usize) -> ! {
        let (toolbox, clients) = (self.toolbox, self.clients);
        let router = Router::new().route(
            "/tools",
            get(async move |origin: Origin, upgrade: WebSocketUpgrade| {
                admit(clients, &origin).map(|()| upgrade.on_upgrade(Host(toolbox)))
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

struct Host(&'static Toolbox);

impl WebSocketCallback for Host {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        rx: SocketRx<R>,
        tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        runner::executor::serve(self.0, binary_sink(tx), frames(rx)).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use embassy_futures::select::{Either, select};
    use embassy_net::tcp::TcpSocket;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use ui_protocol::tool_host::{CallOutcome, HostMsg, RunnerMsg};

    use super::*;
    use crate::loopback::on_stack;
    use crate::ws_client::{
        BINARY, CLOSE, PORT, closed, frame, open, read_payload, read_status, upgrade,
    };

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Text {
        text: String,
    }

    struct Echo;

    #[async_trait::async_trait(?Send)]
    impl runner::tools::Tool for Echo {
        type Input = Text;

        const NAME: &'static str = "echo";

        fn description(&self) -> String {
            "Echoes".into()
        }

        async fn run(&self, input: Text) -> anyhow::Result<String> {
            Ok(input.text)
        }
    }

    fn clients() -> &'static ClientsConfig {
        runner::leak(ClientsConfig {
            allowed_origins: vec!["http://host.lan".into()],
        })
    }

    async fn connect<T>(
        request: &[u8],
        client: impl AsyncFnOnce(&mut TcpSocket<'static>) -> T,
    ) -> T {
        on_stack(async |stack| {
            let server = ToolServer {
                stack,
                toolbox: runner::leak(Toolbox::new(vec![alloc::boxed::Box::new(Echo)])),
                clients: clients(),
                port: PORT,
            };
            let Either::Second(output) = select(server.serve(0), async {
                client(&mut open(stack, request).await).await
            })
            .await;
            output
        })
        .await
    }

    async fn read_message(socket: &mut TcpSocket<'static>) -> RunnerMsg {
        RunnerMsg::decode(&read_payload(socket).await).unwrap()
    }

    fn asking(message: HostMsg) -> Vec<u8> {
        let mut request = upgrade("/tools", None);
        request.extend(frame(BINARY, &message.encode()));
        request
    }

    #[tokio::test]
    async fn a_host_is_upgraded_and_told_the_tools() {
        let (status, reply) = connect(&asking(HostMsg::ListTools), async |socket| {
            (read_status(socket).await, read_message(socket).await)
        })
        .await;
        assert_eq!(status, "HTTP/1.1 101");
        let shown = alloc::format!("{reply:?}");
        assert!(
            shown.starts_with("Tools([ToolInfo { name: \"echo\""),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn a_call_is_run_and_its_result_sent() {
        let call = HostMsg::CallTool {
            id: 5,
            name: "echo".into(),
            input_json: "{\"text\":\"hi\"}".into(),
        };
        let reply = connect(&asking(call), async |socket| {
            read_status(socket).await;
            read_message(socket).await
        })
        .await;
        let expected = RunnerMsg::Result {
            id: 5,
            outcome: CallOutcome::Output("hi".into()),
        };
        assert_eq!(reply, expected);
    }

    #[tokio::test]
    async fn a_page_from_another_origin_is_refused() {
        let request = upgrade("/tools", Some("http://evil.example"));
        assert_eq!(connect(&request, read_status).await, "HTTP/1.1 403");
    }

    #[tokio::test]
    async fn a_page_from_an_allowed_origin_is_upgraded() {
        let request = upgrade("/tools", Some("http://host.lan"));
        assert_eq!(connect(&request, read_status).await, "HTTP/1.1 101");
    }

    #[tokio::test]
    async fn a_close_frame_ends_the_connection() {
        let mut request = upgrade("/tools", None);
        request.extend(frame(CLOSE, &[]));
        let ended = connect(&request, async |socket| {
            read_status(socket).await;
            closed(socket).await
        })
        .await;
        assert!(ended);
    }

    #[tokio::test]
    async fn the_chat_path_is_not_served() {
        let status = connect(&upgrade("/ws", None), read_status).await;
        assert_eq!(status, "HTTP/1.1 404");
    }
}
