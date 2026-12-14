//! A WebSocket client over a raw TCP socket, for the tests of the servers.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embedded_io_async::{Read, Write};

use crate::loopback::ADDRESS;

pub const PORT: u16 = 80;
pub const BINARY: u8 = 0x2;
pub const CLOSE: u8 = 0x8;
pub const PING: u8 = 0x9;

pub async fn open(stack: Stack<'static>, request: &[u8]) -> TcpSocket<'static> {
    let rx = Box::leak(vec![0; 16384].into_boxed_slice());
    let tx = Box::leak(vec![0; 16384].into_boxed_slice());
    let mut socket = TcpSocket::new(stack, rx, tx);
    socket.connect((ADDRESS, PORT)).await.unwrap();
    socket.write_all(request).await.unwrap();
    socket
}

pub fn upgrade(path: &str, origin: Option<&str>) -> Vec<u8> {
    let origin = origin.map_or(String::new(), |origin| {
        alloc::format!("Origin: {origin}\r\n")
    });
    alloc::format!(
        "GET {path} HTTP/1.1\r\nHost: runner\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin}\r\n"
    )
    .into_bytes()
}

pub fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [1, 2, 3, 4];
    let mut frame = vec![0x80 | opcode];
    match payload.len() {
        length @ 0..126 => frame.push(0x80 | length as u8),
        length => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(
        payload
            .iter()
            .zip(mask.iter().cycle())
            .map(|(byte, key)| byte ^ key),
    );
    frame
}

pub async fn read_status(socket: &mut TcpSocket<'static>) -> String {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).await.unwrap();
        head.push(byte[0]);
    }
    String::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .trim_end()
        .into()
}

pub async fn read_payload(socket: &mut TcpSocket<'static>) -> Vec<u8> {
    let mut header = [0; 2];
    socket.read_exact(&mut header).await.unwrap();
    let length = match header[1] {
        126 => {
            let mut extended = [0; 2];
            socket.read_exact(&mut extended).await.unwrap();
            usize::from(u16::from_be_bytes(extended))
        }
        length => usize::from(length),
    };
    let mut payload = vec![0; length];
    socket.read_exact(&mut payload).await.unwrap();
    payload
}

pub async fn closed(socket: &mut TcpSocket<'static>) -> bool {
    let mut rest = [0; 64];
    loop {
        match socket.read(&mut rest).await {
            Ok(0) | Err(_) => return true,
            Ok(_) => {}
        }
    }
}
