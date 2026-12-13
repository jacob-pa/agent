use alloc::format;
use alloc::string::String;
use alloc::vec;

use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, IpEndpoint, Stack};
use embassy_time::Duration;
use runner::Hub;
use runner::tools::ask_agent::Peer;
use runner_embedded::agents::{PeerUrl, Ports, Requests, talk};
use runner_embedded::config::MAX_AGENTS;

use crate::platform::entropy::RadioEntropy;
use crate::platform::timer::EmbassyTimer;

pub const SOCKETS: usize = MAX_AGENTS;
const TCP_BUFFER: usize = 2048;
const CONNECT_SECONDS: u64 = 10;
const CLOSE_SECONDS: u64 = 2;

#[embassy_executor::task(pool_size = MAX_AGENTS)]
pub async fn serve_peer(
    hub: &'static Hub,
    stack: Stack<'static>,
    requests: &'static Requests,
    peer: &'static Peer,
) {
    loop {
        requests.next(&peer.name).await;
        ask(hub, stack, peer).await;
    }
}

async fn ask(hub: &'static Hub, stack: Stack<'static>, peer: &Peer) {
    let url = match PeerUrl::parse(&peer.url) {
        Ok(url) => url,
        Err(error) => return hub.peer_unreachable(&peer.name, &error).await,
    };
    let (mut rx, mut tx) = (vec![0; TCP_BUFFER], vec![0; TCP_BUFFER]);
    let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
    if let Err(error) = connect(stack, &mut socket, &url).await {
        return hub.peer_unreachable(&peer.name, &error).await;
    }
    let ports = Ports {
        timer: &EmbassyTimer,
        entropy: &RadioEntropy,
    };
    talk(hub, peer, &url, socket.split(), ports).await;
    socket.close();
    let _ = embassy_time::with_timeout(Duration::from_secs(CLOSE_SECONDS), socket.flush()).await;
}

async fn connect(
    stack: Stack<'static>,
    socket: &mut TcpSocket<'_>,
    url: &PeerUrl,
) -> Result<(), String> {
    let connecting = async {
        let address = resolve(stack, &url.host).await?;
        let endpoint = IpEndpoint::new(address, url.port);
        let connected = socket.connect(endpoint).await;
        connected.map_err(|error| format!("connecting to {endpoint}: {error:?}"))
    };
    match embassy_time::with_timeout(Duration::from_secs(CONNECT_SECONDS), connecting).await {
        Ok(connected) => connected,
        Err(_) => Err(format!("connecting took over {CONNECT_SECONDS} seconds")),
    }
}

async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, String> {
    let addresses = stack.dns_query(host, DnsQueryType::A).await;
    let addresses = addresses.map_err(|error| format!("looking up {host}: {error:?}"))?;
    addresses
        .first()
        .copied()
        .ok_or_else(|| format!("{host} has no address"))
}
