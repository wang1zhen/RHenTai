use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rhentai_core::library::{
    files, image as verification, BookManifest, GalleryMetadata, LibraryStore, TaskState,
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
        let removed = fs::remove_dir_all(&self.base);
        // Windows refuses while a worker still has a file open; a second panic would hide the first.
        if cfg!(unix) && !std::thread::panicking() {
            removed.unwrap();
        }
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
        ..Default::default()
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
    assert!(store.find_books(&books("", None, 0)).unwrap().is_empty());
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
    assert_eq!(
        store.find_books(&books("合成书", None, 0)).unwrap().len(),
        1
    );
    assert!(store.tasks().unwrap().is_empty());
    store
        .set_tags(&id, &["one".into(), " 中文 ".into(), "one".into()])
        .unwrap();
    store.save_progress(SiteKind::Eh, 42, 2, false).unwrap();
    store.save_progress(SiteKind::Ex, 42, 8, false).unwrap();
    drop(store);
    let reopened = LibraryStore::open(&temp.root).unwrap();
    assert_eq!(reopened.local_page(&id, 1).unwrap().0, image);
    assert_eq!(reopened.progress(SiteKind::Eh, 42).unwrap(), Some(2));
    assert_eq!(reopened.progress(SiteKind::Ex, 42).unwrap(), Some(8));
    assert_eq!(
        reopened
            .find_books(&books("", Some("one"), 0))
            .unwrap()
            .len(),
        1
    );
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
    assert!(store.find_books(&books("", None, 0)).unwrap().is_empty());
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
        assert_eq!(reopened.find_books(&books("", None, 0)).unwrap().len(), 1);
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
        assert!(store.find_books(&books("", None, 0)).unwrap().is_empty());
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
        assert!(reopened.find_books(&books("", None, 0)).unwrap().is_empty());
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
    assert!(store.find_books(&books("", None, 0)).unwrap().is_empty());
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
    assert!(rhentai_core::library::gallery_id(SiteKind::Eh, 42, "../outside").is_err());
}

fn books(text: &str, tag: Option<&str>, offset: u32) -> rhentai_core::library::shelf::BookQuery {
    rhentai_core::library::shelf::BookQuery {
        text: text.into(),
        tag: tag.map(Into::into),
        offset,
        ..Default::default()
    }
}

#[test]
fn an_older_library_is_backed_up_then_upgraded_without_losing_anything() {
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = prepared(&store, 42);
    let image = encoded(ImageFormat::Png);
    store.save_page(&id, 1, &image).unwrap();
    store.save_page(&id, 2, &image).unwrap();
    store.finalize(&id).unwrap();
    store.set_tags(&id, &["mine".into()]).unwrap();
    store.save_progress(SiteKind::Eh, 42, 2, false).unwrap();
    drop(store);
    // Back to exactly what version 1 looked like.
    let database = temp.root.join("rhentai.sqlite3");
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection
        .execute_batch(
            "DROP TABLE history; DROP TABLE site_tags;
             ALTER TABLE books DROP COLUMN title_jpn;
             ALTER TABLE progress DROP COLUMN finished;
             ALTER TABLE progress DROP COLUMN updated_at;
             PRAGMA user_version=1;",
        )
        .unwrap();
    drop(connection);

    let store = LibraryStore::open(&temp.root).unwrap();
    let found = store.find_books(&books("", Some("mine"), 0)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].page, Some(2));
    assert_eq!(store.local_page(&id, 1).unwrap().0, image);
    drop(store);
    // The backup is a complete version 1 database, and later starts leave it alone.
    let backup = temp.root.join("rhentai.sqlite3.v1.bak");
    let saved = fs::read(&backup).unwrap();
    let connection = rusqlite::Connection::open(&backup).unwrap();
    let count = |sql: &str| {
        connection
            .query_row(sql, [], |row| row.get::<_, u32>(0))
            .unwrap()
    };
    assert_eq!(count("PRAGMA user_version"), 1);
    assert_eq!(count("SELECT count(*) FROM books"), 1);
    drop(connection);
    drop(LibraryStore::open(&temp.root).unwrap());
    assert_eq!(fs::read(&backup).unwrap(), saved);
}

#[test]
fn a_library_cannot_be_open_twice() {
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    assert!(LibraryStore::open(&temp.root).is_err());
    drop(store);
    LibraryStore::open(&temp.root).unwrap();
}

