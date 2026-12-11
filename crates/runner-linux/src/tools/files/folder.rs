//! The agent's files in a folder on disk. A [`FilePath`] cannot name `..` or an absolute path, so
//! only symbolic links could lead out: every path is resolved, following them, and refused unless
//! it ends up inside the folder. Errors never name the folder itself.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, anyhow, bail};
use runner::platform::files::{EntryKind, FileEntry, FileLimits, FilePath, Files, Folder};

const LIMITS: FileLimits = FileLimits {
    max_file_bytes: 16 * 1024 * 1024,
    max_read_bytes: 256 * 1024,
};
const MAX_ENTRIES: usize = 10_000;

#[derive(Clone)]
pub struct FolderFiles {
    root: Arc<PathBuf>,
}

#[async_trait::async_trait]
impl Files for FolderFiles {
    fn limits(&self) -> FileLimits {
        LIMITS
    }

    async fn read(&self, path: &FilePath) -> anyhow::Result<Vec<u8>> {
        let path = path.clone();
        self.blocking(move |files| files.read_file(&path)).await
    }

    async fn write(&self, path: &FilePath, text: &str) -> anyhow::Result<()> {
        let (path, text) = (path.clone(), text.to_owned());
        self.blocking(move |files| files.write_file(&path, &text))
            .await
    }

    async fn delete(&self, path: &FilePath) -> anyhow::Result<()> {
        let path = path.clone();
        self.blocking(move |files| files.delete_file(&path)).await
    }

    async fn list(&self, folder: &Folder) -> anyhow::Result<Vec<FileEntry>> {
        let folder = folder.clone();
        self.blocking(move |files| files.list_folder(&folder)).await
    }
}

impl FolderFiles {
    pub fn open(root: &Path, create: bool) -> anyhow::Result<Self> {
        if create {
            std::fs::create_dir_all(root)
                .with_context(|| format!("making the files folder {}", root.display()))?;
        }
        let root = root
            .canonicalize()
            .with_context(|| format!("opening the files folder {}", root.display()))?;
        if !root.is_dir() {
            bail!("the files folder {} is not a folder", root.display());
        }
        Ok(Self {
            root: Arc::new(root),
        })
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let files = self.clone();
        tokio::task::spawn_blocking(move || work(&files))
            .await
            .context("the file operation was interrupted")?
    }

    fn read_file(&self, path: &FilePath) -> anyhow::Result<Vec<u8>> {
        let target = self.existing(path)?;
        let metadata = std::fs::metadata(&target).map_err(describe)?;
        check_is_file(&metadata)?;
        if metadata.len() > LIMITS.max_file_bytes as u64 {
            bail!(
                "the file is {} bytes, more than the {} a file may hold",
                metadata.len(),
                LIMITS.max_file_bytes
            );
        }
        std::fs::read(&target).map_err(describe)
    }

    fn write_file(&self, path: &FilePath, text: &str) -> anyhow::Result<()> {
        let target = self.writable(path)?;
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let aside = target.with_file_name(format!(".{name}.writing"));
        std::fs::write(&aside, text).map_err(describe)?;
        move_into_place(&aside, &target)
    }

    fn delete_file(&self, path: &FilePath) -> anyhow::Result<()> {
        let (folder, name) = self.parent_of(path)?;
        let target = folder.join(name);
        let metadata = std::fs::symlink_metadata(&target).map_err(describe)?;
        if metadata.is_dir() {
            bail!("this is a folder; delete the files in it and it goes too");
        }
        std::fs::remove_file(&target).map_err(describe)?;
        self.remove_empty_folders(folder);
        Ok(())
    }

