use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use async_trait::async_trait;
use runner::platform::store::Store;
use tokio::fs::{File, OpenOptions};
use tokio::io::AsyncWriteExt;

pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
        }
    }

    async fn read(&self) -> anyhow::Result<Vec<u8>> {
        match tokio::fs::read(&self.path).await {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            read => read.with_context(|| format!("reading {}", self.path.display())),
        }
    }

    // A crash mid-append leaves a partial last line. It was never acknowledged, so it is dropped
    // before anything is appended after it.
    async fn drop_partial_line(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let complete = complete_length(bytes);
        if complete == bytes.len() {
            return Ok(());
        }
        tracing::warn!(file = %self.path.display(), "dropping a partly written session record");
        let file = OpenOptions::new().write(true).open(&self.path).await?;
        Ok(file.set_len(complete as u64).await?)
    }

    async fn open_for_append(&self) -> anyhow::Result<File> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await
            .with_context(|| format!("opening {}", self.path.display()))
    }
}

#[async_trait]
impl Store for FileStore {
    async fn load(&mut self) -> anyhow::Result<Vec<Vec<u8>>> {
        let bytes = self.read().await?;
        self.drop_partial_line(&bytes).await?;
        Ok(records(&bytes[..complete_length(&bytes)]))
    }

    async fn append(&mut self, record: &[u8]) -> anyhow::Result<()> {
        ensure!(
            !record.contains(&b'\n'),
            "a session record cannot contain a newline"
        );
        let mut file = self.open_for_append().await?;
        let length = file.metadata().await?.len();
        let written = write_line(&mut file, record).await;
        if written.is_err() {
            let _ = file.set_len(length).await;
        }
        written.with_context(|| format!("writing {}", self.path.display()))
    }

    async fn clear(&mut self) -> anyhow::Result<()> {
        tokio::fs::write(&self.path, b"")
            .await
            .with_context(|| format!("clearing {}", self.path.display()))
    }
}

async fn write_line(file: &mut File, record: &[u8]) -> std::io::Result<()> {
    file.write_all(&[record, b"\n"].concat()).await?;
    file.flush().await
}

fn complete_length(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |end| end + 1)
}

fn records(lines: &[u8]) -> Vec<Vec<u8>> {
    lines
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_in(dir: &tempfile::TempDir) -> FileStore {
        FileStore::new(&dir.path().join("s.jsonl"))
    }

    #[tokio::test]
    async fn missing_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(store_in(&dir).load().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn appended_records_load_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store_in(&dir);
        store.append(b"one").await.unwrap();
        store.append(b"two").await.unwrap();
        assert_eq!(
            store_in(&dir).load().await.unwrap(),
            [b"one".to_vec(), b"two".to_vec()]
        );
    }

    #[tokio::test]
    async fn writes_one_record_per_line() {
        let dir = tempfile::tempdir().unwrap();
        store_in(&dir).append(b"{}").await.unwrap();
        let text = std::fs::read_to_string(dir.path().join("s.jsonl")).unwrap();
        assert_eq!(text, "{}\n");
    }

    #[tokio::test]
    async fn partial_last_line_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.jsonl"), "one\ntw").unwrap();
        assert_eq!(store_in(&dir).load().await.unwrap(), [b"one".to_vec()]);
    }

    #[tokio::test]
    async fn append_after_a_partial_line_starts_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.jsonl"), "one\ntw").unwrap();
        let mut store = store_in(&dir);
        store.load().await.unwrap();
        store.append(b"two").await.unwrap();
        assert_eq!(
            store_in(&dir).load().await.unwrap(),
            [b"one".to_vec(), b"two".to_vec()]
        );
    }

    #[tokio::test]
    async fn dropping_a_partial_line_is_logged() {
        let logs = crate::log_capture::Logs::capture();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.jsonl"), "one\ntw").unwrap();
        store_in(&dir).load().await.unwrap();
        assert!(
            logs.text()
                .contains("dropping a partly written session record")
        );
    }

    #[tokio::test]
    async fn partial_line_in_a_read_only_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, "one\ntw").unwrap();
        let mut read_only = std::fs::metadata(&path).unwrap().permissions();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();
        assert!(store_in(&dir).load().await.is_err());
    }

    #[tokio::test]
    async fn full_disk_is_reported() {
        let mut store = FileStore::new(Path::new("/dev/full"));
        let error = store.append(b"x").await.unwrap_err();
        assert_eq!(error.to_string(), "writing /dev/full");
    }

    #[tokio::test]
    async fn record_with_newline_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(store_in(&dir).append(b"a\nb").await.is_err());
    }

    #[tokio::test]
    async fn unwritable_directory_is_reported() {
        let mut store = FileStore::new(Path::new("/nonexistent/dir/s.jsonl"));
        let error = store.append(b"x").await.unwrap_err();
        assert!(error.to_string().starts_with("opening"));
    }

    #[tokio::test]
    async fn a_cleared_store_loads_nothing_and_appends_afresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store_in(&dir);
        store.append(b"one").await.unwrap();
        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_empty());
        store.append(b"two").await.unwrap();
        assert_eq!(store.load().await.unwrap(), [b"two".to_vec()]);
    }

    #[tokio::test]
    async fn a_store_that_cannot_be_cleared_says_so() {
        let mut store = FileStore::new(Path::new("/nonexistent/dir/s.jsonl"));
        let error = store.clear().await.unwrap_err();
        assert!(error.to_string().starts_with("clearing"));
    }

    #[tokio::test]
    async fn unreadable_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = FileStore::new(dir.path());
        let error = store.load().await.unwrap_err();
        assert!(error.to_string().starts_with("reading"));
    }
}
