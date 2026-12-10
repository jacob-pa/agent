use ui_protocol::client::{Client, Refusal};
use ui_protocol::{DecodeError, ServerMsg};

#[cfg_attr(test, autospy::autospy)]
pub trait Socket {
    fn is_open(&self) -> bool;
    fn send(&self, bytes: &[u8]) -> Result<(), String>;
}

pub struct PageClient<S> {
    client: Client,
    socket: Option<S>,
    connection: u32,
}

impl<S> Default for PageClient<S> {
    fn default() -> Self {
        Self {
            client: Client::default(),
            socket: None,
            connection: 0,
        }
    }
}

impl<S: Socket> PageClient<S> {
    pub fn state(&self) -> &Client {
        &self.client
    }

    pub fn connect(&mut self, socket: S) -> u32 {
        self.socket = Some(socket);
        self.connection += 1;
        self.connection
    }

    pub fn is_current(&self, connection: u32) -> bool {
        connection == self.connection
    }

    pub fn submit(&mut self, text: &str) -> Result<Result<(), Refusal>, String> {
        let Some(socket) = self.socket.as_ref().filter(|socket| socket.is_open()) else {
            return Ok(Err(Refusal::NotConnected));
        };
        match self.client.submit(text) {
            Ok(message) => socket.send(&message.encode()).map(Ok),
            Err(refusal) => Ok(Err(refusal)),
        }
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Result<ServerMsg, DecodeError> {
        let message = ServerMsg::decode(bytes)?;
        self.client.receive(&message);
        Ok(message)
    }

    pub fn disconnected(&mut self) {
        self.client.disconnected();
    }
}

#[cfg(test)]
mod tests {
    use ui_protocol::ClientMsg;
    use ui_protocol::client::Phase;

    use super::*;

    fn socket(open: bool) -> SocketSpy {
        let socket = SocketSpy::default();
        socket.is_open.returns.set_fn(move |_| open);
        socket.send.returns.set_fn(|_| Ok(()));
        socket
    }

    fn history() -> Vec<u8> {
        ServerMsg::History {
            entries: vec![],
            busy: false,
            queued: vec![],
        }
        .encode()
    }

    fn connected(socket: &SocketSpy) -> PageClient<SocketSpy> {
        let mut client = PageClient::default();
        client.connect(socket.clone());
        client.receive(&history()).unwrap();
        client
    }

    #[test]
    fn submit_sends_the_encoded_message() {
        let socket = socket(true);
        let mut client = connected(&socket);
        assert_eq!(client.submit(" hi "), Ok(Ok(())));
        let sent = ClientMsg::UserMessage { text: "hi".into() }.encode();
        assert_eq!(socket.send.arguments, [sent]);
        assert!(client.state().is_waiting());
    }

    #[test]
    fn submit_without_a_socket_is_refused() {
        let mut client = PageClient::<SocketSpy>::default();
        assert_eq!(client.submit("hi"), Ok(Err(Refusal::NotConnected)));
    }

    #[test]
    fn submit_on_a_socket_that_is_not_open_is_refused() {
        let socket = socket(false);
        let mut client = connected(&socket);
        assert_eq!(client.submit("hi"), Ok(Err(Refusal::NotConnected)));
        assert!(socket.send.arguments.is_empty());
    }

    #[test]
    fn submit_refused_by_the_state_machine_sends_nothing() {
        let socket = socket(true);
        let mut client = connected(&socket);
        assert_eq!(client.submit(" "), Ok(Err(Refusal::Blank)));
        assert!(socket.send.arguments.is_empty());
    }

    #[test]
    fn a_failed_send_is_an_error() {
        let socket = socket(true);
        socket.send.returns.set_fn(|_| Err("closing".into()));
        let mut client = connected(&socket);
        assert_eq!(client.submit("hi"), Err("closing".into()));
    }

    #[test]
    fn received_bytes_are_decoded_and_applied() {
        let mut client = PageClient::<SocketSpy>::default();
        let message = client.receive(&history());
        assert_eq!(
            message,
            Ok(ServerMsg::History {
                entries: vec![],
                busy: false,
                queued: vec![]
            })
        );
        assert_eq!(client.state().phase(), Phase::Idle);
    }

    #[test]
    fn undecodable_bytes_are_an_error() {
        let mut client = PageClient::<SocketSpy>::default();
        assert_eq!(client.receive(&[]), Err(DecodeError::NoKind));
    }

    #[test]
    fn each_connection_replaces_the_last() {
        let mut client = PageClient::default();
        let first = client.connect(socket(true));
        let second = client.connect(socket(true));
        assert!(!client.is_current(first));
        assert!(client.is_current(second));
    }

    #[test]
    fn disconnecting_waits_for_fresh_history() {
        let mut client = connected(&socket(true));
        client.disconnected();
        assert_eq!(client.state().phase(), Phase::Connecting);
    }
}
