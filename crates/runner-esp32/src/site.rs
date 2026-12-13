use embassy_net::Stack;
use picoserve::io::Read;
use picoserve::request::{Path, Request};
use picoserve::response::{Response, ResponseWriter, StatusCode};
use picoserve::routing::PathRouterService;
use picoserve::{ResponseSent, Router, Server};
use runner::sites::Sites;
use runner_embedded::config::MAX_SITE_PORTS;
use runner_embedded::files::FlashFiles;

use crate::platform::flash::PartitionFlash;

pub const SOCKETS: usize = MAX_SITE_PORTS;
const HTTP_BUFFER: usize = 1024;
const TCP_BUFFER: usize = 1536;
const SHUTDOWN_TIMEOUT: embassy_time::Duration = embassy_time::Duration::from_secs(2);

pub type SiteFiles = FlashFiles<PartitionFlash>;

// Listens only while the agent serves a folder on the port.
#[embassy_executor::task(pool_size = MAX_SITE_PORTS)]
pub async fn serve(
    stack: Stack<'static>,
    port: u16,
    sites: &'static Sites,
    files: &'static SiteFiles,
) {
    let router = Router::from_service(Site { port, sites, files });
    let config = picoserve::Config::const_default();
    let mut http = [0; HTTP_BUFFER];
    let (mut rx, mut tx) = ([0; TCP_BUFFER], [0; TCP_BUFFER]);
    while sites.until_served(port).await.is_ok() {
        log::info!("serving the agent's website on port {port}");
        sites.listening(port, Ok(()));
        let unserved = async { sites.until_unserved(port).await.ok() };
        Server::new(&router, &config, &mut http)
            .with_graceful_shutdown(unserved, SHUTDOWN_TIMEOUT)
            .listen_and_serve(usize::from(port), stack, port, &mut rx, &mut tx)
            .await;
        sites.stopped(port);
        log::info!("stopped serving the agent's website on port {port}");
    }
}

struct Site {
    port: u16,
    sites: &'static Sites,
    files: &'static SiteFiles,
}

impl PathRouterService<()> for Site {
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
