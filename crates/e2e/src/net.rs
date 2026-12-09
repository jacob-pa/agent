use std::time::Duration;

use anyhow::Context;

const PORT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

pub fn free_port() -> anyhow::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

pub async fn wait_for_port(port: u16) -> anyhow::Result<()> {
    tokio::time::timeout(PORT_TIMEOUT, until_accepting(port))
        .await
        .with_context(|| format!("nothing started listening on port {port}"))
}

async fn until_accepting(port: u16) {
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
    {
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_port_is_bindable() {
        let port = free_port().unwrap();
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    }

    #[tokio::test]
    async fn waits_until_a_listener_appears() {
        let port = free_port().unwrap();
        let listen_later = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .unwrap()
        });
        wait_for_port(port).await.unwrap();
        drop(listen_later.await);
    }
}
