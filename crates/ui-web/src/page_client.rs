use ui_protocol::client::{Client, Refusal};
use ui_protocol::{ClientMsg, DecodeError, ServerMsg};

#[cfg_attr(test, autospy::autospy)]
pub trait Socket {
    fn is_open(&self) -> bool;
    fn send(&self, bytes: &[u8]) -> Result<(), String>;
    fn close(&self);
}

pub type Sent = Result<Result<(), Refusal>, String>;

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

    pub fn submit(&mut self, text: &str) -> Sent {
        self.send(|client| client.submit(text))
    }

    pub fn reset(&mut self) -> Sent {
        self.send(Client::reset)
    }

    // The runner finishes any turn under way and then stops, so nothing is left to reconnect to.
    pub fn end(&mut self) -> Sent {
        let sent = self.send(|_| Ok(ClientMsg::Detach));
        if let (Ok(Ok(())), Some(socket)) = (&sent, &self.socket) {
            socket.close();
        }
        sent
    }

    fn send(&mut self, request: impl FnOnce(&mut Client) -> Result<ClientMsg, Refusal>) -> Sent {
        let Some(socket) = self.socket.as_ref().filter(|socket| socket.is_open()) else {
            return Ok(Err(Refusal::NotConnected));
        };
        match request(&mut self.client) {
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
        socket.close.returns.set_fn(|_| ());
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
    fn reset_sends_a_reset_and_waits_for_the_answer() {
        let socket = socket(true);
        let mut client = connected(&socket);
        assert_eq!(client.reset(), Ok(Ok(())));
        assert_eq!(socket.send.arguments, [ClientMsg::Reset.encode()]);
        assert!(client.state().is_waiting());
    }

    #[test]
    fn reset_without_an_open_socket_is_refused() {
        let socket = socket(false);
        let mut client = connected(&socket);
        assert_eq!(client.reset(), Ok(Err(Refusal::NotConnected)));
        assert!(socket.send.arguments.is_empty());
    }

    #[test]
    fn ending_sends_detach_then_closes_the_socket() {
        let socket = socket(true);
        let mut client = connected(&socket);
        assert_eq!(client.end(), Ok(Ok(())));
        assert_eq!(socket.send.arguments, [ClientMsg::Detach.encode()]);
        assert_eq!(socket.close.arguments.len(), 1);
    }

    #[test]
    fn ending_without_an_open_socket_sends_and_closes_nothing() {
        let socket = socket(false);
        let mut client = connected(&socket);
        assert_eq!(client.end(), Ok(Err(Refusal::NotConnected)));
        assert!(socket.send.arguments.is_empty());
        assert!(socket.close.arguments.is_empty());
    }

    #[test]
    fn ending_that_fails_to_send_leaves_the_socket_open() {
        let socket = socket(true);
        socket.send.returns.set_fn(|_| Err("closing".into()));
        let mut client = connected(&socket);
        assert_eq!(client.end(), Err("closing".into()));
        assert!(socket.close.arguments.is_empty());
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
