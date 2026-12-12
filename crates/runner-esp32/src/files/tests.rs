use alloc::format;
use alloc::string::ToString;

use super::*;
use crate::memory::ram_flash::RamFlash;

const PAGES: usize = 48;

fn files() -> (FlashFiles<RamFlash>, RamFlash) {
    let flash = RamFlash::new(PAGES);
    (FlashFiles::new(flash.clone()).unwrap(), flash)
}

fn path(text: &str) -> FilePath {
    FilePath::parse(text).unwrap()
}

fn folder(text: &str) -> Folder {
    Folder::parse(text).unwrap()
}

fn text_of(length: usize) -> String {
    (0..length)
        .map(|index| (b'a' + (index % 26) as u8) as char)
        .collect()
}

async fn read(files: &FlashFiles<RamFlash>, text: &str) -> anyhow::Result<String> {
    Ok(String::from_utf8(files.read(&path(text)).await?).unwrap())
}

async fn write(files: &FlashFiles<RamFlash>, text: &str, content: &str) {
    files.write(&path(text), content).await.unwrap();
}

async fn stored_keys(files: &FlashFiles<RamFlash>) -> Vec<String> {
    let mut map = files.map.lock().await;
    keys(&mut map).await.unwrap().into_iter().collect()
}

async fn store_raw(files: &FlashFiles<RamFlash>, key: &str, value: &[u8]) {
    let mut map = files.map.lock().await;
    store(&mut map, key, value).await.unwrap();
}

async fn listed(files: &FlashFiles<RamFlash>, text: &str) -> Vec<(String, EntryKind)> {
    let entries = files.list(&folder(text)).await.unwrap();
    entries
        .into_iter()
        .map(|entry| (entry.name, entry.kind))
        .collect()
}

fn file(name: &str, bytes: u64) -> (String, EntryKind) {
    (name.to_string(), EntryKind::File { bytes })
}

fn subfolder(name: &str) -> (String, EntryKind) {
    (name.to_string(), EntryKind::Folder)
}

#[test]
fn holds_files_of_16_kib_and_reads_out_8_kib() {
    assert_eq!(
        files().0.limits(),
        FileLimits {
            max_file_bytes: 16_384,
            max_read_bytes: 8192
        }
    );
}

#[test]
fn a_partition_of_one_page_is_refused() {
    let error = FlashFiles::new(RamFlash::new(1)).err().unwrap();
    assert_eq!(
        error.to_string(),
        "the files partition does not suit a map: RangeTooSmall"
    );
}

#[test]
fn a_partition_too_large_to_address_is_refused() {
    assert!(FlashFiles::new(RamFlash::with_capacity(usize::MAX)).is_err());
}

#[tokio::test]
async fn a_written_file_is_read_back_whole_at_every_size() {
    let (files, _) = files();
    for length in [0, 1, CHUNK_BYTES, CHUNK_BYTES + 1, LIMITS.max_file_bytes] {
        let content = text_of(length);
        write(&files, "site/page.html", &content).await;
        assert_eq!(read(&files, "site/page.html").await.unwrap(), content);
    }
}

#[tokio::test]
async fn rewriting_keeps_only_the_new_chunks() {
    let (files, _) = files();
    write(&files, "a", &text_of(3 * CHUNK_BYTES)).await;
    write(&files, "a", &text_of(CHUNK_BYTES + 1)).await;
    let expected = ["a", &chunk_key("a", 1, 0), &chunk_key("a", 1, 1)];
    assert_eq!(stored_keys(&files).await, expected);
}

#[tokio::test]
async fn files_survive_a_restart() {
    let (files, flash) = files();
    write(&files, "a.txt", "kept").await;
    let restarted = FlashFiles::new(flash).unwrap();
    assert_eq!(read(&restarted, "a.txt").await.unwrap(), "kept");
}

#[tokio::test]
async fn a_missing_file_cannot_be_read_or_deleted() {
    let (files, _) = files();
    assert_eq!(
        read(&files, "a").await.unwrap_err().to_string(),
        "no such file"
    );
    let error = files.delete(&path("a")).await.unwrap_err();
    assert_eq!(error.to_string(), "no such file");
}

