use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use async_trait::async_trait;
use runner::platform::memory::{Entry, Key, Limits, Memory};
use tokio::io::AsyncWriteExt;

const MAX_VALUE_BYTES: usize = 64 * 1024;
// `~` is not allowed in a key, so a half-written note can never be mistaken for one.
const PARTIAL_SUFFIX: &str = "~partial";

// One file per note, so a person can read and edit them; a `/` in a key is a subfolder.
pub struct FileMemory {
    folder: PathBuf,
}

#[async_trait]
impl Memory for FileMemory {
    fn limits(&self) -> Limits {
        Limits {
            max_keys: None,
            max_value_bytes: MAX_VALUE_BYTES,
        }
    }

    async fn get(&self, key: &Key) -> anyhow::Result<Option<String>> {
        match tokio::fs::read_to_string(self.path(key)).await {
            Err(error) if names_no_file(&error) => Ok(None),
            read => read.map(Some).with_context(|| format!("reading \"{key}\"")),
        }
    }

    async fn set(&self, key: &Key, value: &str) -> anyhow::Result<()> {
        self.write(key, value)
            .await
            .with_context(|| format!("saving \"{key}\""))
    }

    async fn delete(&self, key: &Key) -> anyhow::Result<bool> {
        let path = self.path(key);
        match tokio::fs::remove_file(&path).await {
            Err(error) if names_no_file(&error) => Ok(false),
            Err(error) => Err(error).with_context(|| format!("deleting \"{key}\"")),
            Ok(()) => {
                self.remove_empty_folders_above(&path).await;
                Ok(true)
            }
        }
    }

    async fn entries(&self) -> anyhow::Result<Vec<Entry>> {
        self.walk()
            .await
            .with_context(|| format!("listing {}", self.folder.display()))
    }
}

impl FileMemory {
    pub fn open(folder: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("creating the memory folder {}", folder.display()))?;
        Ok(Self {
            folder: folder.to_owned(),
        })
    }

    fn path(&self, key: &Key) -> PathBuf {
        self.folder.join(key.as_str())
    }

    // Written aside and renamed into place, so a crash never leaves half a note.
    async fn write(&self, key: &Key, value: &str) -> anyhow::Result<()> {
        let path = self.path(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let partial = partial_path(&path);
        let mut file = tokio::fs::File::create(&partial).await?;
        file.write_all(value.as_bytes()).await?;
        file.sync_all().await?;
        Ok(tokio::fs::rename(&partial, &path).await?)
    }

    // A folder that held only this note goes with it. Removing a folder that is not empty
    // fails, which is where it stops.
    async fn remove_empty_folders_above(&self, path: &Path) {
        for folder in path.ancestors().skip(1) {
            if folder == self.folder || tokio::fs::remove_dir(folder).await.is_err() {
                return;
            }
        }
    }

    async fn walk(&self) -> anyhow::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let mut folders = vec![self.folder.clone()];
        while let Some(folder) = folders.pop() {
            let mut listing = tokio::fs::read_dir(&folder).await?;
            while let Some(item) = listing.next_entry().await? {
                let metadata = item.metadata().await?;
                if metadata.is_dir() {
                    folders.push(item.path());
                } else if metadata.is_file() {
                    entries.extend(self.entry(&item.path(), metadata.len()));
                }
            }
        }
        Ok(entries)
    }

    // Files whose names are not keys, such as a partial note or one a person added, are left
    // out, since the agent could not name them.
    fn entry(&self, path: &Path, bytes: u64) -> Option<Entry> {
        let relative = path.strip_prefix(&self.folder).ok()?.to_str()?;
        let key = Key::parse(relative).ok()?;
        Some(Entry {
            key: key.as_str().to_owned(),
            bytes: usize::try_from(bytes).unwrap_or(usize::MAX),
        })
    }
}

fn partial_path(path: &Path) -> PathBuf {
    let mut partial = path.as_os_str().to_owned();
    partial.push(PARTIAL_SUFFIX);
    partial.into()
}

