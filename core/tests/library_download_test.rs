#![cfg(feature = "test-http-origin")]

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rhentai_core::library::{download::LibraryService, LibraryStore};
use rhentai_core::site::{SiteClient, SiteClientConfig, SiteKind};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
    task::{JoinHandle, JoinSet},
};

const NORMAL: usize = 0;
const RETRY: usize = 1;
const TRUNCATED_BODY: usize = 2;
const BAD_IMAGE: usize = 3;
const HTML: usize = 4;
const QUOTA: usize = 5;
const REDIRECT: usize = 6;
const AVIF: usize = 7;
const CHALLENGE: usize = 8;
const QUOTA_LINK: usize = 9;
const WRONG_PAGE: usize = 10;

struct Temporary {
    base: PathBuf,
    root: PathBuf,
}
impl Temporary {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = if Path::new("/tmp/opencode").is_dir() {
            PathBuf::from("/tmp/opencode")
        } else {
            std::env::temp_dir()
        };
        let base = parent.join(format!(
            "rhentai-download-{}-{}-{}",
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

struct Web {
    origin: String,
    mode: AtomicUsize,
    hold_from: AtomicU32,
    gate: watch::Sender<bool>,
    activity: watch::Sender<u64>,
    requests: Mutex<Vec<String>>,
    images: Mutex<HashMap<(u64, u32), usize>>,
    active: AtomicUsize,
    maximum: AtomicUsize,
    png: Vec<u8>,
}
struct Active(Arc<Web>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.activity.send_modify(|n| *n += 1);
    }
}
struct Server {
    web: Arc<Web>,
    task: JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.web.gate.send_replace(true);
        self.task.abort();
    }
}
impl Server {
    async fn new(mode: usize, hold_from: u32) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 3, Rgb([12, 34, 56])))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let (gate, _) = watch::channel(false);
        let (activity, _) = watch::channel(0);
        let web = Arc::new(Web {
            origin,
            mode: AtomicUsize::new(mode),
            hold_from: AtomicU32::new(hold_from),
            gate,
            activity,
            requests: Mutex::new(Vec::new()),
            images: Mutex::new(HashMap::new()),
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
            png: png.into_inner(),
        });
        let serve = Arc::clone(&web);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => { let (socket, _) = result.unwrap(); connections.spawn(connection(socket, Arc::clone(&serve))); }
                    Some(result) = connections.join_next() => { result.unwrap(); }
                }
            }
        });
        Self { web, task }
    }
    fn client(&self) -> Arc<SiteClient> {
        Arc::new(
            SiteClient::new(SiteClientConfig {
                test_origin: Some(self.web.origin.parse().unwrap()),
                min_html_interval: Duration::ZERO,
                read_max_retries: 0,
                request_timeout: Duration::from_secs(2),
                ..SiteClientConfig::default()
            })
            .unwrap(),
        )
    }
    fn count(&self, gid: u64, page: u32) -> usize {
        *self
            .web
            .images
            .lock()
            .unwrap()
            .get(&(gid, page))
            .unwrap_or(&0)
    }
    fn requests(&self) -> usize {
        self.web.requests.lock().unwrap().len()
    }
    fn release(&self) {
        self.web.gate.send_replace(true);
    }
    async fn wait_images(&self, count: usize) {
        let mut activity = self.web.activity.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.web.images.lock().unwrap().values().sum::<usize>() >= count {
                    return;
                }
                activity.changed().await.unwrap();
            }
        })
        .await
        .expect("image barrier did not reach expected concurrency");
    }
    async fn wait_disconnected(&self) {
        let mut activity = self.web.activity.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.web.active.load(Ordering::SeqCst) > 0 {
                activity.changed().await.unwrap();
            }
        })
        .await
        .expect("cancelled HTTP requests did not disconnect");
    }
}

