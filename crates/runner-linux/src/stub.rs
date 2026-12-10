use std::path::{Path, PathBuf};

use anyhow::Context;
use async_trait::async_trait;
use llm::model::Model;
use llm::stub::{Call, Recorder, Reply, StubModel};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StubConfig {
    pub script: PathBuf,
    pub record: PathBuf,
}

pub fn model(config: &StubConfig) -> anyhow::Result<Box<dyn Model>> {
    let script = read_script(&config.script)?;
    tracing::warn!(script = %config.script.display(), "replying from a script, not a model");
    let recorder = FileRecorder {
        path: config.record.clone(),
    };
    Ok(Box::new(StubModel::new(script, Box::new(recorder))))
}

fn read_script(path: &Path) -> anyhow::Result<Vec<Reply>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading stub script {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing stub script {}", path.display()))
}

struct FileRecorder {
    path: PathBuf,
}

#[async_trait]
impl Recorder for FileRecorder {
    async fn record(&self, call: &Call) -> anyhow::Result<()> {
        let line = format!("{}\n", serde_json::to_string(call)?);
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await
            .with_context(|| format!("opening stub record {}", self.path.display()))?;
        file.write_all(line.as_bytes()).await?;
        Ok(file.flush().await?)
    }
}

#[cfg(test)]
mod tests {
    use llm::conversation::{Content, Message};
    use llm::model::{EventSink, StreamEvent};

    use super::*;
    use crate::log_capture::Logs;

    struct Ignore;

    #[async_trait]
    impl EventSink for Ignore {
        async fn emit(&self, _event: StreamEvent) {}
    }

    fn config_in(folder: &Path, script: &str) -> StubConfig {
        let config = StubConfig {
            script: folder.join("script.json"),
            record: folder.join("record.jsonl"),
        };
        std::fs::write(&config.script, script).unwrap();
        config
    }

    fn recorded(config: &StubConfig) -> Vec<Call> {
        std::fs::read_to_string(&config.record)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn ask(model: &dyn Model, text: &str) -> anyhow::Result<Vec<Content>> {
        let response = model
            .stream(&[Message::user_text(text)], &[], &Ignore)
            .await?;
        Ok(response.content)
    }

    #[tokio::test]
    async fn replies_from_the_script_file() {
        let folder = tempfile::tempdir().unwrap();
        let config = config_in(
            folder.path(),
            r#"[{"content": [{"type": "text", "text": "hello"}]}]"#,
        );
        let model = model(&config).unwrap();
        assert_eq!(
            ask(model.as_ref(), "hi").await.unwrap(),
            [Content::text("hello")]
        );
    }

    #[tokio::test]
    async fn appends_each_call_to_the_record_file() {
        let folder = tempfile::tempdir().unwrap();
        let config = config_in(
            folder.path(),
            r#"[{"content": [{"type": "text", "text": "hello"}]}]"#,
        );
        let model = model(&config).unwrap();
        ask(model.as_ref(), "one").await.unwrap();
        ask(model.as_ref(), "two").await.unwrap_err();
        let calls = recorded(&config);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].messages, [Message::user_text("one")]);
        assert_eq!(
            calls[0].reply,
            Some(Reply {
                content: vec![Content::text("hello")]
            })
        );
        assert_eq!(calls[1].messages, [Message::user_text("two")]);
        assert_eq!(calls[1].reply, None);
    }

    #[tokio::test]
    async fn an_unwritable_record_fails_the_call() {
        let folder = tempfile::tempdir().unwrap();
        let config = StubConfig {
            record: folder.path().to_owned(),
            ..config_in(folder.path(), "[]")
        };
        let error = ask(model(&config).unwrap().as_ref(), "hi")
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("opening stub record "));
    }

    #[test]
    fn using_the_stub_is_logged() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        model(&config_in(folder.path(), "[]")).unwrap();
        assert!(logs.text().contains("replying from a script, not a model"));
    }

    #[test]
    fn a_missing_script_is_an_error() {
        let config = StubConfig {
            script: "/no/such/script.json".into(),
            record: "/unused".into(),
        };
        let error = model(&config).err().unwrap();
        assert_eq!(
            error.to_string(),
            "reading stub script /no/such/script.json"
        );
    }

    #[test]
    fn a_malformed_script_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let error = model(&config_in(folder.path(), "{")).err().unwrap();
        assert!(error.to_string().starts_with("parsing stub script "));
    }
}
