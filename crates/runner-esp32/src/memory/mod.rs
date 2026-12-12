//! The agent's memory in a flash partition, as a wear-levelled map from `sequential-storage`.

#[cfg(test)]
pub(crate) mod ram_flash;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::anyhow;
use async_trait::async_trait;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_storage_async::nor_flash::MultiwriteNorFlash;
use runner::platform::memory::{Entry, Key, Limits, MAX_KEY_BYTES, Memory};
use sequential_storage::Error;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

pub const MAX_KEYS: usize = 64;
pub const MAX_VALUE_BYTES: usize = 1024;
// A stored key carries a two-byte length, and the map reads whole four-byte words.
const BUFFER_BYTES: usize = (2 + MAX_KEY_BYTES + MAX_VALUE_BYTES).next_multiple_of(4);

type Map<F> = MapStorage<String, F, Cache<Uncached, Uncached, Uncached, String>>;

pub struct FlashMemory<F: MultiwriteNorFlash> {
    map: Mutex<NoopRawMutex, Map<F>>,
}

#[async_trait(?Send)]
impl<F: MultiwriteNorFlash> Memory for FlashMemory<F> {
    fn limits(&self) -> Limits {
        Limits {
            max_keys: Some(MAX_KEYS),
            max_value_bytes: MAX_VALUE_BYTES,
        }
    }

    async fn get(&self, key: &Key) -> anyhow::Result<Option<String>> {
        let mut map = self.map.lock().await;
        let mut buffer = buffer();
        map.fetch_item::<String>(&mut buffer, &key.as_str().into())
            .await
            .map_err(failed)
    }

    async fn set(&self, key: &Key, value: &str) -> anyhow::Result<()> {
        let mut map = self.map.lock().await;
        let mut buffer = buffer();
        map.store_item(&mut buffer, &key.as_str().into(), &value.as_bytes())
            .await
            .map_err(failed)
    }

    async fn delete(&self, key: &Key) -> anyhow::Result<bool> {
        let mut map = self.map.lock().await;
        let mut buffer = buffer();
        let key = key.as_str().into();
        let stored = map.fetch_item::<&[u8]>(&mut buffer, &key).await;
        if stored.map_err(failed)?.is_none() {
            return Ok(false);
        }
        map.remove_item(&mut buffer, &key).await.map_err(failed)?;
        Ok(true)
    }

    async fn entries(&self) -> anyhow::Result<Vec<Entry>> {
        let mut map = self.map.lock().await;
        let sizes = sizes(&mut map).await.map_err(failed)?;
        Ok(sizes
            .into_iter()
            .map(|(key, bytes)| Entry { key, bytes })
            .collect())
    }
}

impl<F: MultiwriteNorFlash> FlashMemory<F> {
    pub fn new(flash: F) -> anyhow::Result<Self> {
        let end = u32::try_from(flash.capacity())?;
        let config = MapConfig::try_new(0..end)
            .map_err(|error| anyhow!("the memory partition does not suit a map: {error:?}"))?;
        Ok(Self {
            map: Mutex::new(MapStorage::new(flash, config, Cache::new_uncached())),
        })
    }

    // Flash that held something else, such as an older firmware image, cannot be read as a map
    // and would make every memory tool fail, so it is wiped. Returns whether it was.
    pub async fn erase_if_corrupted(&self) -> anyhow::Result<bool> {
        let mut map = self.map.lock().await;
        match sizes(&mut map).await {
            Err(Error::Corrupted { .. }) => map.erase_all().await.map_err(failed).map(|()| true),
            listed => listed.map_err(failed).map(|_| false),
        }
    }
}

// A key that was stored more than once is listed once per copy, the newest last.
async fn sizes<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
) -> Result<BTreeMap<String, usize>, Error<F::Error>> {
    let mut buffer = buffer();
    let mut items = map.fetch_all_items(&mut buffer).await?;
    let mut sizes = BTreeMap::new();
    while let Some((key, value)) = items.next::<&[u8]>(&mut buffer).await? {
        sizes.insert(key, value.len());
    }
    Ok(sizes)
}

