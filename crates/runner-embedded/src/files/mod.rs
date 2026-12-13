//! The agent's files in the `files` flash partition: a wear-levelled map from
//! `sequential-storage`, with each file split into chunks as its `keys` module lays out. Folders are not
//! stored: a folder is the shared start of the paths in it, so it goes when its last file does.

mod keys;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use anyhow::{anyhow, bail};
use async_trait::async_trait;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_storage_async::nor_flash::MultiwriteNorFlash;
use runner::platform::files::{
    EntryKind, FileEntry, FileLimits, FilePath, Files, Folder, MAX_PATH_BYTES,
};
use sequential_storage::Error;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

use keys::{CHUNK_BYTES, Header, chunk_key, chunk_of, is_chunk_key};

// A file passes through RAM whole when it is written, read or served, and the C3's heap is about
// 224 KiB; the model cannot write more than this in one reply anyway.
pub const LIMITS: FileLimits = FileLimits {
    max_file_bytes: 16 * 1024,
    max_read_bytes: 8 * 1024,
};
// A key carries a two-byte length; a chunk's key adds a separator, a generation and up to two
// digits to the path. The map reads whole four-byte words.
const BUFFER_BYTES: usize = (2 + MAX_PATH_BYTES + 4 + CHUNK_BYTES).next_multiple_of(4);

type Map<F> = MapStorage<String, F, Cache<Uncached, Uncached, Uncached, String>>;
type Headers = BTreeMap<String, Header>;

pub struct FlashFiles<F: MultiwriteNorFlash> {
    map: Mutex<NoopRawMutex, Map<F>>,
}

#[async_trait(?Send)]
impl<F: MultiwriteNorFlash> Files for FlashFiles<F> {
    fn limits(&self) -> FileLimits {
        LIMITS
    }

    async fn read(&self, path: &FilePath) -> anyhow::Result<Vec<u8>> {
        let mut map = self.map.lock().await;
        let header = header(&mut map, path.as_str())
            .await?
            .ok_or_else(|| anyhow!("no such file"))?;
        let mut content = Vec::with_capacity(header.bytes);
        for index in 0..header.chunks() {
            content.extend(chunk(&mut map, path.as_str(), header.generation, index).await?);
        }
        Ok(content)
    }

    async fn write(&self, path: &FilePath, text: &str) -> anyhow::Result<()> {
        let mut map = self.map.lock().await;
        let headers = headers(&mut map).await.map_err(failed)?;
        check_fits_beside(&headers, path)?;
        let old = headers.get(path.as_str()).copied();
        let new = Header {
            generation: Header::next_generation(old),
            bytes: text.len(),
        };
        if let Err(error) = store_chunks(&mut map, path.as_str(), new, text.as_bytes()).await {
            remove_chunks(&mut map, path.as_str(), new).await.ok();
            return Err(failed(error));
        }
        store(&mut map, path.as_str(), &new.encode()).await?;
        if let Some(old) = old {
            remove_chunks(&mut map, path.as_str(), old).await.ok();
        }
        Ok(())
    }

    async fn delete(&self, path: &FilePath) -> anyhow::Result<()> {
        let mut map = self.map.lock().await;
        let header = header(&mut map, path.as_str())
            .await?
            .ok_or_else(|| anyhow!("no such file"))?;
        let mut buffer = buffer();
        map.remove_item(&mut buffer, &path.as_str().into())
            .await
            .map_err(failed)?;
        remove_chunks(&mut map, path.as_str(), header).await.ok();
        Ok(())
    }

    async fn list(&self, folder: &Folder) -> anyhow::Result<Vec<FileEntry>> {
        let mut map = self.map.lock().await;
        let headers = headers(&mut map).await.map_err(failed)?;
        let entries = entries_in(&headers, folder);
        if entries.is_empty() && folder.path().is_some() {
            bail!("no such folder");
        }
        Ok(entries)
    }
}

impl<F: MultiwriteNorFlash> FlashFiles<F> {
    pub fn new(flash: F) -> anyhow::Result<Self> {
        let end = u32::try_from(flash.capacity())?;
        let config = MapConfig::try_new(0..end)
            .map_err(|error| anyhow!("the files partition does not suit a map: {error:?}"))?;
        Ok(Self {
            map: Mutex::new(MapStorage::new(flash, config, Cache::new_uncached())),
        })
    }

    // Flash that held something else cannot be read as a map and would make every file tool
    // fail, so it is wiped. Returns whether it was.
    pub async fn erase_if_corrupted(&self) -> anyhow::Result<bool> {
        let mut map = self.map.lock().await;
        match keys(&mut map).await {
            Err(Error::Corrupted { .. }) => map.erase_all().await.map_err(failed).map(|()| true),
            listed => listed.map_err(failed).map(|_| false),
        }
    }

    /// Removes the chunks no header owns, left by a write or delete that failed or that a restart
    /// cut short.
    /// Returns how many there were.
    pub async fn sweep(&self) -> anyhow::Result<usize> {
        let mut map = self.map.lock().await;
        let all = keys(&mut map).await.map_err(failed)?;
        let headers = headers(&mut map).await.map_err(failed)?;
        let orphans: Vec<&String> = all.iter().filter(|key| is_orphan(key, &headers)).collect();
        let mut buffer = buffer();
        for key in &orphans {
            map.remove_item(&mut buffer, key).await.map_err(failed)?;
        }
        Ok(orphans.len())
    }
}

