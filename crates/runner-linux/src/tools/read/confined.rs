use std::fs::File;
use std::io::{BufReader, ErrorKind};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, anyhow, bail};

use super::folder::Folder;
use super::listing::read_listing;
use crate::tools::lines::{LineWindow, read_window};

pub struct ConfinedFolder {
    root: PathBuf,
}

impl Folder for ConfinedFolder {
    fn read(&self, path: &str, window: LineWindow) -> anyhow::Result<String> {
        let target = self.resolve(path)?;
        let metadata = std::fs::metadata(&target).map_err(describe)?;
        if metadata.is_dir() {
            read_listing(&target, window)
        } else if metadata.is_file() {
            let file = File::open(&target).map_err(describe)?;
            read_window(BufReader::new(file), window)
        } else {
            bail!("this is neither a regular file nor a folder")
        }
    }
}

impl ConfinedFolder {
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("opening the read folder {}", root.display()))?;
        if !root.is_dir() {
            bail!("the read folder {} is not a folder", root.display());
        }
        Ok(Self { root })
    }

    fn resolve(&self, path: &str) -> anyhow::Result<PathBuf> {
        if !stays_inside(Path::new(path)) {
            bail!("the path leads outside the folder");
        }
        let resolved = self.root.join(path).canonicalize().map_err(describe)?;
        if !resolved.starts_with(&self.root) {
            bail!("the path leads outside the folder");
        }
        Ok(resolved)
    }
}