async fn connection(mut socket: tokio::net::TcpStream, web: Arc<Web>) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if socket.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        request.push(byte[0]);
        assert!(request.len() < 16384);
    }
    let request = String::from_utf8(request).unwrap();
    let target = request
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    web.requests.lock().unwrap().push(target.into());
    let url = url::Url::parse(&format!("http://fixture{target}")).unwrap();
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let mut status = 200;
    let mut content_type = "text/html";
    let mut extra = String::new();
    let body;
    let mut declared = None;
    if parts.first() == Some(&"g") {
        let gid = parts[1].parse::<u64>().unwrap();
        let thumb_page = url
            .query_pairs()
            .find(|(key, _)| key == "p")
            .map_or(0, |(_, value)| value.parse::<u32>().unwrap());
        let mut thumbnails = String::new();
        for page in (thumb_page * 2 + 1)..=(thumb_page * 2 + 2).min(5) {
            thumbnails += &format!("<a href=\"https://e-hentai.org/s/{page:010x}/{gid}-{page}\"><img src=\"https://ehgt.org/thumb.jpg\"></a>");
        }
        let pagination: String = (0..3)
            .map(|page| {
                format!(
                    "<td class=\"{}\"><a href=\"?p={page}\">{}</a></td>",
                    if page == thumb_page { "ptds" } else { "" },
                    page + 1
                )
            })
            .collect();
        body = format!("<html><h1 id=gn>Fixture {gid}</h1><table id=gdd><tr><td class=gdt1>Length:</td><td class=gdt2>5 pages</td></tr></table><table class=ptt><tr>{pagination}</tr></table><div id=gdt>{thumbnails}</div></html>").into_bytes();
    } else if parts.first() == Some(&"s") {
        let (gid, page) = parts[2].split_once('-').unwrap();
        let displayed_page = if web.mode.load(Ordering::SeqCst) == WRONG_PAGE && page == "2" {
            "1"
        } else {
            page
        };
        let image = if web.mode.load(Ordering::SeqCst) == QUOTA_LINK {
            format!("{}/g/509.gif", web.origin)
        } else {
            format!("{}/image/{gid}/{page}", web.origin)
        };
        body = format!("<html><div id=i2><div class=sn><div><span>{displayed_page}</span>/<span>5</span></div></div></div><img id=img src=\"{image}\" style=\"width:4px;height:3px\"><a id=loadfail onclick=\"return nl('refresh')\">reload</a></html>").into_bytes();
    } else if parts.first() == Some(&"image") || parts.first() == Some(&"images") {
        assert!(
            !request.to_ascii_lowercase().contains("cookie:"),
            "image request leaked authentication cookies"
        );
        let gid = parts[1].parse::<u64>().unwrap();
        let page = parts[2].trim_end_matches(".gif").parse::<u32>().unwrap();
        let attempt = {
            let mut images = web.images.lock().unwrap();
            let count = images.entry((gid, page)).or_default();
            *count += 1;
            *count
        };
        let active = web.active.fetch_add(1, Ordering::SeqCst) + 1;
        web.maximum.fetch_max(active, Ordering::SeqCst);
        let _active = Active(Arc::clone(&web));
        web.activity.send_modify(|n| *n += 1);
        if web.hold_from.load(Ordering::SeqCst) > 0 && page >= web.hold_from.load(Ordering::SeqCst)
        {
            let mut gate = web.gate.subscribe();
            while !*gate.borrow() {
                let mut byte = [0];
                tokio::select! {
                    _ = gate.changed() => {},
                    _ = socket.read(&mut byte) => return,
                }
            }
        }
        content_type = "image/png";
        let mode = web.mode.load(Ordering::SeqCst);
        if page != 2 {
            body = web.png.clone();
        } else {
            match mode {
                RETRY if attempt == 1 => {
                    status = 503;
                    body = Vec::new();
                }
                TRUNCATED_BODY => {
                    declared = Some(web.png.len() + 10);
                    body = web.png.clone();
                }
                BAD_IMAGE => {
                    let mut bytes = Cursor::new(Vec::new());
                    DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 3, Rgb([1, 2, 3])))
                        .write_to(&mut bytes, ImageFormat::Jpeg)
                        .unwrap();
                    body = bytes.into_inner()[..10].to_vec();
                    content_type = "image/jpeg";
                }
                HTML => {
                    body = b"<html>expired image link</html>".to_vec();
                    content_type = "text/html";
                }
                QUOTA => {
                    body = b"You have exceeded your image viewing limits".to_vec();
                    content_type = "text/plain";
                }
                REDIRECT => {
                    status = 302;
                    extra = "Location: http://evil.example/leak\r\n".into();
                    body = Vec::new();
                }
                AVIF => {
                    body = b"\0\0\0\x18ftypavif\0\0\0\0avifmif1".to_vec();
                    content_type = "image/avif";
                }
                CHALLENGE => {
                    status = 403;
                    body = b"Attention Required! | Cloudflare".to_vec();
                    content_type = "text/html";
                }
                _ => {
                    body = web.png.clone();
                }
            }
        }
    } else {
        status = 404;
        body = Vec::new();
    }
    let header = format!("HTTP/1.1 {status} Fixture\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", declared.unwrap_or(body.len()));
    if socket.write_all(header.as_bytes()).await.is_ok() {
        let _ = socket.write_all(&body).await;
    }
}

