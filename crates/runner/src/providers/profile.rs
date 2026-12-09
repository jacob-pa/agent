use alloc::boxed::Box;

use crate::config::AgentConfig;
use crate::model::Model;
use crate::transport::Transport;

// Everything the rest of the code needs to know about a provider, so that adding one only
// touches the providers folder.
pub struct Profile {
    pub default_api_base: &'static str,
    pub credentials: CredentialSources,
    pub ca_certificate_variable: &'static str,
    pub build_model: fn(AgentConfig, Transport) -> Box<dyn Model>,
}

// Where a platform may look for the secret, in order of preference.
pub struct CredentialSources {
    pub label: &'static str,
    pub api_key_variables: &'static [&'static str],
    pub bearer_token_variable: Option<&'static str>,
}
