use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Credentials: crate::MaybeSend + crate::MaybeSync {
    async fn header(&self) -> anyhow::Result<AuthHeader>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AuthHeader {
    ApiKey(String),
    Bearer(String),
}

impl AuthHeader {
    pub fn into_pair(self) -> (String, String) {
        match self {
            AuthHeader::ApiKey(key) => ("x-api-key".into(), key),
            AuthHeader::Bearer(token) => ("authorization".into(), format!("Bearer {token}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_header_pair() {
        let pair = AuthHeader::ApiKey("k".into()).into_pair();
        assert_eq!(pair, ("x-api-key".into(), "k".into()));
    }

    #[test]
    fn bearer_header_pair() {
        let pair = AuthHeader::Bearer("t".into()).into_pair();
        assert_eq!(pair, ("authorization".into(), "Bearer t".into()));
    }
}