// A key that names a folder of other notes holds no note itself.
fn names_no_file(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::IsADirectory | ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Fixture {
        _folder: tempfile::TempDir,
        root: PathBuf,
        memory: FileMemory,
    }

    fn fixture() -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("memory");
        let memory = FileMemory::open(&root).unwrap();
        Fixture {
            _folder: folder,
            root,
            memory,
        }
    }

    fn key(text: &str) -> Key {
        Key::parse(text).unwrap()
    }

    async fn sorted_entries(memory: &FileMemory) -> Vec<(String, usize)> {
        let mut entries: Vec<(String, usize)> = memory
            .entries()
            .await
            .unwrap()
            .into_iter()
            .map(|entry| (entry.key, entry.bytes))
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn opening_creates_the_folder() {
        let fixture = fixture();
        assert!(fixture.root.is_dir());
    }

    #[test]
    fn a_folder_that_cannot_be_created_is_an_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let error = FileMemory::open(&file.path().join("memory")).err().unwrap();
        assert!(error.to_string().starts_with("creating the memory folder "));
    }

    #[test]
    fn values_are_capped_at_64_kib_with_no_limit_on_keys() {
        let limits = fixture().memory.limits();
        assert_eq!(
            limits,
            Limits {
                max_keys: None,
                max_value_bytes: 65_536
            }
        );
    }

    #[tokio::test]
    async fn a_saved_note_is_read_back() {
        let fixture = fixture();
        fixture.memory.set(&key("a"), "one").await.unwrap();
        let value = fixture.memory.get(&key("a")).await.unwrap();
        assert_eq!(value.as_deref(), Some("one"));
    }

    #[tokio::test]
    async fn saving_replaces_the_note() {
        let fixture = fixture();
        fixture.memory.set(&key("a"), "one").await.unwrap();
        fixture.memory.set(&key("a"), "two").await.unwrap();
        let value = fixture.memory.get(&key("a")).await.unwrap();
        assert_eq!(value.as_deref(), Some("two"));
    }

    #[tokio::test]
    async fn a_key_with_slashes_is_a_file_in_subfolders() {
        let fixture = fixture();
        fixture.memory.set(&key("net/wifi/ap"), "x").await.unwrap();
        let text = std::fs::read_to_string(fixture.root.join("net/wifi/ap")).unwrap();
        assert_eq!(text, "x");
    }

    #[tokio::test]
    async fn no_partial_file_is_left_behind() {
        let fixture = fixture();
        fixture.memory.set(&key("a"), "one").await.unwrap();
        let names: Vec<_> = std::fs::read_dir(&fixture.root)
            .unwrap()
            .map(|item| item.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a"]);
    }

    #[tokio::test]
    async fn a_missing_note_is_none() {
        let fixture = fixture();
        assert_eq!(fixture.memory.get(&key("a")).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_folder_of_notes_is_not_a_note() {
        let fixture = fixture();
        fixture.memory.set(&key("net/ap"), "x").await.unwrap();
        assert_eq!(fixture.memory.get(&key("net")).await.unwrap(), None);
        assert!(!fixture.memory.delete(&key("net")).await.unwrap());
    }

    #[tokio::test]
    async fn nothing_lies_below_a_note() {
        let fixture = fixture();
        fixture.memory.set(&key("net"), "x").await.unwrap();
        assert_eq!(fixture.memory.get(&key("net/ap")).await.unwrap(), None);
        assert!(!fixture.memory.delete(&key("net/ap")).await.unwrap());
    }

    #[tokio::test]
    async fn an_unreadable_note_is_an_error() {
        let fixture = fixture();
        std::fs::write(fixture.root.join("binary"), [0xff, 0xfe]).unwrap();
        let error = fixture.memory.get(&key("binary")).await.unwrap_err();
        assert_eq!(error.to_string(), "reading \"binary\"");
    }

    #[tokio::test]
    async fn a_note_cannot_replace_a_folder_of_notes() {
        let fixture = fixture();
        fixture.memory.set(&key("net/ap"), "x").await.unwrap();
        let error = fixture.memory.set(&key("net"), "y").await.unwrap_err();
        assert_eq!(error.to_string(), "saving \"net\"");
    }

    #[tokio::test]
    async fn a_note_cannot_be_saved_below_another_note() {
        let fixture = fixture();
        fixture.memory.set(&key("net"), "x").await.unwrap();
        let error = fixture.memory.set(&key("net/ap"), "y").await.unwrap_err();
        assert_eq!(error.to_string(), "saving \"net/ap\"");
    }

    #[tokio::test]
    async fn deleting_removes_the_note() {
        let fixture = fixture();
        fixture.memory.set(&key("a"), "one").await.unwrap();
        assert!(fixture.memory.delete(&key("a")).await.unwrap());
        assert_eq!(fixture.memory.get(&key("a")).await.unwrap(), None);
        assert!(fixture.root.is_dir());
    }

    #[tokio::test]
    async fn deleting_a_missing_note_says_so() {
        let fixture = fixture();
        assert!(!fixture.memory.delete(&key("a")).await.unwrap());
    }

    #[tokio::test]
    async fn deleting_the_last_note_in_a_folder_removes_the_empty_folders() {
        let fixture = fixture();
        fixture.memory.set(&key("net/wifi/ap"), "x").await.unwrap();
        fixture.memory.set(&key("net/router"), "y").await.unwrap();
        fixture.memory.delete(&key("net/wifi/ap")).await.unwrap();
        assert!(!fixture.root.join("net/wifi").exists());
        assert!(fixture.root.join("net/router").is_file());
    }

    #[tokio::test]
    async fn a_note_that_cannot_be_deleted_is_an_error() {
        let fixture = fixture();
        fixture.memory.set(&key("net/ap"), "x").await.unwrap();
        let net = fixture.root.join("net");
        set_read_only(&net, true);
        let error = fixture.memory.delete(&key("net/ap")).await;
        set_read_only(&net, false);
        assert_eq!(error.unwrap_err().to_string(), "deleting \"net/ap\"");
    }

    #[tokio::test]
    async fn lists_every_note_with_its_size() {
        let fixture = fixture();
        fixture.memory.set(&key("b"), "four").await.unwrap();
        fixture.memory.set(&key("net/wifi/ap"), "x").await.unwrap();
        fixture.memory.set(&key("empty"), "").await.unwrap();
        assert_eq!(
            sorted_entries(&fixture.memory).await,
            [
                ("b".into(), 4),
                ("empty".into(), 0),
                ("net/wifi/ap".into(), 1)
            ]
        );
    }

    #[tokio::test]
    async fn files_that_are_not_keys_are_not_listed() {
        let fixture = fixture();
        std::fs::write(fixture.root.join("a~partial"), "x").unwrap();
        std::fs::write(fixture.root.join("with space"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", fixture.root.join("link")).unwrap();
        fixture.memory.set(&key("kept"), "x").await.unwrap();
        assert_eq!(sorted_entries(&fixture.memory).await, [("kept".into(), 1)]);
    }

    #[tokio::test]
    async fn an_unreadable_folder_is_an_error() {
        let fixture = fixture();
        fixture.memory.set(&key("net/ap"), "x").await.unwrap();
        let net = fixture.root.join("net");
        set_unlistable(&net, true);
        let error = fixture.memory.entries().await;
        set_unlistable(&net, false);
        let expected = format!("listing {}", fixture.root.display());
        assert_eq!(error.unwrap_err().to_string(), expected);
    }

    fn set_read_only(folder: &Path, read_only: bool) {
        set_mode(folder, if read_only { 0o555 } else { 0o755 });
    }

    fn set_unlistable(folder: &Path, unlistable: bool) {
        set_mode(folder, if unlistable { 0o000 } else { 0o755 });
    }

    fn set_mode(folder: &Path, mode: u32) {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}