#[tokio::test]
async fn deleting_removes_the_file_and_its_chunks() {
    let (files, _) = files();
    write(&files, "a", &text_of(2 * CHUNK_BYTES)).await;
    write(&files, "b", "x").await;
    files.delete(&path("a")).await.unwrap();
    assert!(read(&files, "a").await.is_err());
    assert_eq!(stored_keys(&files).await, ["b", &chunk_key("b", 0, 0)]);
}

#[tokio::test]
async fn lists_files_with_sizes_and_folders_once() {
    let (files, _) = files();
    write(&files, "index.html", "12345").await;
    write(&files, "site/a.html", "").await;
    write(&files, "site/css/b.css", "x").await;
    write(&files, "sitemap.xml", "x").await;
    assert_eq!(
        listed(&files, "").await,
        [
            file("index.html", 5),
            file("sitemap.xml", 1),
            subfolder("site")
        ]
    );
    assert_eq!(
        listed(&files, "site").await,
        [file("a.html", 0), subfolder("css")]
    );
}

#[tokio::test]
async fn an_empty_top_folder_lists_nothing_and_a_missing_folder_is_an_error() {
    let (files, _) = files();
    assert!(listed(&files, "").await.is_empty());
    write(&files, "site/a.html", "").await;
    let error = files.list(&folder("sit")).await.unwrap_err();
    assert_eq!(error.to_string(), "no such folder");
}

#[tokio::test]
async fn a_folder_goes_with_its_last_file() {
    let (files, _) = files();
    write(&files, "site/a.html", "").await;
    files.delete(&path("site/a.html")).await.unwrap();
    assert!(listed(&files, "").await.is_empty());
}

#[tokio::test]
async fn a_file_cannot_take_a_folders_place_or_hold_files() {
    let (files, _) = files();
    write(&files, "site/a.html", "").await;
    let error = files.write(&path("site"), "x").await.unwrap_err();
    assert_eq!(error.to_string(), "this is a folder, not a file");
    let error = files.write(&path("site/a.html/b"), "x").await.unwrap_err();
    assert_eq!(error.to_string(), "a part of the path is not a folder");
    write(&files, "sitex", "a sibling sharing the start is fine").await;
}

#[tokio::test]
async fn sweeping_removes_the_chunks_no_header_owns() {
    let (files, _) = files();
    write(&files, "a", &text_of(CHUNK_BYTES + 1)).await;
    for key in [
        chunk_key("a", 0, 2),
        chunk_key("a", 1, 0),
        chunk_key("gone", 0, 0),
        "b\u{1}damaged".to_string(),
    ] {
        store_raw(&files, &key, b"x").await;
    }
    assert_eq!(files.sweep().await.unwrap(), 4);
    let expected = ["a", &chunk_key("a", 0, 0), &chunk_key("a", 0, 1)];
    assert_eq!(stored_keys(&files).await, expected);
    assert_eq!(files.sweep().await.unwrap(), 0);
}

#[tokio::test]
async fn a_damaged_header_cannot_be_read_is_not_listed_and_can_be_overwritten() {
    let (files, _) = files();
    store_raw(&files, "a", b"bad").await;
    let error = read(&files, "a").await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the file's header is damaged; delete the file"
    );
    assert!(listed(&files, "").await.is_empty());
    write(&files, "a", "fixed").await;
    assert_eq!(read(&files, "a").await.unwrap(), "fixed");
}

#[tokio::test]
async fn a_missing_chunk_is_reported() {
    let (files, _) = files();
    let header = Header {
        generation: 0,
        bytes: 1,
    };
    store_raw(&files, "a", &header.encode()).await;
    let error = read(&files, "a").await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "a part of the file is missing; write it again"
    );
}