    fn list_folder(&self, folder: &Folder) -> anyhow::Result<Vec<FileEntry>> {
        let target = match folder.path() {
            Some(path) => self.existing(path)?,
            None => self.root.to_path_buf(),
        };
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&target)
            .map_err(describe)?
            .take(MAX_ENTRIES)
        {
            entries.push(file_entry(&entry?.path()));
        }
        Ok(entries)
    }

    fn existing(&self, path: &FilePath) -> anyhow::Result<PathBuf> {
        let resolved = self
            .root
            .join(path.as_str())
            .canonicalize()
            .map_err(describe)?;
        self.inside(resolved)
    }

    // The folders on the way are made as they are found missing, and each one that exists is
    // checked first, so a link cannot make the agent create folders outside.
    fn writable(&self, path: &FilePath) -> anyhow::Result<PathBuf> {
        let parts: Vec<&str> = path.parts().collect();
        let (name, folders) = parts.split_last().context("a path has a part")?;
        let mut current = self.root.to_path_buf();
        for folder in folders {
            current = self.step_into(&current.join(folder))?;
        }
        let target = current.join(name);
        match target.canonicalize() {
            Ok(resolved) => self.inside(resolved).and_then(not_a_folder),
            Err(error) if is_dangling_link(&target) => Err(describe(error)),
            Err(_) => Ok(target),
        }
    }

    fn step_into(&self, folder: &Path) -> anyhow::Result<PathBuf> {
        match folder.canonicalize() {
            Ok(resolved) => self.inside(resolved),
            Err(error) if error.kind() == ErrorKind::NotFound && !is_dangling_link(folder) => {
                std::fs::create_dir(folder).map_err(describe)?;
                Ok(folder.to_path_buf())
            }
            Err(error) => Err(describe(error)),
        }
    }

    fn parent_of<'p>(&self, path: &'p FilePath) -> anyhow::Result<(PathBuf, &'p str)> {
        match path.as_str().rsplit_once('/') {
            Some((parent, name)) => {
                let parent = FilePath::parse(parent)?;
                Ok((self.existing(&parent)?, name))
            }
            None => Ok((self.root.to_path_buf(), path.as_str())),
        }
    }

    fn remove_empty_folders(&self, mut folder: PathBuf) {
        while folder != *self.root && std::fs::remove_dir(&folder).is_ok() {
            folder.pop();
        }
    }

    fn inside(&self, resolved: PathBuf) -> anyhow::Result<PathBuf> {
        match resolved.starts_with(&*self.root) {
            true => Ok(resolved),
            false => Err(anyhow!("the path leads outside the folder")),
        }
    }
}

fn move_into_place(aside: &Path, target: &Path) -> anyhow::Result<()> {
    std::fs::rename(aside, target).map_err(|error| {
        let _ = std::fs::remove_file(aside);
        describe(error)
    })
}

fn check_is_file(metadata: &std::fs::Metadata) -> anyhow::Result<()> {
    if metadata.is_dir() {
        bail!("this is a folder; list it with file_list");
    }
    if !metadata.is_file() {
        bail!("this is neither a regular file nor a folder");
    }
    Ok(())
}

fn not_a_folder(path: PathBuf) -> anyhow::Result<PathBuf> {
    match path.is_dir() {
        true => Err(anyhow!("this is a folder, not a file")),
        false => Ok(path),
    }
}

fn is_dangling_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink())
}

fn file_entry(path: &Path) -> FileEntry {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    FileEntry {
        name: name.into_owned(),
        kind: entry_kind(path),
    }
}

fn entry_kind(path: &Path) -> EntryKind {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => EntryKind::Folder,
        Ok(metadata) if metadata.is_file() => EntryKind::File {
            bytes: metadata.len(),
        },
        _ => EntryKind::Other,
    }
}

