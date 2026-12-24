//! Everything the interface needs that is not drawing: site access, the local library, the account
//! session and settings, on one Tokio runtime.
use crate::failure::{Failure, Outcome};
use crate::i18n::tr;
use crate::session::{self, SessionStore};
use crate::translation::Translations;
use crate::{files, settings::Settings};
use rhentai_core::library::LocalBook;
use rhentai_core::library::download::{LibraryService, LibraryStatus, TaskView};
use rhentai_core::library::shelf::{BookQuery, HistoryEntry};
use rhentai_core::site::{
    GalleryListRequest, Proxy, Release, SessionStatusSnapshot, SiteClient, SiteKind, StoredCookie,
};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::runtime::Runtime;
use tokio::sync::{Notify, Semaphore};

pub const LIBRARY_PAGE: u32 = rhentai_core::library::shelf::PAGE;
const TRANSLATIONS_FILE: &str = "tag-translations.v1.json";
const MAX_TRANSLATIONS: u64 = 32 * 1024 * 1024;
const LOCATION_FILE: &str = "library-location.v1.json";
const SETTINGS_FILE: &str = "settings.v1.json";
const MAX_LOGIN_LINE: u64 = 64 * 1024;

/// Work already started on the runtime; dropping it does not stop the work.
pub type Job<T> = Pin<Box<dyn Future<Output = Outcome<T>> + Send>>;

#[derive(Serialize, Deserialize)]
struct Location {
    version: u32,
    root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageSource {
    Site(String),
    Book { id: String, page: u32 },
}

#[derive(Clone, Debug)]
pub struct Session {
    pub status: SessionStatusSnapshot,
    /// Changes when somebody signs in or out.
    pub account: u64,
    /// A login exists on disk, even if it could not be restored.
    pub stored: bool,
    /// Set when the session is not stored, or a stored one could not be restored.
    pub warning: Option<String>,
}

/// One page of the library with everything needed to filter it.
pub struct Shelf {
    pub books: Vec<LocalBook>,
    pub tags: Vec<String>,
    pub creators: Vec<String>,
    pub status: LibraryStatus,
}

pub struct Backend {
    runtime: Runtime,
    directory: PathBuf,
    client: Arc<SiteClient>,
    library: RwLock<Result<Arc<LibraryService>, Failure>>,
    library_root: Mutex<PathBuf>,
    store: Arc<SessionStore>,
    warning: Mutex<Option<String>>,
    /// Serializes sign-in, sign-out and background cookie updates with their disk writes.
    session: tokio::sync::Mutex<()>,
    /// The stored login belongs to the session in memory. Otherwise it could not be restored, and
    /// cookies the site hands to anonymous visitors must not replace it.
    owned: AtomicBool,
    fetches: Semaphore,
    cancel_login: Notify,
}

fn joined<T>(result: Result<T, tokio::task::JoinError>) -> Outcome<T> {
    result.map_err(|_| Failure::new(tr("内部错误，请重试；若持续出现请重启应用。")))
}

impl Backend {
    pub fn start(
        directory: PathBuf,
        client: SiteClient,
        store: SessionStore,
    ) -> std::io::Result<Arc<Self>> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()?;
        let client = Arc::new(client);
        let default_root = directory.join("library");
        let (root, library) = match files::read_json::<Location>(&directory.join(LOCATION_FILE)) {
            Ok(saved) => {
                let root = saved.map_or(default_root, |location| location.root);
                let library = runtime.block_on(async { open_library(&root, &client) });
                (root, library)
            }
            // Never fall back to another library silently: the user would think theirs is gone.
            Err(_) => (
                default_root,
                Err(Failure::new(tr(
                    "书库位置记录无法读取，未自动切换。请重新选择原来的书库目录。",
                ))),
            ),
        };
        Ok(Arc::new(Self {
            runtime,
            directory,
            client,
            library: RwLock::new(library),
            library_root: Mutex::new(root),
            store: Arc::new(store),
            warning: Mutex::new(None),
            session: tokio::sync::Mutex::new(()),
            owned: AtomicBool::new(false),
            fetches: Semaphore::new(6),
            cancel_login: Notify::new(),
        }))
    }

