use ui_protocol::page_config::{FILE_NAME, PageConfig, RUNNER_URL_PARAMETER};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Response, UrlSearchParams};

pub async fn runner_url() -> Result<String, JsValue> {
    match url_from_address_bar()? {
        Some(url) => Ok(url),
        None => configured_runner_url().await,
    }
}

fn url_from_address_bar() -> Result<Option<String>, JsValue> {
    let search = crate::window()?.location().search()?;
    Ok(UrlSearchParams::new_with_str(&search)?.get(RUNNER_URL_PARAMETER))
}

async fn configured_runner_url() -> Result<String, JsValue> {
    let response: Response = JsFuture::from(crate::window()?.fetch_with_str(FILE_NAME))
        .await?
        .dyn_into()?;
    if !response.ok() {
        return Err(format!("{FILE_NAME} answered {}", response.status()).into());
    }
    let text = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .ok_or_else(|| JsValue::from(format!("{FILE_NAME} is not text")))?;
    let config: PageConfig =
        serde_json::from_str(&text).map_err(|error| format!("{FILE_NAME}: {error}"))?;
    Ok(config.runner_url)
}
