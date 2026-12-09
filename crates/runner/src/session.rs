use std::path::{Path, PathBuf};

use anyhow::Context;
use protocol::Entry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::transcript;

#[cfg_attr(test, autospy::autospy)]
pub trait Store: Send {
    fn load(&self) -> anyhow::Result<Vec<Value>>;
    fn save(&self, messages: &[Value]) -> anyhow::Result<()>;
}

pub struct Session {
    store: Box<dyn Store>,
    messages: Vec<Value>,
}

impl Session {
    pub fn load(store: Box<dyn Store>) -> anyhow::Result<Self> {
        let messages = store.load()?;
        Ok(Self { store, messages })
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    pub fn push(&mut self, message: Value) -> anyhow::Result<()> {
        self.messages.push(message);
        self.store.save(&self.messages)
    }

    pub fn push_or_undo(&mut self, message: Value) -> anyhow::Result<()> {
        self.push(message).inspect_err(|_| {
            self.messages.pop();
        })
    }

    pub fn display(&self) -> Vec<Entry> {
        transcript::entries(&self.messages)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct OnDisk {
    messages: Vec<Value>,
}

pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
        }
    }

    fn read(&self) -> anyhow::Result<Vec<Value>> {
        let text = std::fs::read_to_string(&self.path)
            .with_context(|| format!("reading {}", self.path.display()))?;
        let on_disk: OnDisk = serde_json::from_str(&text)
            .with_context(|| format!("parsing {}", self.path.display()))?;
        Ok(on_disk.messages)
    }

    fn write_atomically(&self, data: &[u8]) -> anyhow::Result<()> {
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, data)
            .with_context(|| format!("writing {}", temporary.display()))?;
        std::fs::rename(&temporary, &self.path)
            .with_context(|| format!("renaming to {}", self.path.display()))
    }
}

impl Store for FileStore {
    fn load(&self) -> anyhow::Result<Vec<Value>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        self.read()
    }

    fn save(&self, messages: &[Value]) -> anyhow::Result<()> {
        let data = serde_json::to_vec_pretty(&OnDisk {
            messages: messages.to_vec(),
        })?;
        self.write_atomically(&data)
    }
}

#[cfg(test)]
pub fn test_session(messages: Vec<Value>) -> (Session, StoreSpy) {
    let store = StoreSpy::default();
    store.load.returns.set([Ok(messages)]);
    let session = Session::load(Box::new(store.clone())).unwrap();
    (session, store)
}

#[cfg(test)]
mod tests {
    use protocol::{Block, Role};
    use serde_json::json;

    use super::*;

    #[test]
    fn load_takes_messages_from_store() {
        let (session, _) = test_session(vec![json!({"role": "user", "content": "hi"})]);
        assert_eq!(
            session.messages(),
            [json!({"role": "user", "content": "hi"})]
        );
    }

    #[test]
    fn load_propagates_store_error() {
        let store = StoreSpy::default();
        store.load.returns.set([Err(anyhow::anyhow!("corrupt"))]);
        assert!(Session::load(Box::new(store)).is_err());
    }

    #[test]
    fn push_appends_and_saves_everything() {
        let (mut session, store) = test_session(vec![json!(1)]);
        store.save.returns.set([Ok(())]);
        session.push(json!(2)).unwrap();
        assert_eq!(session.messages(), [json!(1), json!(2)]);
        assert_eq!(store.save.arguments, [vec![json!(1), json!(2)]]);
    }

    #[test]
    fn push_reports_save_failure_but_keeps_message() {
        let (mut session, store) = test_session(vec![]);
        store.save.returns.set([Err(anyhow::anyhow!("disk full"))]);
        assert!(session.push(json!(1)).is_err());
        assert_eq!(session.messages().len(), 1);
    }

    #[test]
    fn push_or_undo_keeps_saved_message() {
        let (mut session, store) = test_session(vec![]);
        store.save.returns.set([Ok(())]);
        session.push_or_undo(json!(1)).unwrap();
        assert_eq!(session.messages(), [json!(1)]);
    }

    #[test]
    fn push_or_undo_drops_unsaved_message() {
        let (mut session, store) = test_session(vec![json!(1)]);
        store.save.returns.set([Err(anyhow::anyhow!("disk full"))]);
        assert!(session.push_or_undo(json!(2)).is_err());
        assert_eq!(session.messages(), [json!(1)]);
    }

    #[test]
    fn display_renders_transcript() {
        let (session, _) = test_session(vec![json!({"role": "user", "content": "hi"})]);
        assert_eq!(
            session.display(),
            [Entry {
                role: Role::User,
                blocks: vec![Block::text("hi")]
            }]
        );
    }

    #[test]
    fn file_store_missing_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            FileStore::new(&dir.path().join("s.json"))
                .load()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn file_store_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(&dir.path().join("s.json"));
        store
            .save(&[json!({"role": "user", "content": "hi"})])
            .unwrap();
        assert_eq!(
            store.load().unwrap(),
            [json!({"role": "user", "content": "hi"})]
        );
    }

    #[test]
    fn file_store_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        FileStore::new(&dir.path().join("s.json"))
            .save(&[])
            .unwrap();
        assert!(!dir.path().join("s.json.tmp").exists());
    }

    #[test]
    fn file_store_writes_messages_object() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        FileStore::new(&path).save(&[json!(1)]).unwrap();
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(on_disk, json!({"messages": [1]}));
    }

    #[test]
    fn file_store_reports_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        std::fs::write(&path, "{").unwrap();
        let error = FileStore::new(&path).load().unwrap_err();
        assert!(error.to_string().starts_with("parsing"));
    }

    #[test]
    fn file_store_reports_unwritable_directory() {
        let store = FileStore::new(Path::new("/nonexistent/dir/s.json"));
        assert!(
            store
                .save(&[])
                .unwrap_err()
                .to_string()
                .starts_with("writing")
        );
    }
}
