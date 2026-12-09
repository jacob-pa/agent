use std::process::Output;
use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;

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

#[derive(Clone)]
pub enum Auth {
    ApiKey(String),
    Bearer(String),
    AntCli(Arc<dyn AntCli>),
}

impl Auth {
    pub fn detect(env: &impl Environment, ant: Arc<dyn AntCli>) -> anyhow::Result<Self> {
        if let Some(key) = non_empty_var(env, "ANTHROPIC_API_KEY") {
            return Ok(Auth::ApiKey(key));
        }
        if let Some(token) = non_empty_var(env, "ANTHROPIC_AUTH_TOKEN") {
            return Ok(Auth::Bearer(token));
        }
        if ant.is_installed() {
            return Ok(Auth::AntCli(ant));
        }
        bail!("no Claude API credentials found: run `ant auth login`, or set ANTHROPIC_API_KEY")
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Auth::ApiKey(_) => "ANTHROPIC_API_KEY",
            Auth::Bearer(_) => "ANTHROPIC_AUTH_TOKEN",
            Auth::AntCli(_) => "ant CLI sign-in",
        }
    }

    pub async fn header(&self) -> anyhow::Result<AuthHeader> {
        Ok(match self {
            Auth::ApiKey(key) => AuthHeader::ApiKey(key.clone()),
            Auth::Bearer(token) => AuthHeader::Bearer(token.clone()),
            Auth::AntCli(ant) => AuthHeader::Bearer(ant.access_token().await?),
        })
    }
}

fn non_empty_var(env: &impl Environment, name: &str) -> Option<String> {
    env.var(name).filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn env_with(api_key: Option<&str>, auth_token: Option<&str>) -> EnvironmentSpy {
        let env = EnvironmentSpy::default();
        let api_key = api_key.map(str::to_owned);
        let auth_token = auth_token.map(str::to_owned);
        env.var.returns.set_fn(move |name| match name.as_str() {
            "ANTHROPIC_API_KEY" => api_key.clone(),
            "ANTHROPIC_AUTH_TOKEN" => auth_token.clone(),
            _ => None,
        });
        env
    }

    fn ant_installed(installed: bool) -> AntCliSpy {
        let ant = AntCliSpy::default();
        ant.is_installed.returns.set([installed]);
        ant
    }

    fn exit_output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn api_key_wins() {
        let auth = Auth::detect(
            &env_with(Some("k"), Some("t")),
            Arc::new(AntCliSpy::default()),
        );
        assert!(matches!(auth.unwrap(), Auth::ApiKey(key) if key == "k"));
    }

    #[test]
    fn auth_token_used_without_api_key() {
        let auth = Auth::detect(&env_with(None, Some("t")), Arc::new(AntCliSpy::default()));
        assert!(matches!(auth.unwrap(), Auth::Bearer(token) if token == "t"));
    }

    #[test]
    fn blank_api_key_is_ignored() {
        let auth = Auth::detect(
            &env_with(Some("  "), Some("t")),
            Arc::new(AntCliSpy::default()),
        );
        assert!(matches!(auth.unwrap(), Auth::Bearer(_)));
    }

    #[test]
    fn falls_back_to_ant_cli() {
        let auth = Auth::detect(&env_with(None, None), Arc::new(ant_installed(true)));
        assert!(matches!(auth.unwrap(), Auth::AntCli(_)));
    }

    #[test]
    fn errors_without_any_credentials() {
        let error = Auth::detect(&env_with(None, None), Arc::new(ant_installed(false)))
            .err()
            .unwrap();
        assert!(error.to_string().contains("ant auth login"));
    }

    #[test]
    fn describes_each_source() {
        assert_eq!(Auth::ApiKey("k".into()).describe(), "ANTHROPIC_API_KEY");
        assert_eq!(Auth::Bearer("t".into()).describe(), "ANTHROPIC_AUTH_TOKEN");
        assert_eq!(
            Auth::AntCli(Arc::new(AntCliSpy::default())).describe(),
            "ant CLI sign-in"
        );
    }

    #[tokio::test]
    async fn api_key_header() {
        let header = Auth::ApiKey("k".into()).header().await.unwrap();
        assert_eq!(header, AuthHeader::ApiKey("k".into()));
    }

    #[tokio::test]
    async fn bearer_header() {
        let header = Auth::Bearer("t".into()).header().await.unwrap();
        assert_eq!(header, AuthHeader::Bearer("t".into()));
    }

    #[tokio::test]
    async fn ant_cli_header_fetches_fresh_token_each_time() {
        let ant = AntCliSpy::default();
        ant.access_token
            .returns
            .set([Ok("one".into()), Ok("two".into())]);
        let auth = Auth::AntCli(Arc::new(ant.clone()));
        assert_eq!(
            auth.header().await.unwrap(),
            AuthHeader::Bearer("one".into())
        );
        assert_eq!(
            auth.header().await.unwrap(),
            AuthHeader::Bearer("two".into())
        );
    }

    #[tokio::test]
    async fn ant_cli_header_propagates_failure() {
        let ant = AntCliSpy::default();
        ant.access_token
            .returns
            .set([Err(anyhow::anyhow!("signed out"))]);
        assert!(Auth::AntCli(Arc::new(ant)).header().await.is_err());
    }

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
