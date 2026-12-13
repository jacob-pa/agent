//! The websites the agent serves from its files, one picoserve server per port.

use embassy_net::Stack;
use picoserve::io::Read;
use picoserve::request::{Path, Request};
use picoserve::response::{Response, ResponseWriter, StatusCode};
use picoserve::routing::PathRouterService;
use picoserve::{ResponseSent, Router, Server};
use runner::platform::files::Files;
use runner::sites::Sites;

use crate::config::MAX_SITE_PORTS;

pub const SOCKETS: usize = MAX_SITE_PORTS;
const HTTP_BUFFER: usize = 1024;
const TCP_BUFFER: usize = 1536;
const SHUTDOWN_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(2);

#[derive(Clone, Copy)]
pub struct SiteServer {
    pub stack: Stack<'static>,
    pub port: u16,
    pub sites: &'static Sites,
    pub files: &'static dyn Files,
}

impl SiteServer {
    /// Listens only while the agent serves a folder on the port.
    pub async fn serve(self) {
        let port = self.port;
        let router = Router::from_service(self);
        let config = picoserve::Config::const_default();
        let mut http = [0; HTTP_BUFFER];
        let (mut rx, mut tx) = ([0; TCP_BUFFER], [0; TCP_BUFFER]);
        while self.sites.until_served(port).await.is_ok() {
            log::info!("serving the agent's website on port {port}");
            self.sites.listening(port, Ok(()));
            let unserved = async { self.sites.until_unserved(port).await.ok() };
            Server::new(&router, &config, &mut http)
                .with_graceful_shutdown(unserved, SHUTDOWN_TIMEOUT)
                .listen_and_serve(usize::from(port), self.stack, port, &mut rx, &mut tx)
                .await;
            self.sites.stopped(port);
            log::info!("stopped serving the agent's website on port {port}");
        }
    }
}

impl PathRouterService<()> for SiteServer {
    async fn call_path_router_service<R: Read, W: ResponseWriter<Error = R::Error>>(
        &self,
        _state: &(),
        _parameters: (),
        path: Path<'_>,
        request: Request<'_, R>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        let method = request.parts.method();
        let answer =
            runner::sites::respond(self.sites, self.files, self.port, method, path.encoded()).await;
        let headers = answer.headers();
        let response = Response::new(StatusCode::new(answer.status), answer.body.as_slice())
            .with_content_type(answer.content_type)
            .with_headers(headers.as_slice());
        let connection = request.body_connection.finalize().await?;
        response_writer.write_response(connection, response).await
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use embassy_futures::select::{Either, select};
    use embassy_net::tcp::TcpSocket;
    use embedded_io_async::Write as _;
    use runner::platform::files::{FilePath, Folder};

    use super::*;
    use crate::files::FlashFiles;
    use crate::loopback::{ADDRESS, on_stack};
    use crate::ram_flash::RamFlash;

    const PORT: u16 = 8000;

    async fn files() -> &'static dyn Files {
        let files = runner::leak(FlashFiles::new(RamFlash::new(8)).unwrap());
        let path = FilePath::parse("site/index.html").unwrap();
        files.write(&path, "<h1>hello</h1>").await.unwrap();
        files
    }

    async fn get(stack: Stack<'static>, request: &[u8]) -> Result<String, ()> {
        let rx = Box::leak(vec![0; 4096].into_boxed_slice());
        let tx = Box::leak(vec![0; 4096].into_boxed_slice());
        let mut socket = TcpSocket::new(stack, rx, tx);
        socket.connect((ADDRESS, PORT)).await.map_err(|_| ())?;
        socket.write_all(request).await.unwrap();
        let mut response = Vec::new();
        let mut buffer = [0; 512];
        while let Ok(read @ 1..) = socket.read(&mut buffer).await {
            response.extend_from_slice(&buffer[..read]);
        }
        Ok(String::from_utf8(response).unwrap())
    }

    const PAGE: &[u8] = b"GET / HTTP/1.1\r\nHost: device\r\nConnection: close\r\n\r\n";

    /// Serves the `site` folder, fetches `request`, then stops serving and fetches again.
    async fn while_served(request: &[u8]) -> (Result<String, ()>, Result<String, ()>) {
        let (files, sites) = (files().await, runner::leak(Sites::new(vec![PORT])));
        on_stack(async |stack| {
            let server = SiteServer {
                stack,
                port: PORT,
                sites,
                files,
            };
            let visiting = async {
                sites.serve(PORT, Folder::parse("site").unwrap()).unwrap();
                sites.until_listening(PORT).await.unwrap();
                let served = get(stack, request).await;
                sites.unserve(PORT).unwrap();
                embassy_time::Timer::after_millis(50).await;
                (served, get(stack, request).await)
            };
            match select(server.serve(), visiting).await {
                Either::First(()) => panic!("the server stopped while its port was set aside"),
                Either::Second(visits) => visits,
            }
        })
        .await
    }

    #[tokio::test]
    async fn serves_the_agents_files_while_the_folder_is_served() {
        let (served, _) = while_served(PAGE).await;
        let served = served.unwrap();
        assert!(served.starts_with("HTTP/1.1 200"));
        assert!(served.contains("content-security-policy: sandbox allow-scripts"));
        assert!(served.ends_with("<h1>hello</h1>"));
    }

    #[tokio::test]
    async fn answers_other_methods_with_what_respond_decides() {
        let request =
            b"POST / HTTP/1.1\r\nHost: device\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (served, _) = while_served(request).await;
        let served = served.unwrap();
        assert!(served.starts_with("HTTP/1.1 405"));
        assert!(served.contains("allow: GET"));
    }

    #[tokio::test]
    async fn stops_listening_once_the_folder_is_unserved() {
        let (_, after) = while_served(PAGE).await;
        assert_eq!(after, Err(()));
    }

    #[tokio::test]
    async fn a_port_not_set_aside_is_never_served() {
        let (files, sites) = (files().await, runner::leak(Sites::new(vec![PORT])));
        on_stack(async |stack| {
            let server = SiteServer {
                stack,
                port: PORT + 1,
                sites,
                files,
            };
            server.serve().await;
        })
        .await;
    }
}
