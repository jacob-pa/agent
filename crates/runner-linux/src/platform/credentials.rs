use std::process::Output;
use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;
use runner::ports::credentials::{Credential, Credentials};
use runner::providers::Provider;

#[cfg_attr(test, autospy::autospy)]
pub trait Environment {
    fn var(&self, name: &str) -> Option<String>;
}

#[cfg_attr(test, autospy::autospy)]
#[async_trait]
pub trait AntCli: Send + Sync {
    fn is_installed(&self) -> bool;
    async fn access_token(&self) -> anyhow::Result<String>;
}

pub struct ProcessEnvironment;

impl Environment for ProcessEnvironment {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

pub struct InstalledAntCli;

#[async_trait]
impl AntCli for InstalledAntCli {
    fn is_installed(&self) -> bool {
        std::process::Command::new("ant")
            .arg("--version")
            .output()
            .is_ok()
    }

    async fn access_token(&self) -> anyhow::Result<String> {
        let output = tokio::process::Command::new("ant")
            .args(["auth", "print-credentials", "--access-token"])
            .output()
            .await
            .context("running `ant auth print-credentials`")?;
        token_from_output(output)
    }
}

fn token_from_output(output: Output) -> anyhow::Result<String> {
    if !output.status.success() {
        bail!(
            "`ant auth print-credentials` failed (try `ant auth login`): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    non_empty_token(String::from_utf8(output.stdout)?.trim())
}

fn non_empty_token(token: &str) -> anyhow::Result<String> {
    if token.is_empty() {
        bail!("`ant auth print-credentials` printed no token (try `ant auth login`)");
    }
    Ok(token.to_owned())
}

const ANTHROPIC_KEYS: [&str; 1] = ["ANTHROPIC_API_KEY"];
const OPENAI_KEYS: [&str; 1] = ["OPENAI_API_KEY"];
const GEMINI_KEYS: [&str; 2] = ["GEMINI_API_KEY", "GOOGLE_API_KEY"];
const ANTHROPIC_TOKEN: &str = "ANTHROPIC_AUTH_TOKEN";

#[derive(Clone)]
pub enum Auth {
    Static {
        credential: Credential,
        source: &'static str,
    },
    AntCli(Arc<dyn AntCli>),
}

impl Auth {
    pub fn detect(
        provider: Provider,
        env: &impl Environment,
        ant: Arc<dyn AntCli>,
    ) -> anyhow::Result<Self> {
        match provider {
            Provider::Anthropic => detect_anthropic(env, ant),
            Provider::OpenAi => api_key(env, &OPENAI_KEYS)
                .context("no OpenAI credentials found: set OPENAI_API_KEY"),
            Provider::Gemini => api_key(env, &GEMINI_KEYS)
                .context("no Gemini credentials found: set GEMINI_API_KEY"),
        }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Auth::Static { source, .. } => source,
            Auth::AntCli(_) => "ant CLI sign-in",
        }
    }
}

#[async_trait]
impl Credentials for Auth {
    async fn credential(&self) -> anyhow::Result<Credential> {
        Ok(match self {
            Auth::Static { credential, .. } => credential.clone(),
            Auth::AntCli(ant) => Credential::Bearer(ant.access_token().await?),
        })
    }
}

fn detect_anthropic(env: &impl Environment, ant: Arc<dyn AntCli>) -> anyhow::Result<Auth> {
    if let Some(auth) = api_key(env, &ANTHROPIC_KEYS) {
        return Ok(auth);
    }
    if let Some(token) = non_empty_var(env, ANTHROPIC_TOKEN) {
        return Ok(Auth::Static {
            credential: Credential::Bearer(token),
            source: ANTHROPIC_TOKEN,
        });
    }
    if ant.is_installed() {
        return Ok(Auth::AntCli(ant));
    }
    bail!("no Claude API credentials found: run `ant auth login`, or set ANTHROPIC_API_KEY")
}

fn api_key(env: &impl Environment, names: &[&'static str]) -> Option<Auth> {
    names.iter().find_map(|&name| {
        non_empty_var(env, name).map(|key| Auth::Static {
            credential: Credential::ApiKey(key),
            source: name,
        })
    })
}

fn non_empty_var(env: &impl Environment, name: &str) -> Option<String> {
    env.var(name).filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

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

    fn ant_installed(installed: bool) -> Arc<AntCliSpy> {
        let ant = AntCliSpy::default();
        ant.is_installed.returns.set([installed]);
        Arc::new(ant)
    }

    fn no_ant() -> Arc<AntCliSpy> {
        Arc::new(AntCliSpy::default())
    }

    fn exit_output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    fn detected(provider: Provider, vars: &[(&str, &str)]) -> Auth {
        Auth::detect(provider, &env(vars), no_ant()).unwrap()
    }

    fn api_key_from(auth: &Auth) -> Option<(&str, &'static str)> {
        match auth {
            Auth::Static {
                credential: Credential::ApiKey(key),
                source,
            } => Some((key.as_str(), *source)),
            _ => None,
        }
    }

    #[test]
    fn anthropic_api_key_wins() {
        let auth = detected(
            Provider::Anthropic,
            &[("ANTHROPIC_API_KEY", "k"), ("ANTHROPIC_AUTH_TOKEN", "t")],
        );
        assert_eq!(api_key_from(&auth), Some(("k", "ANTHROPIC_API_KEY")));
    }

    #[test]
    fn anthropic_auth_token_used_without_api_key() {
        let auth = detected(Provider::Anthropic, &[("ANTHROPIC_AUTH_TOKEN", "t")]);
        assert!(matches!(
            auth,
            Auth::Static { credential: Credential::Bearer(token), source: "ANTHROPIC_AUTH_TOKEN" } if token == "t"
        ));
    }

    #[test]
    fn blank_api_key_is_ignored() {
        let auth = detected(
            Provider::Anthropic,
            &[("ANTHROPIC_API_KEY", "  "), ("ANTHROPIC_AUTH_TOKEN", "t")],
        );
        assert!(matches!(
            auth,
            Auth::Static {
                credential: Credential::Bearer(_),
                ..
            }
        ));
    }

    #[test]
    fn anthropic_falls_back_to_ant_cli() {
        let auth = Auth::detect(Provider::Anthropic, &env(&[]), ant_installed(true));
        assert!(matches!(auth.unwrap(), Auth::AntCli(_)));
    }

    #[test]
    fn anthropic_errors_without_any_credentials() {
        let error = Auth::detect(Provider::Anthropic, &env(&[]), ant_installed(false))
            .err()
            .unwrap();
        assert!(error.to_string().contains("ant auth login"));
    }

    #[test]
    fn openai_uses_its_api_key() {
        let auth = detected(
            Provider::OpenAi,
            &[("ANTHROPIC_API_KEY", "a"), ("OPENAI_API_KEY", "o")],
        );
        assert_eq!(api_key_from(&auth), Some(("o", "OPENAI_API_KEY")));
    }

    #[test]
    fn openai_without_a_key_is_an_error() {
        let error = Auth::detect(Provider::OpenAi, &env(&[]), no_ant())
            .err()
            .unwrap();
        assert!(error.to_string().contains("OPENAI_API_KEY"));
    }

    #[test]
    fn gemini_prefers_gemini_api_key() {
        let auth = detected(
            Provider::Gemini,
            &[("GOOGLE_API_KEY", "g"), ("GEMINI_API_KEY", "m")],
        );
        assert_eq!(api_key_from(&auth), Some(("m", "GEMINI_API_KEY")));
    }

    #[test]
    fn gemini_accepts_google_api_key() {
        let auth = detected(Provider::Gemini, &[("GOOGLE_API_KEY", "g")]);
        assert_eq!(api_key_from(&auth), Some(("g", "GOOGLE_API_KEY")));
    }

    #[test]
    fn gemini_without_a_key_is_an_error() {
        let error = Auth::detect(Provider::Gemini, &env(&[]), no_ant())
            .err()
            .unwrap();
        assert!(error.to_string().contains("GEMINI_API_KEY"));
    }

    #[test]
    fn describes_each_source() {
        assert_eq!(
            detected(Provider::OpenAi, &[("OPENAI_API_KEY", "o")]).describe(),
            "OPENAI_API_KEY"
        );
        assert_eq!(Auth::AntCli(no_ant()).describe(), "ant CLI sign-in");
    }

    #[tokio::test]
    async fn static_credential_is_returned_as_is() {
        let auth = detected(Provider::Gemini, &[("GEMINI_API_KEY", "k")]);
        assert_eq!(
            auth.credential().await.unwrap(),
            Credential::ApiKey("k".into())
        );
    }

    #[tokio::test]
    async fn ant_cli_credential_fetches_fresh_token_each_time() {
        let ant = AntCliSpy::default();
        ant.access_token
            .returns
            .set([Ok("one".into()), Ok("two".into())]);
        let auth = Auth::AntCli(Arc::new(ant.clone()));
        assert_eq!(
            auth.credential().await.unwrap(),
            Credential::Bearer("one".into())
        );
        assert_eq!(
            auth.credential().await.unwrap(),
            Credential::Bearer("two".into())
        );
    }

    #[tokio::test]
    async fn ant_cli_credential_propagates_failure() {
        let ant = AntCliSpy::default();
        ant.access_token
            .returns
            .set([Err(anyhow::anyhow!("signed out"))]);
        assert!(Auth::AntCli(Arc::new(ant)).credential().await.is_err());
    }

    #[test]
    fn token_is_trimmed_stdout() {
        assert_eq!(
            token_from_output(exit_output(0, " tok\n", "")).unwrap(),
            "tok"
        );
    }

    #[test]
    fn empty_token_is_an_error() {
        let error = token_from_output(exit_output(0, " \n", "")).unwrap_err();
        assert!(error.to_string().contains("ant auth login"));
    }

    #[test]
    fn failed_command_reports_stderr() {
        let error = token_from_output(exit_output(1, "", " expired \n")).unwrap_err();
        assert!(error.to_string().ends_with(": expired"));
    }

    #[test]
    fn non_utf8_token_is_an_error() {
        let mut output = exit_output(0, "", "");
        output.stdout = vec![0xff];
        assert!(token_from_output(output).is_err());
    }
}
