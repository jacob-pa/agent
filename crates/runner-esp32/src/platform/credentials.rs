use alloc::boxed::Box;

use runner::platform::credentials::{Credential, Credentials};

pub struct ApiKey(pub &'static str);

#[async_trait::async_trait(?Send)]
impl Credentials for ApiKey {
    async fn credential(&self) -> anyhow::Result<Credential> {
        Ok(Credential::ApiKey(self.0.into()))
    }
}