fn describe(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::NotFound => anyhow!("no such file or folder"),
        ErrorKind::NotADirectory => anyhow!("a part of the path is not a folder"),
        ErrorKind::PermissionDenied => anyhow!("permission denied"),
        _ => anyhow!("the file operation failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    use tempfile::TempDir;

    use super::*;

    struct Fixture {
        files: FolderFiles,
        root: TempDir,
        outside: TempDir,
    }

    fn fixture() -> Fixture {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
        let root = tempfile::tempdir_in(outside.path()).unwrap();
        std::fs::write(root.path().join("top.txt"), "top\n").unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("sub/inner.txt"), "inner\n").unwrap();
        let files = FolderFiles::open(root.path(), false).unwrap();
        Fixture {
            files,
            root,
            outside,
        }
    }

    fn path(text: &str) -> FilePath {
        FilePath::parse(text).unwrap()
    }

    fn folder(text: &str) -> Folder {
        Folder::parse(text).unwrap()
    }

    impl Fixture {
        async fn read(&self, text: &str) -> anyhow::Result<String> {
            let bytes = self.files.read(&path(text)).await?;
            Ok(String::from_utf8(bytes).unwrap())
        }

        async fn error(&self, text: &str) -> String {
            self.read(text).await.unwrap_err().to_string()
        }

        async fn write(&self, text: &str, content: &str) -> anyhow::Result<()> {
            self.files.write(&path(text), content).await
        }

        async fn names(&self, text: &str) -> Vec<String> {
            let mut entries = self.files.list(&folder(text)).await.unwrap();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            entries.into_iter().map(|entry| entry.name).collect()
        }

        fn on_disk(&self, relative: &str) -> PathBuf {
            self.root.path().join(relative)
        }
    }

    #[test]
    fn holds_files_of_16_mib_and_reads_out_256_kib() {
        assert_eq!(fixture().files.limits(), LIMITS);
        assert_eq!(LIMITS.max_file_bytes, 16 * 1024 * 1024);
    }

    #[tokio::test]
    async fn reads_a_file_and_a_nested_one() {
        let fixture = fixture();
        assert_eq!(fixture.read("top.txt").await.unwrap(), "top\n");
        assert_eq!(fixture.read("sub/inner.txt").await.unwrap(), "inner\n");
    }

    #[tokio::test]
    async fn reading_a_folder_says_to_list_it() {
        assert_eq!(
            fixture().error("sub").await,
            "this is a folder; list it with file_list"
        );
    }

    #[tokio::test]
    async fn sockets_are_not_read() {
        let fixture = fixture();
        let _socket = UnixListener::bind(fixture.on_disk("socket")).unwrap();
        assert_eq!(
            fixture.error("socket").await,
            "this is neither a regular file nor a folder"
        );
    }

    #[tokio::test]
    async fn a_file_too_large_is_not_read() {
        let fixture = fixture();
        let file = std::fs::File::create(fixture.on_disk("big")).unwrap();
        file.set_len(LIMITS.max_file_bytes as u64 + 1).unwrap();
        assert!(
            fixture
                .error("big")
                .await
                .starts_with("the file is 16777217 bytes")
        );
    }

    #[tokio::test]
    async fn missing_files_and_files_used_as_folders_are_reported() {
        let fixture = fixture();
        assert_eq!(fixture.error("nope").await, "no such file or folder");
        assert_eq!(
            fixture.error("top.txt/x").await,
            "a part of the path is not a folder"
        );
    }

    #[tokio::test]
    async fn unreadable_files_are_permission_denied() {
        let fixture = fixture();
        let top = fixture.on_disk("top.txt");
        std::fs::set_permissions(&top, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(fixture.error("top.txt").await, "permission denied");
    }

    #[tokio::test]
    async fn links_inside_are_followed_and_links_out_refused() {
        let fixture = fixture();
        symlink("sub/inner.txt", fixture.on_disk("shortcut")).unwrap();
        symlink("../secret.txt", fixture.on_disk("out")).unwrap();
        assert_eq!(fixture.read("shortcut").await.unwrap(), "inner\n");
        assert_eq!(
            fixture.error("out").await,
            "the path leads outside the folder"
        );
    }

    #[tokio::test]
    async fn writes_a_new_file_and_replaces_an_old_one() {
        let fixture = fixture();
        fixture.write("new.html", "<p>").await.unwrap();
        fixture.write("top.txt", "replaced").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(fixture.on_disk("new.html")).unwrap(),
            "<p>"
        );
        assert_eq!(fixture.read("top.txt").await.unwrap(), "replaced");
        assert_eq!(fixture.names("").await, ["new.html", "sub", "top.txt"]);
    }

    #[tokio::test]
    async fn writing_makes_missing_folders() {
        let fixture = fixture();
        fixture.write("site/css/a.css", "body{}").await.unwrap();
        assert_eq!(fixture.read("site/css/a.css").await.unwrap(), "body{}");
    }

    #[tokio::test]
    async fn writing_through_a_link_inside_changes_its_target() {
        let fixture = fixture();
        symlink("sub/inner.txt", fixture.on_disk("shortcut")).unwrap();
        fixture.write("shortcut", "changed").await.unwrap();
        assert_eq!(fixture.read("sub/inner.txt").await.unwrap(), "changed");
        assert!(fixture.on_disk("shortcut").is_symlink());
    }

    #[tokio::test]
    async fn writing_through_links_out_is_refused_and_touches_nothing_outside() {
        let fixture = fixture();
        symlink("..", fixture.on_disk("up")).unwrap();
        symlink("../secret.txt", fixture.on_disk("out")).unwrap();
        symlink("../made-by-agent", fixture.on_disk("dangling")).unwrap();
        for target in ["up/secret.txt", "up/new/x", "out", "dangling", "dangling/x"] {
            assert!(fixture.write(target, "pwned").await.is_err(), "{target}");
        }
        let secret = fixture.outside.path().join("secret.txt");
        assert_eq!(std::fs::read_to_string(secret).unwrap(), "secret\n");
        assert!(!fixture.outside.path().join("new").exists());
        assert!(!fixture.outside.path().join("made-by-agent").exists());
    }

    #[tokio::test]
    async fn writing_over_a_folder_is_refused() {
        let error = fixture().write("sub", "x").await.unwrap_err();
        assert_eq!(error.to_string(), "this is a folder, not a file");
    }

    #[tokio::test]
    async fn writing_under_a_file_is_refused() {
        let error = fixture().write("top.txt/x", "x").await.unwrap_err();
        assert_eq!(error.to_string(), "a part of the path is not a folder");
    }

    #[tokio::test]
    async fn a_failed_write_leaves_no_file_aside() {
        let fixture = fixture();
        std::fs::create_dir(fixture.on_disk("sub/.inner.txt.writing")).unwrap();
        assert!(fixture.write("sub/inner.txt", "x").await.is_err());
        assert_eq!(fixture.read("sub/inner.txt").await.unwrap(), "inner\n");
    }

    #[test]
    fn a_failed_move_removes_the_file_aside() {
        let fixture = fixture();
        let aside = fixture.on_disk(".sub.writing");
        std::fs::write(&aside, "x").unwrap();
        assert!(move_into_place(&aside, &fixture.on_disk("sub")).is_err());
        assert!(!aside.exists());
    }

    #[tokio::test]
    async fn deletes_a_file_and_the_folders_it_leaves_empty() {
        let fixture = fixture();
        fixture.write("a/b/c.txt", "x").await.unwrap();
        fixture.files.delete(&path("a/b/c.txt")).await.unwrap();
        assert!(!fixture.on_disk("a").exists());
        fixture.files.delete(&path("top.txt")).await.unwrap();
        assert_eq!(fixture.names("").await, ["sub"]);
    }

    #[tokio::test]
    async fn deleting_keeps_folders_that_still_hold_files() {
        let fixture = fixture();
        fixture.write("sub/other.txt", "x").await.unwrap();
        fixture.files.delete(&path("sub/inner.txt")).await.unwrap();
        assert_eq!(fixture.names("sub").await, ["other.txt"]);
    }

    #[tokio::test]
    async fn deleting_a_link_removes_the_link_only() {
        let fixture = fixture();
        symlink("../secret.txt", fixture.on_disk("out")).unwrap();
        fixture.files.delete(&path("out")).await.unwrap();
        assert!(fixture.outside.path().join("secret.txt").exists());
    }

    #[tokio::test]
    async fn deleting_a_folder_a_missing_file_or_outside_is_refused() {
        let fixture = fixture();
        symlink("..", fixture.on_disk("up")).unwrap();
        let error = |text: &'static str| {
            let files = fixture.files.clone();
            async move { files.delete(&path(text)).await.unwrap_err().to_string() }
        };
        assert!(error("sub").await.starts_with("this is a folder"));
        assert_eq!(error("nope").await, "no such file or folder");
        assert_eq!(
            error("up/secret.txt").await,
            "the path leads outside the folder"
        );
        assert!(fixture.outside.path().join("secret.txt").exists());
    }

    #[tokio::test]
    async fn lists_files_with_sizes_and_folders() {
        let fixture = fixture();
        let _socket = UnixListener::bind(fixture.on_disk("socket")).unwrap();
        let mut entries = fixture.files.list(&Folder::TOP).await.unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let kinds: Vec<(String, EntryKind)> = entries
            .into_iter()
            .map(|entry| (entry.name, entry.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("socket".to_owned(), EntryKind::Other),
                ("sub".to_owned(), EntryKind::Folder),
                ("top.txt".to_owned(), EntryKind::File { bytes: 4 }),
            ]
        );
    }

    #[tokio::test]
    async fn lists_a_subfolder_and_refuses_a_file_or_a_folder_outside() {
        let fixture = fixture();
        symlink("..", fixture.on_disk("up")).unwrap();
        assert_eq!(fixture.names("sub/").await, ["inner.txt"]);
        let error = fixture.files.list(&folder("top.txt")).await.unwrap_err();
        assert_eq!(error.to_string(), "a part of the path is not a folder");
        let error = fixture.files.list(&folder("up")).await.unwrap_err();
        assert_eq!(error.to_string(), "the path leads outside the folder");
    }

    #[tokio::test]
    async fn errors_do_not_reveal_the_folder() {
        let fixture = fixture();
        let root = fixture.root.path().to_str().unwrap().to_owned();
        for text in ["nope", "top.txt/x", "sub"] {
            assert!(!fixture.error(text).await.contains(&root));
        }
    }

    #[test]
    fn opening_a_missing_folder_fails_unless_it_may_be_made() {
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("files");
        let error = FolderFiles::open(&missing, false).err().unwrap();
        assert!(error.to_string().contains("opening the files folder"));
        assert!(FolderFiles::open(&missing, true).is_ok());
        assert!(missing.is_dir());
    }

    #[test]
    fn opening_a_file_as_the_folder_fails() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let error = FolderFiles::open(file.path(), false).err().unwrap();
        assert!(error.to_string().contains("is not a folder"));
        let error = FolderFiles::open(&file.path().join("x"), true)
            .err()
            .unwrap();
        assert!(error.to_string().contains("making the files folder"));
    }

    #[test]
    fn unexpected_errors_are_described() {
        let error = describe(std::io::Error::other("boom"));
        assert_eq!(error.to_string(), "the file operation failed: boom");
    }
}
