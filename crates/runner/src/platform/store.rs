use alloc::boxed::Box;
use alloc::vec::Vec;

#[cfg_attr(test, autospy::autospy)]
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Store: crate::MaybeSend {
    async fn load(&mut self) -> anyhow::Result<Vec<Vec<u8>>>;
    async fn append(&mut self, record: &[u8]) -> anyhow::Result<()>;
    async fn clear(&mut self) -> anyhow::Result<()>;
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

    async fn clear(&mut self) -> anyhow::Result<()> {
        self.records.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    async fn a_cleared_memory_store_loads_nothing() {
        let mut store = MemoryStore::default();
        store.append(b"one").await.unwrap();
        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_empty());
    }
}
