//! One task per address in `serve_on`, which listens there only while the agent serves a folder
//! on its port, answering through [`runner::sites::respond`].

use std::net::SocketAddr;

use anyhow::bail;
use axum::Router;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use runner::sites::Sites;
use tokio::net::TcpListener;

use super::folder::FolderFiles;

/// The tasks wait on their port, so each address needs a fixed port of its own.
pub fn ports(addresses: &[SocketAddr]) -> anyhow::Result<Vec<u16>> {
    let mut ports = Vec::new();
    for address in addresses {
        let port = address.port();
        if port == 0 || ports.contains(&port) {
            bail!("serve_on needs a fixed port for each address, each port once: {address}");
        }
        ports.push(port);
    }
    Ok(ports)
}

pub fn spawn(address: SocketAddr, sites: &'static Sites, files: &'static FolderFiles) {
    tokio::spawn(async move {
        while sites.until_served(address.port()).await.is_ok() {
            serve_until_unserved(address, sites, files).await;
        }
    });
}

async fn serve_until_unserved(
    address: SocketAddr,
    sites: &'static Sites,
    files: &'static FolderFiles,
) {
    let port = address.port();
    let listener = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%address, %error, "cannot listen for the agent's website");
            sites.listening(port, Err(error.to_string()));
            return;
        }
    };
    sites.listening(port, Ok(()));
    tracing::info!("serving the agent's website on http://{address}/");
    let router = Router::new().fallback(move |method: Method, uri: Uri| async move {
        page(sites, files, port, &method, &uri).await
    });
    let unserved = async move {
        sites.until_unserved(port).await.ok();
    };
    axum::serve(listener, router)
        .with_graceful_shutdown(unserved)
        .await
        .ok();
    sites.stopped(port);
    tracing::info!(%address, "stopped serving the agent's website");
}

async fn page(
    sites: &Sites,
    files: &FolderFiles,
    port: u16,
    method: &Method,
    uri: &Uri,
) -> Response {
    let target = uri.path_and_query().map_or("/", |target| target.as_str());
    let answer = runner::sites::respond(sites, files, port, method.as_str(), target).await;
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let extra_headers = answer.headers();
    let mut response = (status, answer.body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(answer.content_type),
    );
    for (name, value) in extra_headers {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}