fn buffer() -> Vec<u8> {
    vec![0; BUFFER_BYTES]
}

fn failed<E: core::fmt::Debug>(error: Error<E>) -> anyhow::Error {
    match error {
        Error::FullStorage => anyhow!("the memory's flash is full; delete a note first"),
        error => anyhow!("the memory's flash failed: {error:?}"),
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::ToString;

    use super::ram_flash::RamFlash;
    use super::*;

    const PAGES: usize = 48;

    fn memory() -> (FlashMemory<RamFlash>, RamFlash) {
        let flash = RamFlash::new(PAGES);
        (FlashMemory::new(flash.clone()).unwrap(), flash)
    }

    fn key(text: &str) -> Key {
        Key::parse(text).unwrap()
    }

    async fn listed(memory: &FlashMemory<RamFlash>) -> Vec<(String, usize)> {
        let entries = memory.entries().await.unwrap();
        entries
            .into_iter()
            .map(|entry| (entry.key, entry.bytes))
            .collect()
    }

    #[test]
    fn holds_64_notes_of_1024_bytes() {
        let (memory, _) = memory();
        assert_eq!(
            memory.limits(),
            Limits {
                max_keys: Some(64),
                max_value_bytes: 1024
            }
        );
    }

    #[test]
    fn a_partition_of_one_page_is_refused() {
        let error = FlashMemory::new(RamFlash::new(1)).err().unwrap();
        assert_eq!(
            error.to_string(),
            "the memory partition does not suit a map: RangeTooSmall"
        );
    }

    #[test]
    fn a_partition_too_large_to_address_is_refused() {
        let flash = RamFlash::with_capacity(usize::MAX);
        assert!(FlashMemory::new(flash).is_err());
    }

    #[tokio::test]
    async fn a_saved_note_is_read_back() {
        let (memory, _) = memory();
        memory.set(&key("net/ap"), "channel 6").await.unwrap();
        let value = memory.get(&key("net/ap")).await.unwrap();
        assert_eq!(value.as_deref(), Some("channel 6"));
    }

    #[tokio::test]
    async fn a_missing_note_is_none() {
        let (memory, _) = memory();
        assert_eq!(memory.get(&key("a")).await.unwrap(), None);
    }

    #[tokio::test]
    async fn saving_replaces_the_note_and_lists_it_once() {
        let (memory, _) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        memory.set(&key("a"), "three").await.unwrap();
        assert_eq!(
            memory.get(&key("a")).await.unwrap().as_deref(),
            Some("three")
        );
        assert_eq!(listed(&memory).await, [("a".to_string(), 5)]);
    }

    #[tokio::test]
    async fn notes_survive_a_restart() {
        let (memory, flash) = memory();
        memory.set(&key("a"), "kept").await.unwrap();
        let restarted = FlashMemory::new(flash).unwrap();
        assert_eq!(
            restarted.get(&key("a")).await.unwrap().as_deref(),
            Some("kept")
        );
    }

    #[tokio::test]
    async fn the_longest_key_and_largest_note_fit() {
        let (memory, _) = memory();
        let longest = key(&"k".repeat(MAX_KEY_BYTES));
        let largest = "x".repeat(MAX_VALUE_BYTES);
        memory.set(&longest, &largest).await.unwrap();
        assert_eq!(memory.get(&longest).await.unwrap(), Some(largest));
    }

    #[tokio::test]
    async fn the_most_notes_fit_and_can_be_rewritten_many_times() {
        let (memory, _) = memory();
        let note = "x".repeat(MAX_VALUE_BYTES);
        for round in 0..4 {
            for number in 0..MAX_KEYS {
                let value = format!("{round}{note}");
                let value = &value[..MAX_VALUE_BYTES];
                memory
                    .set(&key(&format!("k{number}")), value)
                    .await
                    .unwrap();
            }
        }
        assert_eq!(memory.entries().await.unwrap().len(), MAX_KEYS);
    }

    #[tokio::test]
    async fn lists_every_note_in_order_with_its_size() {
        let (memory, _) = memory();
        memory.set(&key("b"), "four").await.unwrap();
        memory.set(&key("a/x"), "").await.unwrap();
        assert_eq!(
            listed(&memory).await,
            [("a/x".to_string(), 0), ("b".to_string(), 4)]
        );
    }

    #[tokio::test]
    async fn deleting_removes_the_note() {
        let (memory, _) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        memory.set(&key("b"), "two").await.unwrap();
        assert!(memory.delete(&key("a")).await.unwrap());
        assert_eq!(memory.get(&key("a")).await.unwrap(), None);
        assert_eq!(listed(&memory).await, [("b".to_string(), 3)]);
    }

    #[tokio::test]
    async fn deleting_a_missing_note_says_so() {
        let (memory, _) = memory();
        assert!(!memory.delete(&key("a")).await.unwrap());
    }

    #[tokio::test]
    async fn a_full_flash_says_to_delete_a_note() {
        let memory = FlashMemory::new(RamFlash::new(2)).unwrap();
        let note = "x".repeat(MAX_VALUE_BYTES);
        let mut saved = Ok(());
        for number in 0..MAX_KEYS {
            saved = memory.set(&key(&format!("k{number}")), &note).await;
            if saved.is_err() {
                break;
            }
        }
        assert_eq!(
            saved.unwrap_err().to_string(),
            "the memory's flash is full; delete a note first"
        );
    }

    #[tokio::test]
    async fn a_flash_that_cannot_be_read_fails_every_call() {
        let (memory, flash) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        flash.fail_after_reads(0);
        let error = memory.entries().await.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the memory's flash failed: Storage")
        );
        assert!(memory.get(&key("a")).await.is_err());
        assert!(memory.delete(&key("a")).await.is_err());
    }

    #[tokio::test]
    async fn a_read_failing_while_reading_a_page_of_notes_is_an_error() {
        const READS_TO_FIND_THE_FIRST_PAGE: usize = 2;
        let (memory, flash) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        flash.fail_after_reads(READS_TO_FIND_THE_FIRST_PAGE);
        assert!(memory.entries().await.is_err());
    }

    #[tokio::test]
    async fn a_flash_that_cannot_be_written_fails_saving_and_deleting() {
        let (memory, flash) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        flash.fail_writes();
        assert!(memory.set(&key("b"), "two").await.is_err());
        assert!(memory.delete(&key("a")).await.is_err());
    }

    #[tokio::test]
    async fn a_note_that_is_not_text_cannot_be_read() {
        let (memory, _) = memory();
        let mut map = memory.map.lock().await;
        let mut buffer = buffer();
        map.store_item(&mut buffer, &"a".to_string(), &[0xff_u8].as_slice())
            .await
            .unwrap();
        drop(map);
        let error = memory.get(&key("a")).await.unwrap_err();
        assert!(error.to_string().contains("SerializationError"));
    }

    #[tokio::test]
    async fn a_corrupted_flash_is_erased() {
        let (memory, flash) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        flash.fill_with_zeros();
        assert!(memory.erase_if_corrupted().await.unwrap());
        assert!(listed(&memory).await.is_empty());
        memory.set(&key("b"), "two").await.unwrap();
        assert_eq!(listed(&memory).await, [("b".to_string(), 3)]);
    }

    #[tokio::test]
    async fn a_sound_flash_is_kept() {
        let (memory, _) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        assert!(!memory.erase_if_corrupted().await.unwrap());
        assert_eq!(listed(&memory).await, [("a".to_string(), 3)]);
    }

    #[tokio::test]
    async fn a_corrupted_flash_that_cannot_be_erased_is_an_error() {
        let (memory, flash) = memory();
        memory.set(&key("a"), "one").await.unwrap();
        flash.fill_with_zeros();
        flash.fail_writes();
        assert!(memory.erase_if_corrupted().await.is_err());
    }

    #[tokio::test]
    async fn a_flash_that_cannot_be_read_is_not_erased() {
        let (memory, flash) = memory();
        flash.fail_after_reads(0);
        assert!(memory.erase_if_corrupted().await.is_err());
    }
}
