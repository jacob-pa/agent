use std::fs::DirEntry;
use std::io::Cursor;
use std::path::Path;

use crate::tools::lines::{LineWindow, read_window};

const MAX_ENTRIES: usize = 10_000;

pub fn read_listing(folder: &Path, window: LineWindow) -> anyhow::Result<String> {
    let names = entry_names(folder)?;
    if names.is_empty() {
        return Ok("(empty folder)".into());
    }
    read_window(Cursor::new(names.join("\n")), window)
}

fn entry_names(folder: &Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        if names.len() == MAX_ENTRIES {
            names.sort();
            names.push(format!("(only the first {MAX_ENTRIES} entries are shown)"));
            return Ok(names);
        }
        names.push(display_name(&entry?));
    }
    names.sort();
    Ok(names)
}

fn display_name(entry: &DirEntry) -> String {
    let name = entry.file_name().to_string_lossy().replace('\n', "\\n");
    match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
        true => format!("{name}/"),
        false => name,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn listing(path: &Path, offset: usize, limit: usize) -> String {
        read_listing(path, LineWindow { offset, limit }).unwrap()
    }

    #[test]
    fn lists_sorted_names_with_folders_marked() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("b.txt"), "").unwrap();
        std::fs::create_dir(root.path().join("a")).unwrap();
        std::fs::write(root.path().join("c"), "").unwrap();
        assert_eq!(
            listing(root.path(), 1, 100),
            "     1\ta/\n     2\tb.txt\n     3\tc\n"
        );
    }

    #[test]
    fn empty_folder_says_so() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(listing(root.path(), 1, 100), "(empty folder)");
    }

    #[test]
    fn listing_can_be_read_in_parts() {
        let root = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(root.path().join(name), "").unwrap();
        }
        assert_eq!(
            listing(root.path(), 2, 1),
            "     2\tb\n(more follows: continue at offset 3)\n"
        );
    }

    #[test]
    fn newlines_in_names_are_escaped() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a\nb"), "").unwrap();
        assert_eq!(listing(root.path(), 1, 100), "     1\ta\\nb\n");
    }

    #[test]
    fn symlinks_to_folders_are_not_marked() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("d")).unwrap();
        std::os::unix::fs::symlink("d", root.path().join("link")).unwrap();
        assert_eq!(listing(root.path(), 1, 100), "     1\td/\n     2\tlink\n");
    }

    #[test]
    fn large_folders_are_capped() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..=MAX_ENTRIES {
            std::fs::write(root.path().join(format!("{index:05}")), "").unwrap();
        }
        let output = listing(root.path(), MAX_ENTRIES + 1, 1);
        assert_eq!(
            output,
            format!(
                "{:>6}\t(only the first {MAX_ENTRIES} entries are shown)\n",
                MAX_ENTRIES + 1
            )
        );
    }
}
