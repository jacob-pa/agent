use alloc::boxed::Box;
use alloc::vec::Vec;

use anyhow::Context;
use ui_protocol::Entry;

use crate::platform::store::Store;
use llm::conversation::Message;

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

    // Messages not yet saved go too: they belong to the conversation being dropped.
    pub async fn clear(&mut self) -> anyhow::Result<()> {
        self.store.clear().await?;
        self.messages.clear();
        self.saved = 0;
        Ok(())
    }

    pub fn entries(&self) -> Vec<Entry> {
        crate::transcript::entries(&self.messages)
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
pub fn test_session(messages: Vec<Message>) -> (Session, crate::platform::store::StoreSpy) {
    let store = crate::platform::store::StoreSpy::default();
    let records = messages.iter().map(|m| serde_json::to_vec(m).unwrap());
    store.load.returns.set([Ok(records.collect())]);
    let session = futures_util::FutureExt::now_or_never(Session::load(Box::new(store.clone())))
        .unwrap()
        .unwrap();
    (session, store)
}

#[cfg(test)]
mod tests {
    use ui_protocol::{Block, Role};

    use super::*;
    use crate::platform::store::{MemoryStore, StoreSpy};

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

    #[tokio::test]
    async fn clear_empties_the_store_and_the_session() {
        let (mut session, store) = test_session(vec![message(1)]);
        store.clear.returns.set([Ok(())]);
        store.append.returns.set([Ok(())]);
        session.clear().await.unwrap();
        assert!(session.messages().is_empty());
        assert_eq!(store.clear.arguments.len(), 1);
        session.push(message(2)).await.unwrap();
        assert_eq!(appended(&store), [message(2)]);
    }

    #[tokio::test]
    async fn clear_that_fails_keeps_the_session() {
        let (mut session, store) = test_session(vec![message(1)]);
        store.clear.returns.set([Err(anyhow::anyhow!("read-only"))]);
        assert!(session.clear().await.is_err());
        assert_eq!(session.messages(), [message(1)]);
    }

    #[tokio::test]
    async fn clear_drops_messages_that_failed_to_save() {
        let (mut session, store) = test_session(vec![]);
        store
            .append
            .returns
            .set([Err(anyhow::anyhow!("disk full")), Ok(())]);
        store.clear.returns.set([Ok(())]);
        let _ = session.push(message(1)).await;
        appended(&store);
        session.clear().await.unwrap();
        session.push(message(2)).await.unwrap();
        assert_eq!(appended(&store), [message(2)]);
    }

    #[test]
    fn entries_render_transcript() {
        let (session, _) = test_session(vec![Message::user_text("hi")]);
        assert_eq!(
            session.entries(),
            [Entry {
                from: Default::default(),
                role: Role::User,
                blocks: vec![Block::text("hi")]
            }]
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