#[test]
fn books_are_found_by_tags_and_reading_state_and_history_is_kept() {
    use rhentai_core::library::shelf::{BookQuery, Order, ReadState, Visit};
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let image = encoded(ImageFormat::Png);
    for (gid, title, artist) in [(1, "Bee", "ann"), (2, "ant", "bob"), (3, "Cat", "ann")] {
        let id = store.create_task(SiteKind::Eh, gid, "abcdef0123").unwrap();
        let data = GalleryMetadata {
            title: title.into(),
            title_jpn: Some(format!("日本語{gid}")),
            page_count: 1,
            tags: [("artist".to_string(), vec![artist.to_string()])].into(),
            ..metadata(gid)
        };
        store
            .register_pages(&id, &data, &[(1, "1111111111".into())])
            .unwrap();
        store.save_page(&id, 1, &image).unwrap();
        store.finalize(&id).unwrap();
    }
    let titles = |query: BookQuery| {
        let found = store.find_books(&query).unwrap();
        found
            .into_iter()
            .map(|book| book.metadata.title)
            .collect::<Vec<_>>()
    };
    let all = BookQuery::default;
    assert_eq!(titles(all()), ["Cat", "ant", "Bee"]);
    let order = Order::Title;
    assert_eq!(titles(BookQuery { order, ..all() }), ["ant", "Bee", "Cat"]);
    assert_eq!(titles(books("日本語2", None, 0)), ["ant"]);
    assert_eq!(titles(books("bob", None, 0)), ["ant"]);
    assert!(titles(books("artist", None, 0)).is_empty());
    assert_eq!(store.creators().unwrap(), ["artist:ann", "artist:bob"]);
    let site_tag = Some("artist:ann".into());
    assert_eq!(titles(BookQuery { site_tag, ..all() }), ["Cat", "Bee"]);

    store.save_progress(SiteKind::Eh, 1, 1, true).unwrap();
    store.save_progress(SiteKind::Eh, 2, 1, false).unwrap();
    // Opening a finished book again keeps it finished.
    store.save_progress(SiteKind::Eh, 1, 1, false).unwrap();
    for (state, expected) in [
        (ReadState::Unread, "Cat"),
        (ReadState::Reading, "ant"),
        (ReadState::Finished, "Bee"),
    ] {
        let state = Some(state);
        assert_eq!(titles(BookQuery { state, ..all() }), [expected]);
    }
    store
        .refresh_site_tags(SiteKind::Eh, 3, "abcdef0123", &["group:new".into()])
        .unwrap();
    assert_eq!(titles(books("group:new", None, 0)), ["Cat"]);

    let visit = |gid: u64, title: &str| Visit {
        site: SiteKind::Eh,
        gid,
        token: "abcdef0123".into(),
        title: title.into(),
        category: "Manga".into(),
        thumb_url: String::new(),
        page_count: 9,
    };
    for (gid, title) in [(1, "first"), (7, "second"), (1, "first again")] {
        store.record_visit(&visit(gid, title)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let history = store.history("", 0).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].visit.title, "first again");
    assert_eq!((history[0].progress, history[0].finished), (Some(1), true));
    store.forget_history(Some((SiteKind::Eh, 1))).unwrap();
    assert_eq!(store.history("", 0).unwrap().len(), 1);
    store.forget_history(None).unwrap();
    assert!(store.history("", 0).unwrap().is_empty());
    assert_eq!(store.progress(SiteKind::Eh, 1).unwrap(), Some(1));
}

#[test]
fn exported_books_are_complete_archives_and_replace_nothing() {
    use std::io::Read;
    let temp = Temporary::new();
    let store = LibraryStore::open(&temp.root).unwrap();
    let id = prepared(&store, 42);
    let image = encoded(ImageFormat::Png);
    store.save_page(&id, 1, &image).unwrap();
    store.save_page(&id, 2, &image).unwrap();
    store.finalize(&id).unwrap();
    let first = store.export_cbz(&id, &temp.base).unwrap();
    let second = store.export_cbz(&id, &temp.base).unwrap();
    assert!(store.export_cbz(&id, &temp.root).is_err());
    assert_ne!(first, second);
    assert_eq!(first.parent().unwrap(), temp.base);
    let mut archive = zip::ZipArchive::new(fs::File::open(&first).unwrap()).unwrap();
    assert_eq!(archive.len(), 3);
    let mut bytes = Vec::new();
    archive
        .by_name("000002.png")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, image);
    let mut info = String::new();
    archive
        .by_name("ComicInfo.xml")
        .unwrap()
        .read_to_string(&mut info)
        .unwrap();
    assert!(info.contains("<Web>https://e-hentai.org/g/42/abcdef0123/</Web>"));
    // A damaged page is never exported, and nothing half-written stays behind.
    fs::write(
        temp.root.join("galleries").join(&id).join("000002.png"),
        b"x",
    )
    .unwrap();
    assert!(store.export_cbz(&id, &temp.base).is_err());
    let files = fs::read_dir(&temp.base).unwrap().flatten();
    assert_eq!(files.filter(|f| f.path().is_file()).count(), 2);
}
