use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rhentai_core::library::{
    files, gallery_id, image as verification, BookManifest, GalleryMetadata, LibraryStore,
    TaskState,
};
use rhentai_core::site::SiteKind;
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Temporary {
    base: PathBuf,
    root: PathBuf,
}
impl Temporary {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = if Path::new("/tmp/opencode").is_dir() {
            PathBuf::from("/tmp/opencode")
        } else {
            std::env::temp_dir()
        };
        let base = parent.join(format!(
            "rhentai-library-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).unwrap();
        Self {
            root: base.join("library"),
            base,
        }
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).unwrap();
    }
}

fn encoded(format: ImageFormat) -> Vec<u8> {
    let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 3, Rgb([12, 34, 56])));
    let mut writer = Cursor::new(Vec::new());
    image.write_to(&mut writer, format).unwrap();
    writer.into_inner()
}
fn metadata(gid: u64) -> GalleryMetadata {
    GalleryMetadata {
        site: SiteKind::Eh,
        gid,
        token: "abcdef0123".into(),
        title: "../../合成书：不是路径".into(),
        title_jpn: None,
        category: "Test".into(),
        language: Some("Chinese".into()),
        page_count: 2,
    }
}
fn prepared(store: &LibraryStore, gid: u64) -> String {
    let id = store.create_task(SiteKind::Eh, gid, "abcdef0123").unwrap();
    store
        .register_pages(
            &id,
            &metadata(gid),
            &[(1, "1111111111".into()), (2, "2222222222".into())],
        )
        .unwrap();
    id
}
fn fully_downloaded(store: &LibraryStore, gid: u64) -> String {
    let id = prepared(store, gid);
    let bytes = encoded(ImageFormat::Png);
    store.save_page(&id, 1, &bytes).unwrap();
    store.save_page(&id, 2, &bytes).unwrap();
    id
}

#[test]
fn verification_decodes_real_formats_and_rejects_truncation_and_unsupported_content() {
    for format in [
        ImageFormat::Jpeg,
        ImageFormat::Png,
        ImageFormat::Gif,
        ImageFormat::WebP,
    ] {
        let mut bytes = encoded(format);
        let verified = verification::validate(&bytes).unwrap();
        assert_eq!((verified.width, verified.height), (4, 3));
        assert_eq!(verified.size, bytes.len() as u64);
        bytes.truncate(bytes.len() - 2);
        assert!(
            verification::validate(&bytes).is_err(),
            "truncated {format:?} was accepted"
        );
    }
    assert!(verification::validate(b"<html>quota exceeded</html>").is_err());
    assert!(verification::validate(b"\0\0\0\x18ftypavif\0\0\0\0avifmif1").is_err());
    let mut excessive_dimensions = encoded(ImageFormat::Gif);
    excessive_dimensions[6..8].copy_from_slice(&20001u16.to_le_bytes());
    assert!(verification::validate(&excessive_dimensions).is_err());
    let mut animated = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut animated);
        let frame = image::Frame::new(image::RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([0, 0, 0, 255]),
        ));
        encoder.encode_frames([frame.clone(), frame]).unwrap();
    }
    assert!(verification::validate(&animated).is_ok());
    let descriptors: Vec<_> = animated
        .iter()
        .enumerate()
        .filter_map(|(index, byte)| (*byte == b',').then_some(index))
        .collect();
    assert_eq!(descriptors.len(), 2);
    animated.truncate(descriptors[1] + 10);
    animated.push(b';');
    assert!(
        verification::validate(&animated).is_err(),
        "a valid first frame must not hide later-frame truncation"
    );
}

