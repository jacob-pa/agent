use web_sys::WebSocket;

use crate::page_client::Socket;

impl Socket for WebSocket {
    fn is_open(&self) -> bool {
        self.ready_state() == WebSocket::OPEN
    }

    fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.send_with_u8_array(bytes)
            .map_err(|error| crate::describe(&error))
    }

    fn close(&self) {
        if let Err(error) = WebSocket::close(self) {
            crate::report("closing the connection", &error);
        }
    }
}
