//! A real embassy-net stack whose driver hands every packet it sends straight back, so the tests
//! run the firmware's sockets against servers on the same stack.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::Future;
use core::net::Ipv4Addr;
use core::task::{Context, Waker};

use embassy_futures::select::{Either, select};
use embassy_net::tcp::TcpSocket;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{Config, Ipv4Cidr, Stack, StackResources, StaticConfigV4};
use embedded_io_async::{Read, Write};
use embassy_net_driver::{Capabilities, Driver, HardwareAddress, LinkState, RxToken, TxToken};
use simple_dns::rdata::{A, RData};
use simple_dns::{CLASS, Packet, RCODE, ResourceRecord};

pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
const SOCKETS: usize = 16;
// Larger than the chip's, so a test can send a datagram too big for the firmware's buffers.
const MTU: usize = 4096;

/// Runs `test` with a stack that answers on [`ADDRESS`] and looks names up there too.
pub async fn on_stack<T: Future>(test: impl FnOnce(Stack<'static>) -> T) -> T::Output {
    run_on(static_config(), test).await
}

/// Runs `test` on a stack still waiting for DHCP, which never answers.
pub async fn on_stack_without_address<T: Future>(
    test: impl FnOnce(Stack<'static>) -> T,
) -> T::Output {
    run_on(Config::dhcpv4(Default::default()), test).await
}

async fn run_on<T: Future>(config: Config, test: impl FnOnce(Stack<'static>) -> T) -> T::Output {
    let resources = Box::leak(Box::new(StackResources::<SOCKETS>::new()));
    let (stack, mut runner) = embassy_net::new(Loopback::default(), config, resources, 7);
    let Either::Second(output) = select(runner.run(), test(stack)).await;
    output
}

fn static_config() -> Config {
    Config::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(ADDRESS, 24),
        gateway: None,
        dns_servers: core::iter::once(ADDRESS).collect(),
    })
}

#[derive(Default)]
struct Loopback {
    packets: VecDeque<Vec<u8>>,
    waker: Option<Waker>,
}

impl Driver for Loopback {
    type RxToken<'a> = Received;
    type TxToken<'a> = Sending<'a>;

    fn receive(&mut self, cx: &mut Context) -> Option<(Received, Sending<'_>)> {
        match self.packets.pop_front() {
            Some(packet) => Some((Received(packet), Sending(self))),
            None => {
                self.waker = Some(cx.waker().clone());
                None
            }
        }
    }

    fn transmit(&mut self, _cx: &mut Context) -> Option<Sending<'_>> {
        Some(Sending(self))
    }

    fn link_state(&mut self, _cx: &mut Context) -> LinkState {
        LinkState::Up
    }

    fn capabilities(&self) -> Capabilities {
        let mut capabilities = Capabilities::default();
        capabilities.max_transmission_unit = MTU;
        capabilities
    }

    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ip
    }
}

struct Received(Vec<u8>);

impl RxToken for Received {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(mut self, f: F) -> R {
        f(&mut self.0)
    }
}

struct Sending<'a>(&'a mut Loopback);

impl TxToken for Sending<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0; len];
        let result = f(&mut packet);
        self.0.packets.push_back(packet);
        if let Some(waker) = self.0.waker.take() {
            waker.wake();
        }
        result
    }
}

/// Answers every DNS query on port 53 forever: names in `known` with their address, any other
/// with "no such name".
pub async fn serve_dns(stack: Stack<'static>, known: &[(&str, Ipv4Addr)]) -> ! {
    serve_udp(stack, 53, |query| vec![dns_reply(query, known)]).await
}

/// Answers each datagram that reaches `port` with the datagrams `replies` makes of it, forever.
pub async fn serve_udp(
    stack: Stack<'static>,
    port: u16,
    replies: impl Fn(&[u8]) -> Vec<Vec<u8>>,
) -> ! {
    let (mut receive_queue, mut send_queue) =
        ([PacketMetadata::EMPTY; 4], [PacketMetadata::EMPTY; 64]);
    let (mut received, mut sent) = (vec![0; 2 * MTU], vec![0; 64 * MTU]);
    let mut socket = UdpSocket::new(
        stack,
        &mut receive_queue,
        &mut received,
        &mut send_queue,
        &mut sent,
    );
    socket.bind(port).unwrap();
    let mut buffer = vec![0; MTU];
    loop {
        let (length, metadata) = socket.recv_from(&mut buffer).await.unwrap();
        for reply in replies(&buffer[..length]) {
            socket.send_to(&reply, metadata.endpoint).await.unwrap();
            // Paced, so a client with a short queue can keep up.
            embassy_time::Timer::after_millis(1).await;
        }
    }
}

fn dns_reply(query: &[u8], known: &[(&str, Ipv4Addr)]) -> Vec<u8> {
    let query = Packet::parse(query).unwrap();
    let mut reply = query.clone().into_reply();
    let question = &query.questions[0];
    let name = question.qname.to_string();
    match known.iter().find(|(known, _)| *known == name) {
        Some((_, address)) => reply.answers.push(ResourceRecord::new(
            question.qname.clone(),
            CLASS::IN,
            60,
            RData::A(A::from(*address)),
        )),
        None => *reply.rcode_mut() = RCODE::NameError,
    }
    reply.build_bytes_vec().unwrap()
}

/// How [`serve_http`] ends each connection once it has answered.
#[derive(Clone, Copy)]
pub enum Ending {
    Close,
    Reset,
}

/// Answers each HTTP request on `port` with `response` and ends the connection, forever,
/// keeping the last request it read in `request`.
pub async fn serve_http(
    stack: Stack<'static>,
    port: u16,
    (response, ending): (&[u8], Ending),
    request: &RefCell<Vec<u8>>,
) -> ! {
    let (mut rx, mut tx) = (vec![0; 8192], vec![0; 8192]);
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.accept(port).await.unwrap();
        *request.borrow_mut() = read_request(&mut socket).await;
        socket.write_all(response).await.unwrap();
        socket.flush().await.unwrap();
        match ending {
            Ending::Close => socket.close(),
            Ending::Reset => socket.abort(),
        }
        let _ = socket.flush().await;
    }
}

async fn read_request(socket: &mut TcpSocket<'_>) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request_complete(&request) {
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    request
}

fn request_complete(request: &[u8]) -> bool {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut parsed = httparse::Request::new(&mut headers);
    let head = match parsed.parse(request) {
        Ok(httparse::Status::Complete(head)) => head,
        Ok(httparse::Status::Partial) => return false,
        Err(_not_http) => return true,
    };
    let length = parsed
        .headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |header| {
            core::str::from_utf8(header.value).unwrap().parse().unwrap()
        });
    request.len() >= head + length
}