#[test]
fn incomplete_tasks_do_not_enter_library_and_books_tags_progress_survive_reopening() {
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = prepared(&store, 42);
    let image = encoded(ImageFormat::Png);
    store.save_page(&id, 1, &image).unwrap();
    assert!(store.books("", None, 0).unwrap().is_empty());
    assert!(store.finalize(&id).is_err());
    store.save_page(&id, 2, &image).unwrap();
    store.finalize(&id).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&temp.root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(temp.root.join("rhentai.sqlite3"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(temp.root.join("galleries").join(&id).join("000001.png"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    assert_eq!(store.books("合成书", None, 0).unwrap().len(), 1);
    assert!(store.tasks().unwrap().is_empty());
    store
        .set_tags(&id, &["one".into(), " 中文 ".into(), "one".into()])
        .unwrap();
    store.save_progress(SiteKind::Eh, 42, 2).unwrap();
    store.save_progress(SiteKind::Ex, 42, 8).unwrap();
    drop(store);
    let reopened = LibraryStore::open(&temp.root).unwrap();
    assert_eq!(reopened.local_page(&id, 1).unwrap().0, image);
    assert_eq!(reopened.progress(SiteKind::Eh, 42).unwrap(), Some(2));
    assert_eq!(reopened.progress(SiteKind::Ex, 42).unwrap(), Some(8));
    assert_eq!(reopened.books("", Some("one"), 0).unwrap().len(), 1);
    reopened.rename_tag("one", "中文").unwrap();
    assert_eq!(reopened.book_tags(&id).unwrap(), vec!["中文"]);
    reopened.delete_tag("中文").unwrap();
    assert!(reopened.book_tags(&id).unwrap().is_empty());
    for invalid in ["", "\nsecret", "\u{0000}"] {
        assert!(reopened.set_tags(&id, &[invalid.into()]).is_err());
    }
    assert!(reopened.local_page("../../etc/passwd", 1).is_err());
}

#[test]
fn restart_pauses_without_network_and_preserves_valid_pages_but_detects_same_length_damage() {
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = prepared(&store, 42);
    let image = encoded(ImageFormat::Png);
    let page = store.save_page(&id, 1, &image).unwrap();
    store.task_state(&id, TaskState::Downloading, None).unwrap();
    drop(store);
    let store = LibraryStore::open(&temp.root).unwrap();
    assert_eq!(store.tasks().unwrap()[0].state, TaskState::Paused);
    store.recover_task_pages(&id).unwrap();
    assert!(store.pages(&id).unwrap()[0].verified.is_some());
    let partial = temp.root.join(".partial").join(&id);
    let mut damaged = image.clone();
    damaged[20] ^= 1;
    fs::write(partial.join(page.filename().unwrap()), &damaged).unwrap();
    fs::write(partial.join("000002.png"), &image).unwrap();
    fs::write(partial.join("000002.png.part"), b"partial").unwrap();
    fs::write(partial.join("user-note.part"), b"keep me").unwrap();
    store.recover_task_pages(&id).unwrap();
    assert!(store
        .pages(&id)
        .unwrap()
        .iter()
        .all(|page| page.verified.is_none()));
    for file in ["000001.png", "000002.png", "000002.png.part"] {
        assert!(!partial.join(file).exists());
    }
    assert_eq!(
        fs::read(partial.join("user-note.part")).unwrap(),
        b"keep me"
    );
    assert!(store.books("", None, 0).unwrap().is_empty());
}

fn finalizing_fixture(store: &LibraryStore, already_moved: bool) -> String {
    let id = fully_downloaded(store, 42);
    let manifest = BookManifest {
        version: 1,
        id: id.clone(),
        metadata: metadata(42),
        pages: store
            .pages(&id)
            .unwrap()
            .into_iter()
            .map(|page| page.verified.unwrap())
            .collect(),
    };
    files::atomic_write(
        store.root(),
        &Path::new(".partial").join(&id).join("gallery.json"),
        &serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    store.task_state(&id, TaskState::Finalizing, None).unwrap();
    if already_moved {
        fs::rename(
            store.root().join(".partial").join(&id),
            store.root().join("galleries").join(&id),
        )
        .unwrap();
    }
    id
}

#[test]
fn finalizing_repairs_crashes_on_either_side_of_directory_rename() {
    for already_moved in [false, true] {
        let temp = Temporary::new();
        let store = LibraryStore::open(&temp.root).unwrap();
        let id = finalizing_fixture(&store, already_moved);
        drop(store);
        let reopened = LibraryStore::open(&temp.root).unwrap();
        reopened.recover_finalizing().unwrap();
        assert_eq!(reopened.books("", None, 0).unwrap().len(), 1);
        assert!(reopened.tasks().unwrap().is_empty());
        assert_eq!(
            reopened.local_page(&id, 2).unwrap().0,
            encoded(ImageFormat::Png)
        );
    }
}

#[test]
fn cancelling_finalizing_removes_the_actual_directory_and_allows_the_same_download_again() {
    for already_moved in [false, true] {
        let temp = Temporary::new();
        let store = LibraryStore::open(&temp.root).unwrap();
        let id = finalizing_fixture(&store, already_moved);
        store.remove_task(&id).unwrap();
        assert!(store.tasks().unwrap().is_empty());
        assert!(store.books("", None, 0).unwrap().is_empty());
        for folder in [".partial", "galleries", ".trash"] {
            assert!(!store.root().join(folder).join(&id).exists());
        }
        assert_eq!(
            store.create_task(SiteKind::Eh, 42, "abcdef0123").unwrap(),
            id
        );
    }
}

#[test]
fn durable_cancel_wins_over_finalization_on_restart_before_and_after_both_renames() {
    for stage in 0..3 {
        let temp = Temporary::new();
        let store = LibraryStore::open(&temp.root).unwrap();
        let id = finalizing_fixture(&store, stage > 0);
        let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
        connection
            .execute("INSERT INTO trash(id,kind) VALUES(?1,'task')", [&id])
            .unwrap();
        if stage == 2 {
            fs::rename(
                store.root().join("galleries").join(&id),
                store.root().join(".trash").join(&id),
            )
            .unwrap();
        }
        drop(connection);
        drop(store);
        let reopened = LibraryStore::open(&temp.root).unwrap();
        reopened.recover_finalizing().unwrap();
        assert!(reopened.tasks().unwrap().is_empty());
        assert!(reopened.books("", None, 0).unwrap().is_empty());
        for folder in [".partial", "galleries", ".trash"] {
            assert!(!reopened.root().join(folder).join(&id).exists());
        }
        assert_eq!(
            reopened
                .create_task(SiteKind::Eh, 42, "abcdef0123")
                .unwrap(),
            id
        );
    }
}

#[test]
fn recovery_recreates_a_missing_partial_directory_and_invalidates_its_lost_verified_pages() {
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = fully_downloaded(&store, 42);
    store.task_state(&id, TaskState::Downloading, None).unwrap();
    fs::remove_dir_all(store.root().join(".partial").join(&id)).unwrap();
    drop(store);
    let reopened = LibraryStore::open(&temp.root).unwrap();
    reopened.recover_finalizing().unwrap();
    assert_eq!(reopened.tasks().unwrap()[0].state, TaskState::Paused);
    assert!(reopened.root().join(".partial").join(&id).is_dir());
    assert!(reopened
        .pages(&id)
        .unwrap()
        .iter()
        .all(|page| page.verified.is_none()));
    for page in [1, 2] {
        reopened
            .save_page(&id, page, &encoded(ImageFormat::Png))
            .unwrap();
    }
    reopened.finalize(&id).unwrap();
    assert_eq!(
        reopened.local_page(&id, 1).unwrap().0,
        encoded(ImageFormat::Png)
    );
}

#[test]
fn deletion_and_cancel_are_confined_and_interrupted_deletion_is_recoverable() {
    let temp = Temporary::new();
    let outside = temp.base.join("user-notes.txt");
    fs::write(&outside, b"keep me").unwrap();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = fully_downloaded(&store, 42);
    store.finalize(&id).unwrap();
    store.set_tags(&id, &["favorite".into()]).unwrap();
    // Simulate termination after deletion intent and rename, before final DB/file cleanup.
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection
        .execute("UPDATE books SET deleting=1 WHERE id=?1", [&id])
        .unwrap();
    connection
        .execute("INSERT INTO trash(id,kind) VALUES(?1,'book')", [&id])
        .unwrap();
    fs::rename(
        temp.root.join("galleries").join(&id),
        temp.root.join(".trash").join(&id),
    )
    .unwrap();
    drop(connection);
    drop(store);
    let store = LibraryStore::open(&temp.root).unwrap();
    store.recover_trash().unwrap();
    assert!(store.books("", None, 0).unwrap().is_empty());
    assert!(!temp.root.join(".trash").join(&id).exists());
    assert_eq!(fs::read(outside).unwrap(), b"keep me");
    let task = fully_downloaded(&store, 43);
    store.remove_task(&task).unwrap();
    assert!(store.tasks().unwrap().is_empty());
    assert!(!temp.root.join(".partial").join(&task).exists());
    assert!(store.remove_task("../user-notes.txt").is_err());
}

#[test]
fn refuses_unrelated_nonempty_directories_and_unknown_database_versions() {
    let temp = Temporary::new();
    fs::create_dir(&temp.root).unwrap();
    fs::write(temp.root.join("notes.txt"), b"keep me").unwrap();
    assert!(LibraryStore::open(&temp.root).is_err());
    assert_eq!(fs::read(temp.root.join("notes.txt")).unwrap(), b"keep me");
    fs::remove_file(temp.root.join("notes.txt")).unwrap();
    for name in [".DS_Store", "desktop.ini", "Thumbs.db", ".directory"] {
        fs::write(temp.root.join(name), b"platform metadata, keep me").unwrap();
    }
    let store = LibraryStore::open(&temp.root).unwrap();
    for name in [".DS_Store", "desktop.ini", "Thumbs.db", ".directory"] {
        assert_eq!(
            fs::read(temp.root.join(name)).unwrap(),
            b"platform metadata, keep me"
        );
    }
    drop(store);
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection.pragma_update(None, "user_version", 99).unwrap();
    drop(connection);
    assert!(LibraryStore::open(&temp.root).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_partial_page_gallery_and_database_symlinks_without_touching_targets() {
    use std::os::unix::fs::symlink;
    let temp = Temporary::new();
    let outside = temp.base.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("notes"), b"keep me").unwrap();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = prepared(&store, 42);
    let partial = temp.root.join(".partial").join(&id);
    fs::remove_dir(&partial).unwrap();
    symlink(&outside, &partial).unwrap();
    assert!(store.save_page(&id, 1, &encoded(ImageFormat::Png)).is_err());
    assert!(!outside.join("000001.png").exists());
    fs::remove_file(&partial).unwrap();
    fs::create_dir(&partial).unwrap();
    symlink(outside.join("notes"), partial.join("000001.png")).unwrap();
    assert!(store.save_page(&id, 1, &encoded(ImageFormat::Png)).is_err());
    fs::remove_file(partial.join("000001.png")).unwrap();
    for page in [1, 2] {
        store
            .save_page(&id, page, &encoded(ImageFormat::Png))
            .unwrap();
    }
    store.finalize(&id).unwrap();
    let completed = temp.root.join("galleries").join(&id);
    fs::rename(&completed, temp.base.join("saved-book")).unwrap();
    symlink(&outside, &completed).unwrap();
    assert!(store.local_page(&id, 1).is_err());
    assert!(store.remove_book(&id).is_err());
    assert_eq!(fs::read(outside.join("notes")).unwrap(), b"keep me");
    assert!(files::child(store.root(), Path::new("../outside/notes")).is_err());
    drop(store);
    let other = temp.base.join("other-library");
    fs::create_dir(&other).unwrap();
    symlink(outside.join("notes"), other.join("rhentai.sqlite3")).unwrap();
    assert!(LibraryStore::open(&other).is_err());
    assert_eq!(fs::read(outside.join("notes")).unwrap(), b"keep me");
    assert!(gallery_id(SiteKind::Eh, 42, "../outside").is_err());
}
