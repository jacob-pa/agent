//! One HTTP server per address in `serve_on`, each started with the runner and answering through
//! [`runner::sites::respond`], which serves nothing until the agent calls `serve`.

use std::net::SocketAddr;

use anyhow::Context;
use axum::Router;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use runner::sites::Sites;
use tokio::net::TcpListener;

use super::folder::FolderFiles;

pub fn bind(addresses: &[SocketAddr]) -> anyhow::Result<Vec<TcpListener>> {
    addresses.iter().map(bind_one).collect()
}

fn bind_one(address: &SocketAddr) -> anyhow::Result<TcpListener> {
    let listener = std::net::TcpListener::bind(address)
        .with_context(|| format!("listening for websites on {address}"))?;
    listener.set_nonblocking(true)?;
    Ok(TcpListener::from_std(listener)?)
}

pub fn port_of(listener: &TcpListener) -> u16 {
    listener.local_addr().map_or(0, |address| address.port())
}

pub fn spawn(listener: TcpListener, sites: &'static Sites, files: &'static FolderFiles) {
    let port = port_of(&listener);
    if let Ok(address) = listener.local_addr() {
        tracing::info!("the agent's websites will be served on http://{address}/");
    }
    let router = Router::new().fallback(move |method: Method, uri: Uri| async move {
        page(sites, files, port, &method, &uri).await
    });
    tokio::spawn(async move { axum::serve(listener, router).await });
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