    pub fn client(&self) -> &Arc<SiteClient> {
        &self.client
    }

    /// Runs `work` on the runtime; the returned future can be awaited from the interface.
    pub fn run<T, F>(self: &Arc<Self>, work: impl FnOnce(Arc<Self>) -> F) -> Job<T>
    where
        T: Send + 'static,
        F: Future<Output = Outcome<T>> + Send + 'static,
    {
        let task = self.spawn(work);
        Box::pin(async move { joined(task.await)? })
    }

    /// Like `run`, for reads whose result nobody needs once the returned future is dropped.
    pub fn read<T, F>(self: &Arc<Self>, work: impl FnOnce(Arc<Self>) -> F) -> Job<T>
    where
        T: Send + 'static,
        F: Future<Output = Outcome<T>> + Send + 'static,
    {
        struct Abort(tokio::task::AbortHandle);
        impl Drop for Abort {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let task = self.spawn(work);
        let abort = Abort(task.abort_handle());
        Box::pin(async move {
            let _abort = abort;
            joined(task.await)?
        })
    }

    fn spawn<T, F>(
        self: &Arc<Self>,
        work: impl FnOnce(Arc<Self>) -> F,
    ) -> tokio::task::JoinHandle<Outcome<T>>
    where
        T: Send + 'static,
        F: Future<Output = Outcome<T>> + Send + 'static,
    {
        let backend = self.clone();
        let work = work(self.clone());
        self.runtime.spawn(async move {
            let result = work.await;
            // Not awaited: the keyring may be asking the user for a password.
            tokio::spawn(async move { backend.store_changed_cookies().await });
            result
        })
    }

    /// Library calls touch SQLite and files, so they never run on the interface thread.
    pub fn library<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&LibraryService) -> Result<T, rhentai_core::site::SiteError> + Send + 'static,
    ) -> Job<T> {
        let service = self.service();
        let task = self.runtime.spawn_blocking(move || {
            let service = service?;
            service
                .storage_result(work(&service))
                .map_err(Failure::from)
        });
        Box::pin(async move { joined(task.await)? })
    }

    fn service(&self) -> Outcome<Arc<LibraryService>> {
        self.library.read().unwrap().clone()
    }

    // --- Images -------------------------------------------------------------------------------

    pub async fn image(self: Arc<Self>, source: ImageSource) -> Outcome<Vec<u8>> {
        match source {
            ImageSource::Site(url) => {
                let _permit = self.fetches.acquire().await;
                Ok(self.client.fetch_asset_bytes(&url).await?)
            }
            ImageSource::Book { id, page } => {
                self.library(move |service| Ok(service.store().local_page(&id, page)?.0))
                    .await
            }
        }
    }

    // --- Session ------------------------------------------------------------------------------

    pub fn session(&self) -> Session {
        Session {
            status: self.client.session_status(),
            account: self.client.account_revision(),
            stored: self.store.exists(),
            warning: self.warning.lock().unwrap().clone(),
        }
    }

    /// The site rotates cookies at any time, including during downloads.
    async fn store_changed_cookies(&self) {
        let _guard = self.session.lock().await;
        let Some(event) = self.client.take_pending_cookie_sync_event() else {
            return;
        };
        if self.owned.load(Ordering::SeqCst) {
            self.persist(move |store| store.save(&event.cookies)).await;
        }
    }

    async fn persist(&self, save: impl FnOnce(&SessionStore) -> Outcome<()> + Send + 'static) {
        let store = self.store.clone();
        let saved =
            joined(tokio::task::spawn_blocking(move || save(&store)).await).and_then(|saved| saved);
        *self.warning.lock().unwrap() = saved.err().map(|failure| failure.message);
    }

    pub async fn restore(self: Arc<Self>) -> Outcome<Session> {
        let _guard = self.session.lock().await;
        let store = self.store.clone();
        match joined(tokio::task::spawn_blocking(move || store.load()).await)? {
            Ok(cookies) if !cookies.is_empty() => {
                self.client.set_cookies(cookies)?;
                self.owned.store(true, Ordering::SeqCst);
            }
            Ok(_) => {}
            Err(failure) => *self.warning.lock().unwrap() = Some(failure.message),
        }
        Ok(self.session())
    }

    pub async fn sign_in(self: Arc<Self>, cookies: Vec<StoredCookie>) -> Outcome<Session> {
        let _guard = self.session.lock().await;
        self.pause_downloads().await?;
        self.client.set_cookies(cookies.clone())?;
        self.owned.store(true, Ordering::SeqCst);
        self.persist(move |store| store.replace(&cookies)).await;
        Ok(self.session())
    }

    pub async fn sign_out(self: Arc<Self>) -> Outcome<Session> {
        let _guard = self.session.lock().await;
        // The account is cleared even if a broken library cannot confirm its pause.
        let paused = self.pause_downloads().await;
        self.client.clear_session();
        self.owned.store(false, Ordering::SeqCst);
        let store = self.store.clone();
        joined(tokio::task::spawn_blocking(move || store.clear()).await)??;
        *self.warning.lock().unwrap() = None;
        paused?;
        Ok(self.session())
    }

    async fn pause_downloads(&self) -> Outcome<()> {
        if let Ok(service) = self.service() {
            service.pause_for_session_change().await?;
        }
        Ok(())
    }

    /// Opens the sign-in window and waits for it. `Ok(None)` means it was closed or cancelled.
    pub async fn sign_in_window(self: Arc<Self>) -> Outcome<Option<Session>> {
        let program = std::env::current_exe()
            .ok()
            .and_then(|path| Some(path.parent()?.join(login_program())))
            .ok_or_else(no_login_window)?;
        self.sign_in_with(&program).await
    }

    async fn sign_in_with(self: Arc<Self>, program: &Path) -> Outcome<Option<Session>> {
        let mut command = tokio::process::Command::new(program);
        // The window has to reach the site the same way as the application.
        let proxy = self
            .client
            .proxy()
            .ok_or_else(|| Failure::new(tr("请先在「网络」中选择连接方式。")))?;
        if let Proxy::Custom(address) = proxy {
            let proxy = rhentai_core::site::parse_proxy(&address)?;
            command.env("RHENTAI_LOGIN_PROXY", proxy.as_str());
        }
        command.env(
            "RHENTAI_LOGIN_TITLE",
            tr("RHenTai 登录 — 请勾选 Remember me"),
        );
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| no_login_window())?;
        let output = child.stdout.take().ok_or_else(no_login_window)?;
        let mut line = String::new();
        let mut reader = BufReader::new(output.take(MAX_LOGIN_LINE));
        tokio::select! {
            read = reader.read_line(&mut line) => { read.map_err(|_| no_login_window())?; }
            () = self.cancel_login.notified() => return Ok(None),
        }
        if line.is_empty() {
            let status = child.wait().await.map_err(|_| no_login_window())?;
            return if status.success() {
                Ok(None)
            } else {
                Err(no_login_window())
            };
        }
        #[derive(Deserialize)]
        struct Message {
            cookies: Vec<StoredCookie>,
        }
        let message: Message = serde_json::from_str(&line)
            .map_err(|_| Failure::new(tr("登录窗口返回了无效内容。")))?;
        let session = self.sign_in(session::accept(message.cookies)?).await?;
        Ok(Some(session))
    }

    pub fn cancel_sign_in(&self) {
        self.cancel_login.notify_waiters();
    }

    /// Read-only check that the account really reaches a site.
    pub async fn check_site(self: Arc<Self>, site: SiteKind) -> Outcome<usize> {
        let page = self
            .client
            .fetch_gallery_list(GalleryListRequest {
                source: Default::default(),
                site,
                query: None,
                page: None,
                next: None,
                prev: None,
                cats: None,
            })
            .await?;
        Ok(page.items.len())
    }

    // --- Library ------------------------------------------------------------------------------

    pub fn library_root(&self) -> PathBuf {
        self.library_root.lock().unwrap().clone()
    }

    pub fn library_problem(&self) -> Option<String> {
        self.service().err().map(|failure| failure.message)
    }

    pub async fn choose_library(self: Arc<Self>, root: PathBuf) -> Outcome<()> {
        let location = self.directory.join(LOCATION_FILE);
        let current = self.service().ok();
        if let Some(current) = &current {
            if current.is_closed() {
                // A library stopped by a disk error still holds its lock.
                current.close().await?;
            } else if std::fs::canonicalize(&root).ok().as_deref() == Some(current.store().root()) {
                return Ok(());
            }
            if !current.can_switch()? {
                return Err(Failure::new(tr(
                    "请先等待下载、恢复或删除任务停止，再切换书库。",
                )));
            }
        }
        let next = open_library(&root, &self.client)?;
        // An unreadable record is kept aside instead of being overwritten.
        if files::read_json::<Location>(&location).is_err() {
            let _ = std::fs::rename(&location, location.with_extension("json.bak"));
        }
        let saved = Location {
            version: 1,
            root: root.clone(),
        };
        if files::write_json(&location, &saved).is_err() {
            let _ = next.close().await;
            return Err(Failure::new(tr("书库位置无法保存，仍使用原来的书库。")));
        }
        *self.library.write().unwrap() = Ok(next);
        *self.library_root.lock().unwrap() = root;
        if let Some(current) = current {
            current.close().await?;
        }
        Ok(())
    }

    pub fn books(self: &Arc<Self>, query: BookQuery) -> Job<Shelf> {
        self.library(move |service| {
            let store = service.store();
            Ok(Shelf {
                books: store.find_books(&query)?,
                tags: store.tags()?,
                creators: store.creators()?,
                status: service.status()?,
            })
        })
    }

    pub fn history(self: &Arc<Self>, text: String, offset: u32) -> Job<Vec<HistoryEntry>> {
        self.library(move |service| service.store().history(&text, offset))
    }

    /// A full or read-only target says nothing about the library, so downloads go on after an error.
    pub async fn export(self: Arc<Self>, id: String, directory: PathBuf) -> Outcome<PathBuf> {
        let service = self.service()?;
        let work = move || service.store().export_cbz(&id, &directory);
        Ok(joined(tokio::task::spawn_blocking(work).await)??)
    }

    // --- Tag translations and updates -----------------------------------------------------------

    /// The downloaded translations, or `None` when there are none.
    pub async fn load_translations(self: Arc<Self>) -> Outcome<Option<Translations>> {
        let path = self.directory.join(TRANSLATIONS_FILE);
        joined(
            tokio::task::spawn_blocking(move || {
                files::read_up_to(&path, MAX_TRANSLATIONS)
                    .map_err(|_| Failure::new(tr("标签翻译文件无法读取，请重新下载。")))?
                    .map(|bytes| Translations::parse(&bytes))
                    .transpose()
            })
            .await,
        )?
    }

    pub async fn download_translations(self: Arc<Self>) -> Outcome<Translations> {
        let bytes = self.client.tag_translations().await?;
        let path = self.directory.join(TRANSLATIONS_FILE);
        joined(
            tokio::task::spawn_blocking(move || {
                let parsed = Translations::parse(&bytes)?;
                files::write(&path, &bytes)
                    .map_err(|_| Failure::new(tr("标签翻译无法写入磁盘，请检查配置目录。")))?;
                Ok(parsed)
            })
            .await,
        )?
    }

    pub fn remove_translations(&self) -> Outcome<()> {
        files::remove(&self.directory.join(TRANSLATIONS_FILE))
            .map_err(|_| Failure::new(tr("标签翻译文件未能删除，请检查配置目录权限。")))
    }

    /// The latest release if it is newer than this program.
    pub async fn newer_release(self: Arc<Self>) -> Outcome<Option<Release>> {
        let release = self.client.latest_release().await?;
        Ok(release
            .filter(|release| version(&release.tag_name) > version(env!("CARGO_PKG_VERSION"))))
    }

    pub fn downloads(self: &Arc<Self>) -> Job<(Vec<TaskView>, LibraryStatus)> {
        self.library(|service| Ok((service.tasks()?, service.status()?)))
    }

    // --- Settings -----------------------------------------------------------------------------

    /// An unreadable file loses the chosen proxy, so its replacement names none that works.
    pub fn load_settings(&self) -> Settings {
        match files::read_json(&self.directory.join(SETTINGS_FILE)) {
            Ok(settings) => settings.unwrap_or_default(),
            Err(_) => Settings {
                proxy: Proxy::Custom(String::new()),
                ..Default::default()
            },
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Outcome<()> {
        files::write_json(&self.directory.join(SETTINGS_FILE), settings)
            .map_err(|_| Failure::new(tr("设置无法保存，请检查配置目录权限。")))
    }

    /// Pauses unfinished downloads durably before the process ends.
    pub fn stop(&self) {
        self.cancel_sign_in();
        let service = self.service();
        self.runtime.block_on(async {
            if let Ok(service) = service {
                let _ = tokio::time::timeout(Duration::from_secs(3), service.close()).await;
            }
            // Downloads may have refreshed cookies since the last request from the interface.
            let _ =
                tokio::time::timeout(Duration::from_secs(2), self.store_changed_cookies()).await;
        });
    }
}

fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

/// Must run inside the runtime, which hosts the download worker.
fn open_library(root: &Path, client: &Arc<SiteClient>) -> Outcome<Arc<LibraryService>> {
    LibraryService::open(root, client.clone())
        .map(Arc::new)
        .map_err(|_| {
            Failure::new(tr(
                "无法打开此书库：目录不可写、不是书库，或正被另一个 RHenTai 使用。文件未改动。",
            ))
        })
}

fn no_login_window() -> Failure {
    Failure::new(tr(
        "登录窗口无法启动（可能缺少系统 WebView 组件）。可改用下方的 Cookie 登录。",
    ))
}

fn login_program() -> &'static str {
    if cfg!(windows) {
        "rhentai-login.exe"
    } else {
        "rhentai-login"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::KeyStore;
    use rhentai_core::site::SiteClientConfig;

    struct NoKeyring;
    impl KeyStore for NoKeyring {
        fn load(&self) -> Result<Option<[u8; 32]>, String> {
            Err("none".into())
        }
        fn store(&self, _: &[u8; 32]) -> Result<(), String> {
            Err("none".into())
        }
    }

    fn start(directory: &Path) -> Arc<Backend> {
        Backend::start(
            directory.to_path_buf(),
            SiteClient::new(SiteClientConfig::default()).unwrap(),
            SessionStore::new(directory, Box::new(NoKeyring)),
        )
        .unwrap()
    }

    fn wait<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// A freshly opened library is not ready until it has looked for interrupted work.
    fn choose(backend: &Arc<Backend>, root: &Path) -> Outcome<()> {
        while wait(backend.downloads()).is_ok_and(|(_, status)| !status.ready) {
            std::thread::sleep(Duration::from_millis(5));
        }
        wait(backend.run(|b| b.choose_library(root.to_path_buf())))
    }

    #[test]
    fn damaged_settings_never_fall_back_to_a_plain_connection() {
        let directory = tempfile::tempdir().unwrap();
        let backend = start(directory.path());
        assert_eq!(backend.load_settings().proxy, Proxy::System);
        std::fs::write(directory.path().join(SETTINGS_FILE), "broken").unwrap();
        let proxy = backend.load_settings().proxy;
        assert!(backend.client().set_proxy(&proxy).is_err());
        backend.stop();
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert!(version("v1.0.0") > version("0.10.0"));
        assert_eq!(version("nightly"), None);
    }

    #[test]
    fn library_choice_survives_a_restart_and_bad_records_are_not_replaced_silently() {
        let directory = tempfile::tempdir().unwrap();
        let other = directory.path().join("other");
        let backend = start(directory.path());
        choose(&backend, &other).unwrap();
        backend.stop();
        drop(backend);

        let backend = start(directory.path());
        assert_eq!(backend.library_root(), other);
        assert!(backend.library_problem().is_none());

        // A directory with unrelated files is refused and the current library stays usable.
        let unrelated = directory.path().join("unrelated");
        std::fs::create_dir(&unrelated).unwrap();
        std::fs::write(unrelated.join("notes.txt"), "mine").unwrap();
        assert!(choose(&backend, &unrelated).is_err());
        assert_eq!(backend.library_root(), other);
        wait(backend.books(BookQuery::default())).unwrap();
        backend.stop();
        drop(backend);

        let record = directory.path().join(LOCATION_FILE);
        std::fs::write(&record, "broken").unwrap();
        let backend = start(directory.path());
        assert!(backend.library_problem().is_some());
        assert!(wait(backend.books(BookQuery::default())).is_err());
        choose(&backend, &other).unwrap();
        assert!(backend.library_problem().is_none());
        assert!(record.with_extension("json.bak").exists());
        backend.stop();
    }

    #[test]
    fn signing_in_without_a_keyring_works_for_this_run_and_says_so() {
        let directory = tempfile::tempdir().unwrap();
        let backend = start(directory.path());
        let cookies = session::parse_pasted("ipb_member_id=1; ipb_pass_hash=2").unwrap();
        let signed_in = wait(backend.run(|b| b.sign_in(cookies))).unwrap();
        assert!(signed_in.status.authenticated);
        assert!(signed_in.warning.unwrap().contains("钥匙串"));
        assert!(!directory.path().join("session.v2.enc").exists());
        let signed_out = wait(backend.run(|b| b.sign_out())).unwrap();
        assert!(!signed_out.status.authenticated && signed_out.warning.is_none());
        backend.stop();
    }

    #[test]
    fn anonymous_browsing_keeps_a_login_that_could_not_be_restored() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("session.v2.enc");
        std::fs::write(&file, [0; 64]).unwrap();
        let backend = start(directory.path());
        let session = wait(backend.run(|b| b.restore())).unwrap();
        assert!(session.stored && session.warning.is_some());
        assert!(!backend.owned.load(Ordering::SeqCst));
        assert!(file.exists());
        // It can still be removed without signing in first.
        let session = wait(backend.run(|b| b.sign_out())).unwrap();
        assert!(!session.stored && !file.exists());
        backend.stop();
    }

    #[test]
    fn an_abandoned_read_stops() {
        let directory = tempfile::tempdir().unwrap();
        let backend = start(directory.path());
        let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
        let read = backend.read(move |_| async move {
            let _sender = sender;
            std::future::pending::<Outcome<()>>().await
        });
        drop(read);
        assert!(wait(receiver).is_err());
        backend.stop();
    }

    /// Stands in for the sign-in window with a shell script.
    #[cfg(unix)]
    #[test]
    fn the_sign_in_window_can_succeed_be_closed_fail_or_be_cancelled() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let backend = start(directory.path());
        let program = |name: &str, script: &str| {
            let path = directory.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let attempt =
            |path: PathBuf| wait(backend.run(|b| async move { b.sign_in_with(&path).await }));

        assert!(attempt(program("closed", "exit 0")).unwrap().is_none());
        assert!(attempt(program("broken", "exit 1")).is_err());
        assert!(attempt(directory.path().join("missing")).is_err());
        assert!(attempt(program("garbage", "echo nonsense")).is_err());
        assert!(!backend.session().status.authenticated);

        let slow = program("slow", "exec sleep 30");
        let running = backend.run(|b| async move { b.sign_in_with(&slow).await });
        let canceller = backend.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(20));
                canceller.cancel_sign_in();
            }
        });
        assert!(wait(running).unwrap().is_none());

        let cookie = |name: &str| {
            format!(
                r#"{{"name":"{name}","value":"1","domain":"forums.e-hentai.org","path":"/","secure":true,"host_only":false,"expiration_date":null}}"#
            )
        };
        let line = format!(
            r#"{{"cookies":[{},{}]}}"#,
            cookie("ipb_member_id"),
            cookie("ipb_pass_hash")
        );
        let session = attempt(program("done", &format!("echo '{line}'"))).unwrap();
        assert!(session.unwrap().status.authenticated);
        backend.stop();
    }
}
