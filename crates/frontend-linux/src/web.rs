use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use frontend::page_config::PageConfig;
use tower_http::services::ServeDir;

use crate::config::FrontendConfig;

pub async fn serve(config: &FrontendConfig) -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    warn_if_page_missing(config);
    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    tracing::info!("UI on http://{}/", config.listen);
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
