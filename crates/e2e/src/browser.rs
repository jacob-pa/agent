use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::net::{free_port, wait_for_port};

const ENTER_KEY: &str = "\u{E007}";
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Browser {
    socket: Socket,
    context: String,
    next_id: u64,
    process: Child,
    _profile: TempDir,
}

impl Browser {
    pub async fn launch() -> anyhow::Result<Self> {
        let profile = tempfile::tempdir()?;
        let port = free_port()?;
        let process = spawn_firefox(&profile, port)?;
        wait_for_port(port).await?;
        let (socket, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/session")).await?;
        let mut browser = Self {
            socket,
            context: String::new(),
            next_id: 0,
            process,
            _profile: profile,
        };
        browser.start_session().await?;
        Ok(browser)
    }

    pub async fn navigate(&mut self, url: &str) -> anyhow::Result<()> {
        let params = json!({"context": self.context, "url": url, "wait": "complete"});
        self.command("browsingContext.navigate", params).await?;
        Ok(())
    }

    pub async fn evaluate(&mut self, expression: &str) -> anyhow::Result<Value> {
        let params = json!({
            "expression": expression,
            "target": {"context": self.context},
            "awaitPromise": false,
        });
        evaluation_value(self.command("script.evaluate", params).await?)
    }

    pub async fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        let params = json!({"context": self.context, "actions": [key_actions(text)]});
        self.command("input.performActions", params).await?;
        Ok(())
    }

    pub async fn close(mut self) -> anyhow::Result<()> {
        self.command("browser.close", json!({})).await.ok();
        tokio::time::timeout(CLOSE_TIMEOUT, self.process.wait())
            .await
            .context("Firefox did not exit")??;
        Ok(())
    }

    async fn start_session(&mut self) -> anyhow::Result<()> {
        self.command("session.new", json!({"capabilities": {}}))
            .await?;
        let tree = self.command("browsingContext.getTree", json!({})).await?;
        self.context = first_context(&tree)?;
        Ok(())
    }

    async fn command(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.next_id += 1;
        let frame = command_frame(self.next_id, method, params);
        self.socket.send(Message::text(frame.to_string())).await?;
        self.response_to(self.next_id)
            .await
            .with_context(|| format!("BiDi {method}"))
    }

    async fn response_to(&mut self, id: u64) -> anyhow::Result<Value> {
        loop {
            let frame = self.next_frame().await?;
            if let Some(response) = response_for(&frame, id) {
                return response;
            }
        }
    }

    async fn next_frame(&mut self) -> anyhow::Result<Value> {
        loop {
            match self
                .socket
                .next()
                .await
                .context("Firefox closed the connection")??
            {
                Message::Text(text) => return Ok(serde_json::from_str(&text)?),
                Message::Close(_) => bail!("Firefox closed the connection"),
                _ => continue,
            }
        }
    }
}

fn spawn_firefox(profile: &TempDir, port: u16) -> anyhow::Result<Child> {
    Command::new("firefox")
        .args(["--headless", "--no-remote", "--profile"])
        .arg(profile.path())
        .arg("--remote-debugging-port")
        .arg(port.to_string())
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("starting Firefox, which the end-to-end test needs to drive the web page")
}

pub fn command_frame(id: u64, method: &str, params: Value) -> Value {
    json!({"id": id, "method": method, "params": params})
}

pub fn response_for(frame: &Value, id: u64) -> Option<anyhow::Result<Value>> {
    if frame["id"] != id {
        return None;
    }
    Some(match frame["type"].as_str() {
        Some("success") => Ok(frame["result"].clone()),
        _ => Err(anyhow!("{}: {}", frame["error"], frame["message"])),
    })
}

pub fn evaluation_value(result: Value) -> anyhow::Result<Value> {
    if result["type"] != "success" {
        bail!("script failed: {}", result["exceptionDetails"]);
    }
    Ok(result["result"]["value"].clone())
}

pub fn first_context(tree: &Value) -> anyhow::Result<String> {
    tree["contexts"][0]["context"]
        .as_str()
        .map(str::to_owned)
        .context("Firefox has no browsing context")
}

pub fn key_actions(text: &str) -> Value {
    let actions: Vec<Value> = text.chars().map(key_value).flat_map(key_press).collect();
    json!({"type": "key", "id": "keyboard", "actions": actions})
}

fn key_value(character: char) -> String {
    match character {
        '\n' => ENTER_KEY.to_owned(),
        other => other.to_string(),
    }
}

fn key_press(value: String) -> [Value; 2] {
    [
        json!({"type": "keyDown", "value": value}),
        json!({"type": "keyUp", "value": value}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_frames_carry_id_method_and_params() {
        assert_eq!(
            command_frame(3, "x.y", json!({"a": 1})),
            json!({"id": 3, "method": "x.y", "params": {"a": 1}})
        );
    }

    #[test]
    fn frames_for_other_ids_and_events_are_skipped() {
        assert!(response_for(&json!({"type": "success", "id": 2, "result": {}}), 1).is_none());
        assert!(response_for(&json!({"type": "event", "method": "log.entryAdded"}), 1).is_none());
    }

    #[test]
    fn success_yields_the_result() {
        let frame = json!({"type": "success", "id": 1, "result": {"x": 1}});
        assert_eq!(response_for(&frame, 1).unwrap().unwrap(), json!({"x": 1}));
    }

    #[test]
    fn error_yields_the_message() {
        let frame = json!({"type": "error", "id": 1, "error": "no such frame", "message": "gone"});
        let error = response_for(&frame, 1).unwrap().unwrap_err();
        assert!(error.to_string().contains("gone"));
    }

    #[test]
    fn evaluation_unwraps_the_remote_value() {
        let result = json!({"type": "success", "result": {"type": "string", "value": "hi"}});
        assert_eq!(evaluation_value(result).unwrap(), json!("hi"));
    }

    #[test]
    fn evaluation_exception_is_an_error() {
        let result = json!({"type": "exception", "exceptionDetails": {"text": "boom"}});
        assert!(
            evaluation_value(result)
                .unwrap_err()
                .to_string()
                .contains("boom")
        );
    }

    #[test]
    fn first_context_is_taken_from_the_tree() {
        let tree = json!({"contexts": [{"context": "abc"}, {"context": "def"}]});
        assert_eq!(first_context(&tree).unwrap(), "abc");
        assert!(first_context(&json!({"contexts": []})).is_err());
    }

    #[test]
    fn typing_presses_and_releases_each_key() {
        assert_eq!(
            key_actions("a")["actions"],
            json!([{"type": "keyDown", "value": "a"}, {"type": "keyUp", "value": "a"}])
        );
    }

    #[test]
    fn newline_is_typed_as_enter() {
        assert_eq!(key_actions("\n")["actions"][0]["value"], ENTER_KEY);
    }

    #[test]
    fn typing_uses_one_keyboard_source() {
        let actions = key_actions("ab");
        assert_eq!(actions["type"], "key");
        assert_eq!(actions["id"], "keyboard");
        assert_eq!(actions["actions"].as_array().unwrap().len(), 4);
    }
}