async fn ready(service: &LibraryService) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !service.status().unwrap().ready {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn until(service: &LibraryService, condition: impl Fn(&LibraryService) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if condition(service) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "task did not settle: {:?}, status={:?}",
            service.tasks(),
            service.status()
        )
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completes_with_three_image_requests_in_parallel_then_reads_offline_with_no_site_client() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let client = server.client();
    client.set_cookies(serde_json::from_value(json!([
        {"name":"ipb_member_id","value":"100","domain":"e-hentai.org","path":"/","secure":true},
        {"name":"ipb_pass_hash","value":"SYNTH_SECRET","domain":"e-hentai.org","path":"/","secure":true}
    ])).unwrap()).unwrap();
    let service = LibraryService::open(&temp.root, client).unwrap();
    ready(&service).await;
    let id = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    assert_eq!(server.web.active.load(Ordering::SeqCst), 3);
    assert!(service
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    server.release();
    until(&service, |s| {
        s.store().find_books(&books("", None, 0)).unwrap().len() == 1 && !s.status().unwrap().busy
    })
    .await;
    assert_eq!(server.web.maximum.load(Ordering::SeqCst), 3);
    for page in 1..=5 {
        assert_eq!(server.count(42, page), 1);
    }
    let png = server.web.png.clone();
    drop(server);
    let (bytes, record) = service.store().local_page(&id, 5).unwrap();
    assert_eq!(bytes, png);
    assert_eq!((record.image.width, record.image.height), (4, 3));
    service.close().await.unwrap();
    drop(service);
    let local = LibraryStore::open(&temp.root).unwrap();
    assert_eq!(local.local_page(&id, 1).unwrap().0, png);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pauses_and_restarts_without_network_then_resumes_skipping_verified_pages_and_clearing_parts(
) {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 2).await;
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    let id = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    until(&service, |s| s.tasks().unwrap()[0].verified_pages >= 1).await;
    service.pause(&id).unwrap();
    until(&service, |s| {
        s.tasks().unwrap()[0].state == "paused" && !s.status().unwrap().busy
    })
    .await;
    server.wait_disconnected().await;
    let requests = server.requests();
    fs::write(
        temp.root.join(".partial").join(&id).join("000002.png.part"),
        b"interrupted",
    )
    .unwrap();
    service.close().await.unwrap();
    drop(service);
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    assert_eq!(server.requests(), requests);
    assert_eq!(service.tasks().unwrap()[0].state, "paused");
    assert!(!temp
        .root
        .join(".partial")
        .join(&id)
        .join("000002.png.part")
        .exists());
    server.release();
    service.resume(&id).unwrap();
    until(&service, |s| {
        s.store().find_books(&books("", None, 0)).unwrap().len() == 1 && !s.status().unwrap().busy
    })
    .await;
    assert_eq!(server.count(42, 1), 1);
    service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_image_retries_succeed_but_corrupt_or_unsupported_pages_never_enter_library() {
    for (mode, expected) in [
        (RETRY, "complete"),
        (TRUNCATED_BODY, "failed"),
        (BAD_IMAGE, "failed"),
        (HTML, "failed"),
        (REDIRECT, "failed"),
        (AVIF, "failed"),
        (WRONG_PAGE, "failed"),
        (CHALLENGE, "paused"),
        (QUOTA_LINK, "paused"),
    ] {
        let temp = Temporary::new();
        let server = Server::new(mode, 0).await;
        let service = LibraryService::open(&temp.root, server.client()).unwrap();
        ready(&service).await;
        service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
        until(&service, |s| {
            !s.status().unwrap().busy
                && if expected == "complete" {
                    s.store().find_books(&books("", None, 0)).unwrap().len() == 1
                } else {
                    s.tasks()
                        .unwrap()
                        .first()
                        .is_some_and(|task| task.state == expected)
                }
        })
        .await;
        if expected == "complete" {
            assert_eq!(server.count(42, 2), 2);
        } else {
            assert!(service
                .store()
                .find_books(&books("", None, 0))
                .unwrap()
                .is_empty());
            assert!(server.count(42, 2) <= 3);
            let error = service.tasks().unwrap().remove(0).error.unwrap();
            assert!(!error.contains(&server.web.origin));
            if mode == AVIF {
                assert!(error.contains("UnsupportedImage"));
            }
            if mode == CHALLENGE {
                assert!(error.contains("CaptchaRequired"));
            }
            if mode == BAD_IMAGE {
                assert!(error.contains("Page 2"));
                server.web.mode.store(NORMAL, Ordering::SeqCst);
                let id = service.tasks().unwrap()[0].id.clone();
                service.resume(&id).unwrap();
                until(&service, |s| {
                    s.store().find_books(&books("", None, 0)).unwrap().len() == 1
                        && !s.status().unwrap().busy
                })
                .await;
            }
        }
        service.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quota_pauses_queued_galleries_and_session_clear_cancels_active_network_before_acknowledgement(
) {
    for change_session in [false, true] {
        let temp = Temporary::new();
        let server = Server::new(NORMAL, 1).await;
        let client = server.client();
        let service = Arc::new(LibraryService::open(&temp.root, Arc::clone(&client)).unwrap());
        ready(&service).await;
        service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
        server.wait_images(3).await;
        service.enqueue(SiteKind::Eh, 43, "abcdef0123").unwrap();
        if change_session {
            service.pause_for_session_change().await.unwrap();
            client.clear_session();
            assert!(service
                .tasks()
                .unwrap()
                .iter()
                .all(|task| task.state == "paused"));
            server.wait_disconnected().await;
        } else {
            server.web.mode.store(QUOTA, Ordering::SeqCst);
            server.release();
            until(&service, |s| {
                !s.status().unwrap().busy
                    && s.tasks().unwrap().iter().all(|task| task.state == "paused")
            })
            .await;
            let added = service.enqueue(SiteKind::Eh, 44, "abcdef0123").unwrap();
            assert!(service
                .tasks()
                .unwrap()
                .iter()
                .any(|task| task.id == added && task.state == "paused"));
            assert!(server
                .web
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|target| !target.starts_with("/g/44/")));
        }
        assert!(server
            .web
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|target| !target.starts_with("/g/43/")));
        assert!(service
            .store()
            .find_books(&books("", None, 0))
            .unwrap()
            .is_empty());
        service.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_is_durable_requested_work_and_cleans_partial_after_network_jobs_drain() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    let id = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    service.cancel(&id).unwrap();
    until(&service, |s| {
        s.tasks().unwrap().is_empty() && !s.status().unwrap().busy
    })
    .await;
    server.wait_disconnected().await;
    for directory in [".partial", "galleries", ".trash"] {
        assert!(!temp.root.join(directory).join(&id).exists());
    }
    assert!(service
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_pages_deletion_and_unindexed_directories_never_touch_the_network_or_other_files() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 0).await;
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    let id = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    until(&service, |s| {
        s.store().find_books(&books("", None, 0)).unwrap().len() == 1 && !s.status().unwrap().busy
    })
    .await;
    let before = server.requests();
    let (bytes, _) = service.store().local_page(&id, 1).unwrap();
    assert_eq!(bytes, server.web.png);
    assert_eq!(server.requests(), before);
    assert!(service.store().local_page("../../etc/passwd", 1).is_err());
    let unrelated = temp.base.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes"), b"keep me").unwrap();
    assert!(LibraryService::open(&unrelated, server.client()).is_err());
    assert_eq!(fs::read(unrelated.join("notes")).unwrap(), b"keep me");
    service.remove_book(&id).unwrap();
    until(&service, |s| {
        s.status().unwrap().pending_deletions == 0 && !s.status().unwrap().busy
    })
    .await;
    assert!(service
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    service.close().await.unwrap();
    drop(service);
    let unindexed = temp.root.join("galleries").join("eh-99-abcdef0123");
    fs::create_dir(&unindexed).unwrap();
    fs::write(unindexed.join("user-notes"), b"keep me").unwrap();
    let reopened = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&reopened).await;
    assert_eq!(reopened.status().unwrap().unindexed_directories, 1);
    assert!(reopened
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    assert!(reopened.enqueue(SiteKind::Eh, 99, "abcdef0123").is_err());
    assert_eq!(fs::read(unindexed.join("user-notes")).unwrap(), b"keep me");
    reopened.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maximum_metadata_and_tags_are_stored_and_paginated() {
    use rhentai_core::library::GalleryMetadata;
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 0).await;
    let store = LibraryStore::open(&temp.root).unwrap();
    let tags: Vec<_> = (0..100)
        .map(|index| format!("{index:03}{}", "😀".repeat(77)))
        .collect();
    for gid in 1000..1031 {
        let id = store.create_task(SiteKind::Eh, gid, "abcdef0123").unwrap();
        let metadata = GalleryMetadata {
            site: SiteKind::Eh,
            gid,
            token: "abcdef0123".into(),
            title: "\"".repeat(1024),
            title_jpn: Some("\\".repeat(1024)),
            category: "\\".repeat(128),
            language: Some("\"".repeat(128)),
            page_count: 1,
            ..Default::default()
        };
        store
            .register_pages(&id, &metadata, &[(1, "1111111111".into())])
            .unwrap();
        store.save_page(&id, 1, &server.web.png).unwrap();
        store.finalize(&id).unwrap();
        store.set_tags(&id, &tags).unwrap();
    }
    let first = store.find_books(&books("", None, 0)).unwrap();
    assert_eq!(first.len(), 20);
    assert_eq!(first[0].tags.len(), 100);
    assert_eq!(store.find_books(&books("", None, 20)).unwrap().len(), 11);
    assert!(store.find_books(&books("", None, 40)).unwrap().is_empty());
    assert_eq!(server.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_pauses_queued_work_without_automatic_network_and_errors_are_utf8_safe() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 0).await;
    let store = LibraryStore::open(&temp.root).unwrap();
    store.create_task(SiteKind::Eh, 42, "abcdef0123").unwrap();
    drop(store);
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    service.close().await.unwrap();
    drop(service);
    assert_eq!(server.requests(), 0);
    assert_eq!(
        LibraryStore::open(&temp.root).unwrap().tasks().unwrap()[0].state,
        rhentai_core::library::TaskState::Paused
    );
    let restricted = format!(
        "Your IP address has been temporarily banned {}",
        "界".repeat(200)
    );
    assert!(rhentai_core::site::classify_upstream_html(200, None, &restricted).is_err());
    let removed = format!(
        "This gallery is unavailable due to a copyright claim {}",
        "界".repeat(200)
    );
    assert!(rhentai_core::site::classify_upstream_html(200, None, &removed).is_err());
    let regular = format!(
        "<img id=img src=\"{}/images/42/509.gif\">",
        server.web.origin
    );
    assert!(
        rhentai_core::site::parse_image_page_html(&regular, 200, Some("text/html"), 42, 1).is_ok()
    );
    assert!(server
        .client()
        .fetch_download_bytes(&format!("{}/images/42/509.gif", server.web.origin))
        .await
        .is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistence_failure_stops_the_actor_and_rejects_new_downloads_instead_of_faking_progress()
{
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let service = Arc::new(LibraryService::open(&temp.root, server.client()).unwrap());
    ready(&service).await;
    let id = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    // Controlled corruption, not a production repair path: force task read/write persistence to fail.
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection.execute("DROP TABLE tasks", []).unwrap();
    drop(connection);
    server.release();
    until(&service, |s| {
        !s.status().unwrap().busy && !s.status().unwrap().ready && s.can_switch().unwrap()
    })
    .await;
    assert!(service
        .status()
        .unwrap()
        .warning
        .unwrap()
        .contains("restart"));
    assert!(service.enqueue(SiteKind::Eh, 43, "abcdef0123").is_err());
    assert!(temp.root.join(".partial").join(&id).exists());
    let alternate = temp.base.join("other-library");
    let next = LibraryService::open(&alternate, server.client()).unwrap();
    service.close().await.unwrap();
    ready(&next).await;
    assert_eq!(next.store().root(), alternate.canonicalize().unwrap());
    next.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_verified_update_is_fatal_even_when_other_database_reads_and_updates_still_work() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    let queued = service.enqueue(SiteKind::Eh, 43, "abcdef0123").unwrap();
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_verified BEFORE UPDATE OF verified ON pages BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    server.release();
    until(&service, |s| {
        !s.status().unwrap().ready && !s.status().unwrap().busy && s.can_switch().unwrap()
    })
    .await;
    // The table and unrelated UPDATEs remain usable: this is not the previous DROP TABLE case.
    connection
        .execute(
            "UPDATE tasks SET error='healthy update' WHERE id=?1",
            [&queued],
        )
        .unwrap();
    assert_eq!(service.tasks().unwrap().len(), 2);
    assert!(service
        .tasks()
        .unwrap()
        .iter()
        .all(|task| task.state == "blocked" && task.verified_pages == 0));
    assert!(service
        .status()
        .unwrap()
        .warning
        .unwrap()
        .contains("state could not be read or saved"));
    assert!(server
        .web
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|target| !target.starts_with("/g/43/")));
    assert!(service.enqueue(SiteKind::Eh, 44, "abcdef0123").is_err());
    assert!(service
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn database_fault_from_another_library_call_also_stops_active_and_queued_downloads() {
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let service = Arc::new(LibraryService::open(&temp.root, server.client()).unwrap());
    ready(&service).await;
    service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    service.enqueue(SiteKind::Eh, 43, "abcdef0123").unwrap();
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_progress BEFORE INSERT ON progress BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    let error = service
        .storage_result(service.store().save_progress(SiteKind::Eh, 42, 1, false))
        .unwrap_err();
    assert_eq!(error.code, rhentai_core::ErrorCode::DatabaseError);
    until(&service, |s| {
        !s.status().unwrap().ready && !s.status().unwrap().busy
    })
    .await;
    server.wait_disconnected().await;
    assert!(server
        .web
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|target| !target.starts_with("/g/43/")));
    assert!(service.enqueue(SiteKind::Eh, 44, "abcdef0123").is_err());
    service.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finalization_and_explicit_recovery_io_failures_preserve_the_task_and_pause_later_galleries(
) {
    use std::os::unix::fs::PermissionsExt;
    struct Restore(PathBuf, fs::Permissions);
    impl Drop for Restore {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }
    let temp = Temporary::new();
    let server = Server::new(NORMAL, 1).await;
    let service = LibraryService::open(&temp.root, server.client()).unwrap();
    ready(&service).await;
    let first = service.enqueue(SiteKind::Eh, 42, "abcdef0123").unwrap();
    server.wait_images(3).await;
    let queued = service.enqueue(SiteKind::Eh, 43, "abcdef0123").unwrap();
    let galleries = temp.root.join("galleries");
    let restore = Restore(
        galleries.clone(),
        fs::metadata(&galleries).unwrap().permissions(),
    );
    fs::set_permissions(&galleries, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(
        fs::write(galleries.join("permission-probe"), b"probe").is_err(),
        "permission fault requires a non-root Unix user on a permission-enforcing filesystem"
    );
    server.release();
    until(&service, |s| {
        !s.status().unwrap().busy
            && s.tasks()
                .unwrap()
                .iter()
                .any(|task| task.id == first && task.state == "finalizing")
            && s.tasks()
                .unwrap()
                .iter()
                .any(|task| task.id == queued && task.state == "paused")
    })
    .await;
    assert!(temp
        .root
        .join(".partial")
        .join(&first)
        .join("gallery.json")
        .is_file());
    assert!(service
        .store()
        .find_books(&books("", None, 0))
        .unwrap()
        .is_empty());
    assert!(server
        .web
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|target| !target.starts_with("/g/43/")));

    // Make B queued exactly when A's explicit recovery records its failure. No scheduling sleeps/hook APIs.
    let connection = rusqlite::Connection::open(temp.root.join("rhentai.sqlite3")).unwrap();
    connection.execute_batch(&format!("CREATE TRIGGER requeue_for_recovery AFTER UPDATE OF state,error ON tasks WHEN NEW.id='{first}' AND NEW.state='finalizing' AND NEW.error IS NOT NULL BEGIN UPDATE tasks SET state='queued',error=NULL WHERE id='{queued}'; END;")).unwrap();
    service.resume(&first).unwrap();
    until(&service, |s| {
        !s.status().unwrap().busy
            && s.tasks().unwrap().iter().any(|task| {
                task.id == first
                    && task.error.as_deref() == Some("Local finalization failed; retry explicitly")
            })
            && s.tasks()
                .unwrap()
                .iter()
                .any(|task| task.id == queued && task.state == "paused")
    })
    .await;
    assert!(server
        .web
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|target| !target.starts_with("/g/43/")));
    connection
        .execute_batch("DROP TRIGGER requeue_for_recovery")
        .unwrap();
    drop(connection);
    drop(restore);
    let requests = server.requests();
    service.resume(&first).unwrap();
    until(&service, |s| {
        !s.status().unwrap().busy && s.store().find_books(&books("", None, 0)).unwrap().len() == 1
    })
    .await;
    assert_eq!(
        server.requests(),
        requests,
        "retrying finalization must not fetch already-verified pages"
    );
    assert_eq!(service.tasks().unwrap()[0].state, "paused");
    service.close().await.unwrap();
}

fn books(text: &str, tag: Option<&str>, offset: u32) -> rhentai_core::library::shelf::BookQuery {
    rhentai_core::library::shelf::BookQuery {
        text: text.into(),
        tag: tag.map(Into::into),
        offset,
        ..Default::default()
    }
}
