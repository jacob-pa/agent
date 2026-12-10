use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use frontend::page_config::PageConfig;
use tower_http::services::ServeDir;

use crate::config::FrontendConfig;

pub async fn serve(config: &FrontendConfig) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    serve_on(listener, config).await
}

async fn serve_on(
    listener: tokio::net::TcpListener,
    config: &FrontendConfig,
) -> anyhow::Result<()> {
    warn_if_page_missing(config);
    tracing::info!("UI on http://{}/", listener.local_addr()?);
    axum::serve(listener, router(config)).await?;
    Ok(())
}

fn warn_if_page_missing(config: &FrontendConfig) {
    if !config.has_page() {
        tracing::warn!(
            "{} has no index.html; build the page with `trunk build` in crates/runner-web",
            config.static_dir.display()
        );
    }
}

fn router(config: &FrontendConfig) -> Router {
    let page_config = PageConfig {
        runner_url: config.runner_url.clone(),
    };
    Router::new()
        .route(
            &format!("/{}", frontend::page_config::FILE_NAME),
            get(serve_page_config),
        )
        .fallback_service(ServeDir::new(&config.static_dir))
        .with_state(page_config)
}

async fn serve_page_config(State(config): State<PageConfig>) -> Json<PageConfig> {
    Json(config)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::*;

    fn config(static_dir: &std::path::Path) -> FrontendConfig {
        FrontendConfig {
            listen: "127.0.0.1:0".into(),
            runner_url: "ws://runner:1/ws".into(),
            static_dir: static_dir.to_owned(),
        }
    }

    async fn get_body(config: &FrontendConfig, path: &str) -> (StatusCode, String) {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = router(config).oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn get_over_tcp(config: &FrontendConfig, path: &str) -> (String, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let config = config.clone();
        tokio::spawn(async move { serve_on(listener, &config).await });
        let response = get_from(&address, path).await;
        (address, response)
    }

    async fn get_from(address: &str, path: &str) -> String {
        let mut http = connect_once_listening(address).await;
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        tokio::io::AsyncWriteExt::write_all(&mut http, request.as_bytes())
            .await
            .unwrap();
        let mut response = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut http, &mut response)
            .await
            .unwrap();
        response
    }

    async fn connect_once_listening(address: &str) -> tokio::net::TcpStream {
        loop {
            if let Ok(http) = tokio::net::TcpStream::connect(address).await {
                return http;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    async fn free_address() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().to_string()
    }

    #[tokio::test]
    async fn serve_listens_on_the_configured_address() {
        let dir = tempfile::tempdir().unwrap();
        let config = FrontendConfig {
            listen: free_address().await,
            ..config(dir.path())
        };
        let address = config.listen.clone();
        tokio::spawn(async move { serve(&config).await });
        let response = get_from(&address, "/config.json").await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.ends_with(r#"{"runner_url":"ws://runner:1/ws"}"#));
    }

    #[tokio::test]
    async fn served_page_is_logged_with_its_address() {
        let logs = crate::log_capture::Logs::capture();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "page").unwrap();
        let (address, response) = get_over_tcp(&config(dir.path()), "/").await;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.ends_with("page"));
        assert!(logs.text().contains(&format!("UI on http://{address}/")));
        assert!(!logs.text().contains("WARN"));
    }

    #[tokio::test]
    async fn missing_page_is_warned_about() {
        let logs = crate::log_capture::Logs::capture();
        let dir = tempfile::tempdir().unwrap();
        let (_, response) = get_over_tcp(&config(dir.path()), "/").await;
        assert!(response.starts_with("HTTP/1.1 404"));
        let warning = format!("{} has no index.html", dir.path().display());
        assert!(logs.text().contains(&warning));
    }

    #[tokio::test]
    async fn page_config_names_the_runner() {
        let dir = tempfile::tempdir().unwrap();
        let (status, body) = get_body(&config(dir.path()), "/config.json").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            PageConfig::parse(&body).unwrap().runner_url,
            "ws://runner:1/ws"
        );
    }

    #[tokio::test]
    async fn page_files_are_served() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "page").unwrap();
        assert_eq!(
            get_body(&config(dir.path()), "/index.html").await,
            (StatusCode::OK, "page".into())
        );
    }

    #[tokio::test]
    async fn the_runner_socket_is_not_relayed() {
        let dir = tempfile::tempdir().unwrap();
        let (status, _) = get_body(&config(dir.path()), "/ws").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
