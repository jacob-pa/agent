use anyhow::Context;
use async_trait::async_trait;
use runner::platform::credentials::{Credential, Credentials};
use runner::providers::CredentialSources;

#[cfg_attr(test, autospy::autospy)]
pub trait Environment {
    fn var(&self, name: &str) -> Option<String>;
}

pub struct ProcessEnvironment;

impl Environment for ProcessEnvironment {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

#[derive(Clone, Debug)]
pub struct Auth {
    credential: Credential,
    source: &'static str,
}

impl Auth {
    pub fn detect(sources: &CredentialSources, env: &impl Environment) -> anyhow::Result<Self> {
        api_key(env, sources.api_key_variables)
            .or_else(|| bearer_token(env, sources.bearer_token_variable))
            .with_context(|| missing_credentials(sources))
    }

    pub fn describe(&self) -> &'static str {
        self.source
    }
}

#[async_trait]
impl Credentials for Auth {
    async fn credential(&self) -> anyhow::Result<Credential> {
        Ok(self.credential.clone())
    }
}

fn api_key(env: &impl Environment, names: &[&'static str]) -> Option<Auth> {
    names.iter().find_map(|&name| {
        non_empty_var(env, name).map(|key| Auth {
            credential: Credential::ApiKey(key),
            source: name,
        })
    })
}

fn bearer_token(env: &impl Environment, name: Option<&'static str>) -> Option<Auth> {
    let name = name?;
    non_empty_var(env, name).map(|token| Auth {
        credential: Credential::Bearer(token),
        source: name,
    })
}

fn non_empty_var(env: &impl Environment, name: &str) -> Option<String> {
    env.var(name).filter(|value| !value.trim().is_empty())
}

fn missing_credentials(sources: &CredentialSources) -> String {
    let preferred_key = sources.api_key_variables.first().copied();
    let variables: Vec<&str> = preferred_key
        .into_iter()
        .chain(sources.bearer_token_variable)
        .collect();
    format!(
        "no {} credentials found: set {}",
        sources.label,
        variables.join(" or ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_OR_TOKEN: CredentialSources = CredentialSources {
        label: "Test",
        api_key_variables: &["TEST_API_KEY"],
        bearer_token_variable: Some("TEST_AUTH_TOKEN"),
    };

    const TWO_KEYS: CredentialSources = CredentialSources {
        label: "Test",
        api_key_variables: &["FIRST_KEY", "SECOND_KEY"],
        bearer_token_variable: None,
    };

    fn env(vars: &[(&str, &str)]) -> EnvironmentSpy {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let env = EnvironmentSpy::default();
        env.var.returns.set_fn(move |name| {
            vars.iter()
                .find(|(var, _)| var == name)
                .map(|(_, value)| value.clone())
        });
        env
    }

    fn detected(sources: &CredentialSources, vars: &[(&str, &str)]) -> Auth {
        Auth::detect(sources, &env(vars)).unwrap()
    }

    fn detect_error(sources: &CredentialSources) -> String {
        Auth::detect(sources, &env(&[])).unwrap_err().to_string()
    }

    fn api_key_from(auth: &Auth) -> Option<(&str, &'static str)> {
        match &auth.credential {
            Credential::ApiKey(key) => Some((key.as_str(), auth.source)),
            Credential::Bearer(_) => None,
        }
    }

    #[test]
    fn process_environment_reads_the_real_variables() {
        assert_eq!(ProcessEnvironment.var("PATH"), std::env::var("PATH").ok());
        assert_eq!(ProcessEnvironment.var("RUNNER_TEST_UNSET_VARIABLE"), None);
    }

    #[test]
    fn api_key_wins_over_token() {
        let auth = detected(
            &KEY_OR_TOKEN,
            &[("TEST_API_KEY", "k"), ("TEST_AUTH_TOKEN", "t")],
        );
        assert_eq!(api_key_from(&auth), Some(("k", "TEST_API_KEY")));
    }

    #[test]
    fn token_used_without_api_key() {
        let auth = detected(&KEY_OR_TOKEN, &[("TEST_AUTH_TOKEN", "t")]);
        assert_eq!(auth.credential, Credential::Bearer("t".into()));
        assert_eq!(auth.describe(), "TEST_AUTH_TOKEN");
    }

    #[test]
    fn blank_api_key_is_ignored() {
        let auth = detected(
            &KEY_OR_TOKEN,
            &[("TEST_API_KEY", "  "), ("TEST_AUTH_TOKEN", "t")],
        );
        assert_eq!(auth.credential, Credential::Bearer("t".into()));
    }

    #[test]
    fn other_variables_are_not_read() {
        assert!(Auth::detect(&TWO_KEYS, &env(&[("TEST_API_KEY", "k")])).is_err());
    }

    #[test]
    fn earlier_api_key_is_preferred() {
        let auth = detected(&TWO_KEYS, &[("SECOND_KEY", "s"), ("FIRST_KEY", "f")]);
        assert_eq!(api_key_from(&auth), Some(("f", "FIRST_KEY")));
    }

    #[test]
    fn later_api_key_is_accepted() {
        let auth = detected(&TWO_KEYS, &[("SECOND_KEY", "s")]);
        assert_eq!(api_key_from(&auth), Some(("s", "SECOND_KEY")));
    }

    #[test]
    fn missing_credentials_name_the_key_and_the_token() {
        assert_eq!(
            detect_error(&KEY_OR_TOKEN),
            "no Test credentials found: set TEST_API_KEY or TEST_AUTH_TOKEN"
        );
    }

    #[test]
    fn missing_credentials_name_only_the_preferred_key() {
        assert_eq!(
            detect_error(&TWO_KEYS),
            "no Test credentials found: set FIRST_KEY"
        );
    }

    #[tokio::test]
    async fn credential_is_returned_as_is() {
        let auth = detected(&TWO_KEYS, &[("FIRST_KEY", "k")]);
        assert_eq!(
            auth.credential().await.unwrap(),
            Credential::ApiKey("k".into())
        );
    }
}