#[tokio::test]
async fn a_full_flash_refuses_a_write_and_leaves_no_chunks_behind() {
    let files = FlashFiles::new(RamFlash::new(3)).unwrap();
    write(&files, "small", "x").await;
    let error = files
        .write(&path("big"), &text_of(LIMITS.max_file_bytes))
        .await;
    assert_eq!(
        error.unwrap_err().to_string(),
        "the files' flash is full; delete a file first"
    );
    assert_eq!(
        stored_keys(&files).await,
        ["small", &chunk_key("small", 0, 0)]
    );
}

#[tokio::test]
async fn every_failed_read_is_reported() {
    let (files, flash) = files();
    write(&files, "site/a", &text_of(2 * CHUNK_BYTES)).await;
    for reads in 0.. {
        flash.fail_after_reads(reads);
        let results = [
            files.read(&path("site/a")).await.map(drop),
            files.list(&folder("site")).await.map(drop),
            files.sweep().await.map(drop),
        ];
        flash.heal();
        if results.iter().all(Result::is_ok) {
            break;
        }
        // The map's listing skips a page it cannot read, so a folder can look missing.
        for error in results.into_iter().filter_map(Result::err) {
            let error = error.to_string();
            let reported = error.starts_with("the files' flash failed: Storage");
            assert!(reported || error == "no such folder", "{error}");
        }
    }
}

#[tokio::test]
async fn every_failed_write_leaves_the_old_file_whole() {
    let (files, flash) = files();
    let old = text_of(2 * CHUNK_BYTES);
    let new = text_of(3 * CHUNK_BYTES);
    for writes in 0.. {
        write(&files, "a", &old).await;
        flash.fail_after_writes(writes);
        let written = files.write(&path("a"), &new).await;
        flash.heal();
        let restarted = FlashFiles::new(flash.clone()).unwrap();
        restarted.sweep().await.unwrap();
        if written.is_ok() {
            assert_eq!(read(&restarted, "a").await.unwrap(), new);
            break;
        }
        assert_eq!(read(&restarted, "a").await.unwrap(), old, "{writes} writes");
        assert_eq!(stored_keys(&restarted).await.len(), 3, "{writes} writes");
    }
}

#[tokio::test]
async fn every_failed_delete_leaves_the_file_or_removes_it_whole() {
    let (files, flash) = files();
    let content = text_of(2 * CHUNK_BYTES);
    for writes in 0.. {
        write(&files, "a", &content).await;
        flash.fail_after_writes(writes);
        let deleted = files.delete(&path("a")).await;
        flash.heal();
        files.sweep().await.unwrap();
        match read(&files, "a").await {
            Ok(text) => assert_eq!(text, content),
            Err(_) => assert!(stored_keys(&files).await.is_empty()),
        }
        if deleted.is_ok() {
            break;
        }
    }
}

#[tokio::test]
async fn a_corrupted_flash_is_erased_and_a_sound_one_kept() {
    let (files, flash) = files();
    write(&files, "a", "one").await;
    assert!(!files.erase_if_corrupted().await.unwrap());
    flash.fill_with_zeros();
    assert!(files.erase_if_corrupted().await.unwrap());
    write(&files, "b", "two").await;
    assert_eq!(listed(&files, "").await, [file("b", 3)]);
}

#[tokio::test]
async fn a_corrupted_flash_that_cannot_be_erased_is_an_error() {
    let (files, flash) = files();
    write(&files, "a", "one").await;
    flash.fill_with_zeros();
    flash.fail_writes();
    assert!(files.erase_if_corrupted().await.is_err());
}

#[tokio::test]
async fn a_flash_that_cannot_be_read_is_not_erased() {
    let (files, flash) = files();
    flash.fail_after_reads(0);
    assert!(files.erase_if_corrupted().await.is_err());
}

#[test]
fn the_longest_chunk_key_and_a_chunk_fit_the_buffer() {
    let key = chunk_key(
        &"p".repeat(MAX_PATH_BYTES),
        1,
        LIMITS.max_file_bytes / CHUNK_BYTES,
    );
    assert!(
        2 + key.len() + CHUNK_BYTES <= BUFFER_BYTES,
        "{}",
        format!("{key:?}")
    );
}
