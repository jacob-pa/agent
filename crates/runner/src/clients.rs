use alloc::string::String;
use alloc::vec::Vec;

use serde::Deserialize;

const DEFAULT_ORIGIN: &str = "http://127.0.0.1:7800";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ClientsConfig {
    #[serde(default = "default_allowed_origins")]
    pub allowed_origins: Vec<String>,
}

impl Default for ClientsConfig {
    fn default() -> Self {
        Self {
            allowed_origins: default_allowed_origins(),
        }
    }
}

// The page that `ui-linux web` serves when its own listen address is left as shipped.
fn default_allowed_origins() -> Vec<String> {
    alloc::vec![String::from(DEFAULT_ORIGIN)]
}

impl ClientsConfig {
    // Browsers always send Origin and pages cannot forge it; other clients send none. Without
    // this check any website open in a browser that can reach the runner could drive the agent.
    pub fn admits(&self, origin: Option<&[u8]>) -> bool {
        origin.is_none_or(|origin| self.allows(origin))
    }

    fn allows(&self, origin: &[u8]) -> bool {
        self.allowed_origins
            .iter()
            .any(|allowed| allowed.trim_end_matches('/').as_bytes() == origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowing(origins: &[&str]) -> ClientsConfig {
        ClientsConfig {
            allowed_origins: origins.iter().map(|origin| String::from(*origin)).collect(),
        }
    }

    #[test]
    fn clients_without_an_origin_are_admitted() {
        assert!(allowing(&[]).admits(None));
    }

    #[test]
    fn a_listed_origin_is_admitted() {
        let clients = allowing(&["http://127.0.0.1:7800"]);
        assert!(clients.admits(Some(b"http://127.0.0.1:7800")));
    }

    #[test]
    fn an_unlisted_origin_is_refused() {
        let clients = allowing(&["http://127.0.0.1:7800"]);
        assert!(!clients.admits(Some(b"https://evil.example")));
        assert!(!clients.admits(Some(b"http://127.0.0.1:7801")));
    }

    #[test]
    fn only_the_local_page_is_admitted_by_default() {
        let clients = ClientsConfig::default();
        assert!(clients.admits(Some(b"http://127.0.0.1:7800")));
        assert!(!clients.admits(Some(b"http://localhost:7800")));
    }

    #[test]
    fn an_empty_list_admits_no_browser() {
        assert!(!allowing(&[]).admits(Some(b"http://127.0.0.1:7800")));
    }

    #[test]
    fn origins_default_when_not_configured() {
        let clients: ClientsConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(clients, ClientsConfig::default());
    }

    #[test]
    fn a_trailing_slash_in_the_setting_is_ignored() {
        let clients = allowing(&["http://pi.local:7800/"]);
        assert!(clients.admits(Some(b"http://pi.local:7800")));
    }

    #[test]
    fn the_opaque_null_origin_is_refused() {
        assert!(!allowing(&["http://127.0.0.1:7800"]).admits(Some(b"null")));
    }

    #[test]
    fn origins_are_read_from_config() {
        let clients: ClientsConfig =
            serde_json::from_str(r#"{"allowed_origins": ["http://a:1"]}"#).unwrap();
        assert_eq!(clients, allowing(&["http://a:1"]));
    }

    #[test]
    fn the_origin_list_is_optional() {
        let clients: ClientsConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(clients, ClientsConfig::default());
    }
}