// Checked before touching the disk, so the agent cannot learn whether a path outside exists.
fn stays_inside(path: &Path) -> bool {
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => match depth.checked_sub(1) {
                Some(parent) => depth = parent,
                None => return false,
            },
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

fn describe(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::NotFound => anyhow!("no such file or folder"),
        ErrorKind::NotADirectory => anyhow!("a part of the path is not a folder"),
        ErrorKind::PermissionDenied => anyhow!("permission denied"),
        _ => anyhow!("cannot open the path: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;

    use tempfile::TempDir;

    use super::*;

    const ALL: LineWindow = LineWindow {
        offset: 1,
        limit: 100,
    };

    struct Fixture {
        folder: ConfinedFolder,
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
        let folder = ConfinedFolder::open(root.path()).unwrap();
        Fixture {
            folder,
            root,
            outside,
        }
    }

    impl Fixture {
        fn read(&self, path: &str) -> anyhow::Result<String> {
            self.folder.read(path, ALL)
        }

        fn error(&self, path: &str) -> String {
            self.read(path).unwrap_err().to_string()
        }
    }

    fn forbid(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    #[test]
    fn unreadable_file_is_permission_denied() {
        let fixture = fixture();
        forbid(&fixture.root.path().join("top.txt"));
        assert_eq!(fixture.error("top.txt"), "permission denied");
    }

    #[test]
    fn unreadable_folder_is_permission_denied() {
        let fixture = fixture();
        let sub = fixture.root.path().join("sub");
        forbid(&sub);
        let error = fixture.error("sub");
        std::fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        assert!(error.contains("Permission denied"), "{error}");
    }

    #[test]
    fn reads_a_file() {
        assert_eq!(fixture().read("top.txt").unwrap(), "     1\ttop\n");
    }

    #[test]
    fn reads_a_nested_file() {
        assert_eq!(fixture().read("sub/inner.txt").unwrap(), "     1\tinner\n");
    }

    #[test]
    fn reads_part_of_a_file() {
        let fixture = fixture();
        std::fs::write(fixture.root.path().join("many"), "a\nb\nc\n").unwrap();
        let window = LineWindow {
            offset: 2,
            limit: 1,
        };
        assert_eq!(
            fixture.folder.read("many", window).unwrap(),
            "     2\tb\n(more follows: continue at offset 3)\n"
        );
    }

    #[test]
    fn empty_path_lists_the_folder() {
        assert_eq!(
            fixture().read("").unwrap(),
            "     1\tsub/\n     2\ttop.txt\n"
        );
    }

    #[test]
    fn dot_lists_the_folder() {
        assert_eq!(
            fixture().read(".").unwrap(),
            "     1\tsub/\n     2\ttop.txt\n"
        );
    }

    #[test]
    fn lists_a_subfolder() {
        assert_eq!(fixture().read("sub/").unwrap(), "     1\tinner.txt\n");
    }

    #[test]
    fn parent_steps_that_stay_inside_are_allowed() {
        assert_eq!(fixture().read("sub/../top.txt").unwrap(), "     1\ttop\n");
    }

    #[test]
    fn parent_of_the_folder_is_rejected() {
        assert_eq!(fixture().error(".."), "the path leads outside the folder");
    }

    #[test]
    fn climbing_out_to_a_sibling_is_rejected() {
        assert_eq!(
            fixture().error("../secret.txt"),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn climbing_out_through_a_subfolder_is_rejected() {
        assert_eq!(
            fixture().error("sub/../../secret.txt"),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn absolute_paths_outside_are_rejected() {
        let fixture = fixture();
        let secret = fixture.outside.path().join("secret.txt");
        assert_eq!(
            fixture.error(secret.to_str().unwrap()),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn absolute_paths_inside_are_rejected() {
        let fixture = fixture();
        let top = fixture.root.path().join("top.txt");
        assert_eq!(
            fixture.error(top.to_str().unwrap()),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn missing_paths_outside_look_the_same_as_existing_ones() {
        let fixture = fixture();
        for path in [
            "../secret.txt",
            "../missing.txt",
            "../secret.txt/x",
            "/missing",
        ] {
            assert_eq!(fixture.error(path), "the path leads outside the folder");
        }
    }

    #[test]
    fn missing_folders_cannot_be_used_to_climb_out() {
        assert_eq!(
            fixture().error("missing/../../secret.txt"),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn climbing_down_and_back_up_stays_inside() {
        assert!(stays_inside(Path::new("a/b/../../c")));
    }

    #[test]
    fn climbing_one_step_too_far_leaves() {
        assert!(!stays_inside(Path::new("a/b/../../../c")));
    }

    #[test]
    fn dots_stay_inside() {
        assert!(stays_inside(Path::new("./a/./b")));
    }

    #[test]
    fn root_is_rejected() {
        assert_eq!(fixture().error("/"), "the path leads outside the folder");
    }

    #[test]
    fn sibling_folder_sharing_the_name_prefix_is_rejected() {
        let fixture = fixture();
        let root_name = fixture.root.path().file_name().unwrap().to_str().unwrap();
        let sibling = format!("{root_name}-other");
        std::fs::create_dir(fixture.outside.path().join(&sibling)).unwrap();
        assert_eq!(
            fixture.error(&format!("../{sibling}")),
            "the path leads outside the folder"
        );
    }

    #[test]
    fn symlinks_leading_out_are_rejected() {
        let fixture = fixture();
        symlink("../secret.txt", fixture.root.path().join("out")).unwrap();
        assert_eq!(fixture.error("out"), "the path leads outside the folder");
    }

    #[test]
    fn symlinks_inside_are_followed() {
        let fixture = fixture();
        symlink("sub/inner.txt", fixture.root.path().join("shortcut")).unwrap();
        assert_eq!(fixture.read("shortcut").unwrap(), "     1\tinner\n");
    }

    #[test]
    fn missing_files_are_reported() {
        assert_eq!(fixture().error("nope.txt"), "no such file or folder");
    }

    #[test]
    fn files_used_as_folders_are_reported() {
        assert_eq!(
            fixture().error("top.txt/x"),
            "a part of the path is not a folder"
        );
    }

    #[test]
    fn sockets_are_rejected() {
        let fixture = fixture();
        let _socket = UnixListener::bind(fixture.root.path().join("socket")).unwrap();
        assert_eq!(
            fixture.error("socket"),
            "this is neither a regular file nor a folder"
        );
    }

    #[test]
    fn nul_characters_are_rejected() {
        assert!(fixture().read("top.txt\0").is_err());
    }

    #[test]
    fn errors_do_not_reveal_the_folder() {
        let fixture = fixture();
        let root = fixture.root.path().to_str().unwrap().to_owned();
        for path in [
            "nope",
            "..",
            "../secret.txt",
            "top.txt/x",
            "/etc/passwd",
            "a\0",
        ] {
            assert!(!fixture.error(path).contains(&root));
        }
    }

    #[test]
    fn opening_a_missing_folder_fails() {
        let error = ConfinedFolder::open(Path::new("/nonexistent/folder"))
            .err()
            .unwrap();
        assert!(error.to_string().contains("opening the read folder"));
    }

    #[test]
    fn opening_a_file_as_the_folder_fails() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let error = ConfinedFolder::open(file.path()).err().unwrap();
        assert!(error.to_string().contains("is not a folder"));
    }

    #[test]
    fn unexpected_errors_are_described() {
        let error = describe(std::io::Error::other("boom"));
        assert_eq!(error.to_string(), "cannot open the path: boom");
    }
}
