use alloc::boxed::Box;
use alloc::vec::Vec;

use anyhow::Context;
use protocol::Entry;

use crate::conversation::Message;
use crate::transcript;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Store: crate::MaybeSend {
    async fn load(&mut self) -> anyhow::Result<Vec<Vec<u8>>>;
    async fn append(&mut self, record: &[u8]) -> anyhow::Result<()>;
}

pub struct Session {
    store: Box<dyn Store>,
    messages: Vec<Message>,
    saved: usize,
}

impl Session {
    pub async fn load(mut store: Box<dyn Store>) -> anyhow::Result<Self> {
        let messages = parse_records(store.load().await?)?;
        let saved = messages.len();
        Ok(Self {
            store,
            messages,
            saved,
        })
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub async fn push(&mut self, message: Message) -> anyhow::Result<()> {
        self.messages.push(message);
        self.save_unsaved().await
    }

    pub async fn push_or_undo(&mut self, message: Message) -> anyhow::Result<()> {
        let pushed = self.push(message).await;
        if pushed.is_err() {
            self.messages.pop();
        }
        pushed
    }

    pub fn display(&self) -> Vec<Entry> {
        transcript::entries(&self.messages)
    }

    // Retrying earlier failures first keeps the stored log in the same order as the session.
    async fn save_unsaved(&mut self) -> anyhow::Result<()> {
        while self.saved < self.messages.len() {
            let record = serde_json::to_vec(&self.messages[self.saved])?;
            self.store.append(&record).await?;
            self.saved += 1;
        }
        Ok(())
    }
}

// Keeps the session in RAM only, for devices whose persistent storage is not decided yet. The
// session is lost on restart.
#[derive(Default)]
pub struct MemoryStore {
    records: Vec<Vec<u8>>,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Store for MemoryStore {
    async fn load(&mut self) -> anyhow::Result<Vec<Vec<u8>>> {
        Ok(self.records.clone())
    }

    async fn append(&mut self, record: &[u8]) -> anyhow::Result<()> {
        self.records.push(record.to_vec());
        Ok(())
    }
}

fn parse_records(records: Vec<Vec<u8>>) -> anyhow::Result<Vec<Message>> {
    records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            serde_json::from_slice(record).with_context(|| alloc::format!("parsing record {index}"))
        })
        .collect()
}

#[cfg(test)]
pub fn test_session(messages: Vec<Message>) -> (Session, StoreSpy) {
    let store = StoreSpy::default();
    let records = messages.iter().map(|m| serde_json::to_vec(m).unwrap());
    store.load.returns.set([Ok(records.collect())]);
    let session = futures_util::FutureExt::now_or_never(Session::load(Box::new(store.clone())))
        .unwrap()
        .unwrap();
    (session, store)
}

#[cfg(test)]
mod tests {
    use protocol::{Block, Role};

    use super::*;

    fn message(number: u32) -> Message {
        Message::user_text(alloc::format!("{number}"))
    }

    fn appended(store: &StoreSpy) -> Vec<Message> {
        store
            .append
            .arguments
            .take()
            .iter()
            .map(|record| serde_json::from_slice(record).unwrap())
            .collect()
    }

    #[test]
    fn load_takes_messages_from_store() {
        let (session, _) = test_session(vec![Message::user_text("hi")]);
        assert_eq!(session.messages(), [Message::user_text("hi")]);
    }

    #[tokio::test]
    async fn load_propagates_store_error() {
        let store = StoreSpy::default();
        store.load.returns.set([Err(anyhow::anyhow!("corrupt"))]);
        assert!(Session::load(Box::new(store)).await.is_err());
    }

    #[tokio::test]
    async fn load_reports_unparsable_record() {
        let store = StoreSpy::default();
        store.load.returns.set([Ok(vec![
            serde_json::to_vec(&message(1)).unwrap(),
            b"{".to_vec(),
        ])]);
        let error = Session::load(Box::new(store)).await.err().unwrap();
        assert_eq!(error.to_string(), "parsing record 1");
    }

    #[tokio::test]
    async fn push_appends_only_the_new_message() {
        let (mut session, store) = test_session(vec![message(1)]);
        store.append.returns.set([Ok(())]);
        session.push(message(2)).await.unwrap();
        assert_eq!(session.messages(), [message(1), message(2)]);
        assert_eq!(appended(&store), [message(2)]);
    }

    #[tokio::test]
    async fn push_reports_save_failure_but_keeps_message() {
        let (mut session, store) = test_session(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        assert!(session.push(message(1)).await.is_err());
        assert_eq!(session.messages().len(), 1);
    }

    #[tokio::test]
    async fn next_push_saves_a_message_that_failed_to_save() {
        let (mut session, store) = test_session(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full")), Ok(()), Ok(())]);
        let _ = session.push(message(1)).await;
        appended(&store);
        session.push(message(2)).await.unwrap();
        assert_eq!(appended(&store), [message(1), message(2)]);
    }

    #[tokio::test]
    async fn push_or_undo_keeps_saved_message() {
        let (mut session, store) = test_session(vec![]);
        store.append.returns.set([Ok(())]);
        session.push_or_undo(message(1)).await.unwrap();
        assert_eq!(session.messages(), [message(1)]);
    }

    #[tokio::test]
    async fn push_or_undo_drops_unsaved_message() {
        let (mut session, store) = test_session(vec![message(1)]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full"))]);
        assert!(session.push_or_undo(message(2)).await.is_err());
        assert_eq!(session.messages(), [message(1)]);
    }

    #[test]
    fn display_renders_transcript() {
        let (session, _) = test_session(vec![Message::user_text("hi")]);
        assert_eq!(
            session.display(),
            [Entry {
                role: Role::User,
                blocks: vec![Block::text("hi")]
            }]
        );
    }

    #[tokio::test]
    async fn memory_store_loads_what_was_appended() {
        let mut store = MemoryStore::default();
        store.append(b"one").await.unwrap();
        store.append(b"two").await.unwrap();
        assert_eq!(
            store.load().await.unwrap(),
            [b"one".to_vec(), b"two".to_vec()]
        );
    }

    #[tokio::test]
    async fn session_on_memory_store_round_trips() {
        let mut session = Session::load(Box::new(MemoryStore::default()))
            .await
            .unwrap();
        session.push(Message::user_text("hi")).await.unwrap();
        assert_eq!(session.messages().len(), 1);
    }
}
