use alloc::boxed::Box;

use llm::platform::credentials::{Credential, Credentials};

pub struct ApiKey(pub &'static str);

#[async_trait::async_trait(?Send)]
impl Credentials for ApiKey {
    async fn credential(&self) -> anyhow::Result<Credential> {
        Ok(Credential::ApiKey(self.0.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hands_out_the_built_in_key() {
        let credential = ApiKey("sk-test").credential().await.unwrap();
        assert!(matches!(credential, Credential::ApiKey(key) if key == "sk-test"));
    }
}