fn is_orphan(key: &str, headers: &Headers) -> bool {
    match chunk_of(key) {
        Some(chunk) => !headers
            .get(chunk.path)
            .is_some_and(|header| header.owns(&chunk)),
        None => is_chunk_key(key),
    }
}

fn check_fits_beside(headers: &Headers, path: &FilePath) -> anyhow::Result<()> {
    let inside = alloc::format!("{path}/");
    if headers.keys().any(|other| other.starts_with(&inside)) {
        bail!("this is a folder, not a file");
    }
    let mut folder = String::new();
    for part in path.parts() {
        if headers.contains_key(&folder) {
            bail!("a part of the path is not a folder");
        }
        folder += if folder.is_empty() { "" } else { "/" };
        folder += part;
    }
    Ok(())
}

fn entries_in(headers: &Headers, folder: &Folder) -> Vec<FileEntry> {
    let prefix = folder.prefix();
    let mut folders = BTreeSet::new();
    let mut entries = Vec::new();
    for (path, header) in headers.range(prefix.clone()..) {
        let Some(rest) = path.strip_prefix(&prefix) else {
            break;
        };
        match rest.split_once('/') {
            Some((name, _)) => {
                folders.insert(String::from(name));
            }
            None => entries.push(FileEntry {
                name: rest.into(),
                kind: EntryKind::File {
                    bytes: header.bytes as u64,
                },
            }),
        }
    }
    entries.extend(folders.into_iter().map(|name| FileEntry {
        name,
        kind: EntryKind::Folder,
    }));
    entries
}

async fn header<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
    path: &str,
) -> anyhow::Result<Option<Header>> {
    let mut buffer = buffer();
    let value = map
        .fetch_item::<&[u8]>(&mut buffer, &path.into())
        .await
        .map_err(failed)?;
    match value {
        None => Ok(None),
        Some(value) => Header::decode(value)
            .map(Some)
            .ok_or_else(|| anyhow!("the file's header is damaged; delete the file")),
    }
}

async fn chunk<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
    path: &str,
    generation: u8,
    index: usize,
) -> anyhow::Result<Vec<u8>> {
    let mut buffer = buffer();
    let key = chunk_key(path, generation, index);
    let value = map.fetch_item::<&[u8]>(&mut buffer, &key).await;
    match value.map_err(failed)? {
        Some(value) => Ok(value.to_vec()),
        None => bail!("a part of the file is missing; write it again"),
    }
}

async fn store_chunks<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
    path: &str,
    header: Header,
    content: &[u8],
) -> Result<(), Error<F::Error>> {
    let mut buffer = buffer();
    for (index, part) in content.chunks(CHUNK_BYTES).enumerate() {
        let key = chunk_key(path, header.generation, index);
        map.store_item(&mut buffer, &key, &part).await?;
    }
    Ok(())
}

async fn remove_chunks<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
    path: &str,
    header: Header,
) -> Result<(), Error<F::Error>> {
    let mut buffer = buffer();
    for index in 0..header.chunks() {
        let key = chunk_key(path, header.generation, index);
        map.remove_item(&mut buffer, &key).await?;
    }
    Ok(())
}

async fn store<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
    key: &str,
    value: &[u8],
) -> anyhow::Result<()> {
    let mut buffer = buffer();
    map.store_item(&mut buffer, &key.into(), &value)
        .await
        .map_err(failed)
}

// A key stored more than once is listed once per copy, the newest last.
async fn headers<F: MultiwriteNorFlash>(map: &mut Map<F>) -> Result<Headers, Error<F::Error>> {
    let mut buffer = buffer();
    let mut items = map.fetch_all_items(&mut buffer).await?;
    let mut headers = BTreeMap::new();
    while let Some((key, value)) = items.next::<&[u8]>(&mut buffer).await? {
        match Header::decode(value) {
            Some(header) if !is_chunk_key(&key) => headers.insert(key, header),
            _ => headers.remove(&key),
        };
    }
    Ok(headers)
}

async fn keys<F: MultiwriteNorFlash>(
    map: &mut Map<F>,
) -> Result<BTreeSet<String>, Error<F::Error>> {
    let mut buffer = buffer();
    let mut items = map.fetch_all_items(&mut buffer).await?;
    let mut keys = BTreeSet::new();
    while let Some((key, _)) = items.next::<&[u8]>(&mut buffer).await? {
        keys.insert(key);
    }
    Ok(keys)
}

fn buffer() -> Vec<u8> {
    vec![0; BUFFER_BYTES]
}

fn failed<E: core::fmt::Debug>(error: Error<E>) -> anyhow::Error {
    match error {
        Error::FullStorage => anyhow!("the files' flash is full; delete a file first"),
        error => anyhow!("the files' flash failed: {error:?}"),
    }
}

#[cfg(test)]
mod tests;
