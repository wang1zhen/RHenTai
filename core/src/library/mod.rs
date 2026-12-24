pub mod download;
pub mod files;
pub mod image;
pub mod shelf;

use crate::site::{GalleryDetail, SiteError, SiteKind};
use crate::ErrorCode;
use image::VerifiedImage;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use shelf::ReadState;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub type Result<T> = std::result::Result<T, SiteError>;
const DATABASE: &str = "rhentai.sqlite3";
const BACKUP: &str = "rhentai.sqlite3.v1.bak";
const LOCK: &str = ".lock";
const APPLICATION_ID: i32 = 0x5248454e;

pub(crate) fn invalid(message: &str) -> SiteError {
    SiteError::new(ErrorCode::LibraryError, message)
}
pub(crate) fn io_error() -> SiteError {
    SiteError::new(ErrorCode::IoError, "Library file operation failed. Check permissions, available space and whether another application is using the files")
}
fn db<T>(result: rusqlite::Result<T>) -> Result<T> {
    result.map_err(|_| {
        SiteError::new(
            ErrorCode::DatabaseError,
            "Local library database operation failed",
        )
    })
}
fn json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| invalid("Could not encode library metadata"))
}
fn parse<T: for<'de> Deserialize<'de>>(value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|_| invalid("Library metadata is invalid"))
}
fn sql_gid(gid: u64) -> Result<i64> {
    let value =
        i64::try_from(gid).map_err(|_| invalid("Gallery ID exceeds the local database range"))?;
    if value <= 0 {
        return Err(invalid("Invalid gallery ID"));
    }
    Ok(value)
}

pub fn gallery_id(site: SiteKind, gid: u64, token: &str) -> Result<String> {
    sql_gid(gid)?;
    if gid == 0
        || token.len() != 10
        || !token
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("Invalid gallery identity"));
    }
    Ok(format!(
        "{}-{gid}-{token}",
        if site == SiteKind::Eh { "eh" } else { "ex" }
    ))
}

fn validate_id(id: &str) -> Result<()> {
    let parts: Vec<_> = id.split('-').collect();
    if parts.len() != 3 {
        return Err(invalid("Invalid local gallery ID"));
    }
    let site = match parts[0] {
        "eh" => SiteKind::Eh,
        "ex" => SiteKind::Ex,
        _ => return Err(invalid("Invalid local gallery ID")),
    };
    let gid = parts[1]
        .parse::<u64>()
        .map_err(|_| invalid("Invalid local gallery ID"))?;
    if gallery_id(site, gid, parts[2])? != id {
        return Err(invalid("Invalid local gallery ID"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GalleryMetadata {
    pub site: SiteKind,
    pub gid: u64,
    pub token: String,
    pub title: String,
    pub title_jpn: Option<String>,
    pub category: String,
    pub language: Option<String>,
    pub page_count: u32,
    /// The site's tags by namespace; unknown for books from before version 0.3.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, Vec<String>>,
}

impl GalleryMetadata {
    pub fn from_detail(site: SiteKind, detail: &GalleryDetail) -> Self {
        Self {
            site,
            gid: detail.gid,
            token: detail.token.clone(),
            title: detail.title.clone(),
            title_jpn: detail.title_jpn.clone(),
            category: detail.category.clone(),
            language: detail.language.clone(),
            page_count: detail.page_count,
            tags: detail.tags.clone(),
        }
    }
    fn id(&self) -> Result<String> {
        if self.page_count == 0 || self.page_count > 100_000 {
            return Err(invalid("Invalid gallery page count"));
        }
        for (value, limit) in [
            (self.title.as_str(), 1024),
            (self.title_jpn.as_deref().unwrap_or(""), 1024),
            (self.category.as_str(), 128),
            (self.language.as_deref().unwrap_or(""), 128),
        ] {
            if value.len() > limit || value.chars().any(char::is_control) {
                return Err(invalid(
                    "Gallery metadata is too long or contains control characters",
                ));
            }
        }
        let tags = shelf::flat_tags(&self.tags);
        if tags.len() > 2000
            || tags
                .iter()
                .any(|tag| tag.len() > 256 || tag.chars().any(char::is_control))
        {
            return Err(invalid("Gallery tags are too long or too many"));
        }
        gallery_id(self.site, self.gid, &self.token)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BookPage {
    pub page: u32,
    pub image: VerifiedImage,
}

impl BookPage {
    pub fn filename(&self) -> Result<String> {
        if self.page == 0
            || self.page > 100_000
            || !matches!(
                (self.image.extension.as_str(), self.image.mime.as_str()),
                ("jpg", "image/jpeg")
                    | ("png", "image/png")
                    | ("gif", "image/gif")
                    | ("webp", "image/webp")
            )
            || self.image.sha256.len() != 64
            || !self
                .image
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.image.size == 0
            || self.image.size > crate::assets::MAX_IMAGE_BYTES as u64
            || self.image.width == 0
            || self.image.width > 20_000
            || self.image.height == 0
            || self.image.height > 20_000
        {
            return Err(invalid("Invalid local page metadata"));
        }
        Ok(format!("{:06}.{}", self.page, self.image.extension))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookManifest {
    pub version: u32,
    pub id: String,
    pub metadata: GalleryMetadata,
    pub pages: Vec<BookPage>,
}

impl BookManifest {
    fn validate(&self) -> Result<()> {
        if self.version != 1
            || self.metadata.id()? != self.id
            || self.pages.len() != self.metadata.page_count as usize
        {
            return Err(invalid("Incomplete or unsupported local book manifest"));
        }
        for (index, page) in self.pages.iter().enumerate() {
            if page.page as usize != index + 1 {
                return Err(invalid("Local page sequence is incomplete"));
            }
            page.filename()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct LocalBook {
    pub id: String,
    pub metadata: GalleryMetadata,
    /// Tags given by the user.
    pub tags: Vec<String>,
    /// Tags from the site, such as `artist:name`.
    pub site_tags: Vec<String>,
    /// The last page read.
    pub page: Option<u32>,
    pub state: ReadState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Scanning,
    Downloading,
    Paused,
    Failed,
    Finalizing,
}

impl TaskState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Scanning => "scanning",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Finalizing => "finalizing",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadTask {
    pub id: String,
    pub site: SiteKind,
    pub gid: u64,
    pub token: String,
    pub metadata: Option<GalleryMetadata>,
    pub state: TaskState,
    pub error: Option<String>,
    pub verified_pages: u32,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone)]
pub struct TaskPage {
    pub page: u32,
    pub token: String,
    pub verified: Option<BookPage>,
}

/// Files are committed before their SQLite verification record; a manifest bridges directory rename and DB commit.
pub struct LibraryStore {
    root: PathBuf,
    connection: Mutex<Connection>,
    /// Keeps a second application from working on the same files.
    lock: Mutex<Option<fs::File>>,
}

impl LibraryStore {
    pub fn open(root: &Path) -> Result<Self> {
        files::create_root(root)?;
        let root = fs::canonicalize(root).map_err(|_| io_error())?;
        let allowed = [
            DATABASE,
            "rhentai.sqlite3-wal",
            "rhentai.sqlite3-shm",
            "rhentai.sqlite3-journal",
            BACKUP,
            "rhentai.sqlite3.v1.bak.part",
            LOCK,
            ".partial",
            "galleries",
            ".trash",
            ".DS_Store",
            "desktop.ini",
            "Thumbs.db",
            ".directory",
        ];
        for entry in fs::read_dir(&root).map_err(|_| io_error())? {
            let entry = entry.map_err(|_| io_error())?;
            if !allowed.contains(&entry.file_name().to_str().unwrap_or("")) {
                return Err(invalid(
                    "Choose an empty directory or an existing RHenTai library",
                ));
            }
            files::child(&root, Path::new(&entry.file_name()))?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(files::child(&root, Path::new(LOCK))?)
            .map_err(|_| io_error())?;
        // Some network file systems have no locks; the library still works there.
        if matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)) {
            return Err(invalid("The library is open in another RHenTai"));
        }
        let database = files::child(&root, Path::new(DATABASE))?;
        let existing = database.metadata().map(|m| m.len() > 0).unwrap_or(false);
        #[cfg(unix)]
        if !database.exists() {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&database)
                .map_err(|_| io_error())?;
        }
        let connection = db(Connection::open(database))?;
        let app_id: i32 = db(connection.query_row("PRAGMA application_id", [], |row| row.get(0)))?;
        let version: u32 = db(connection.query_row("PRAGMA user_version", [], |row| row.get(0)))?;
        if (existing && app_id != APPLICATION_ID) || version > 2 {
            return Err(invalid("This is not a supported RHenTai library database"));
        }
        if version == 1 {
            Self::back_up(&connection, &root, BACKUP)?;
        }
        db(connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY, site TEXT NOT NULL, gid INTEGER NOT NULL, token TEXT NOT NULL, metadata TEXT, state TEXT NOT NULL, error TEXT);
            CREATE TABLE IF NOT EXISTS pages(task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, page INTEGER NOT NULL, token TEXT NOT NULL, verified TEXT, PRIMARY KEY(task_id,page));
            CREATE TABLE IF NOT EXISTS books(id TEXT PRIMARY KEY, manifest TEXT NOT NULL, title TEXT NOT NULL, deleting INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS tags(name TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS book_tags(book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, tag TEXT NOT NULL REFERENCES tags(name) ON UPDATE CASCADE ON DELETE CASCADE, PRIMARY KEY(book_id,tag));
            CREATE TABLE IF NOT EXISTS progress(site TEXT NOT NULL, gid INTEGER NOT NULL, page INTEGER NOT NULL, PRIMARY KEY(site,gid));
            CREATE TABLE IF NOT EXISTS trash(id TEXT PRIMARY KEY, kind TEXT NOT NULL);
            PRAGMA application_id=1380468046;"))?;
        if version < 2 {
            db(connection.execute_batch(
                "BEGIN IMMEDIATE;
                ALTER TABLE progress ADD COLUMN finished INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE progress ADD COLUMN updated_at INTEGER;
                ALTER TABLE books ADD COLUMN title_jpn TEXT;
                UPDATE books SET title_jpn=json_extract(manifest,'$.metadata.title_jpn');
                CREATE TABLE site_tags(book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, tag TEXT NOT NULL, PRIMARY KEY(book_id,tag));
                CREATE INDEX site_tags_tag ON site_tags(tag);
                CREATE TABLE history(site TEXT NOT NULL, gid INTEGER NOT NULL, token TEXT NOT NULL, title TEXT NOT NULL, category TEXT NOT NULL, thumb_url TEXT NOT NULL, page_count INTEGER NOT NULL, opened_at REAL NOT NULL, PRIMARY KEY(site,gid));
                PRAGMA user_version=2;
                COMMIT;",
            ))?;
        }
        for folder in [".partial", "galleries", ".trash"] {
            files::directory(&root, Path::new(folder))?;
        }
        files::sync_directory(&root)?;
        let store = Self {
            root,
            connection: Mutex::new(connection),
            lock: Mutex::new(Some(lock)),
        };
        db(store.lock()?.execute("UPDATE tasks SET state='paused',error='Interrupted by application restart; continue explicitly' WHERE state IN ('queued','scanning','downloading')", []))?;
        Ok(store)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| SiteError::new(ErrorCode::DatabaseError, "Library database lock failed"))
    }
    /// Lets another application, or another `open`, use the directory.
    pub(crate) fn release(&self) {
        if let Ok(mut lock) = self.lock.lock() {
            *lock = None;
        }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub(crate) fn unindexed_count(&self) -> Result<usize> {
        let indexed = {
            let connection = self.lock()?;
            let mut statement = db(connection.prepare(
                "SELECT id FROM books UNION SELECT id FROM tasks WHERE state='finalizing'",
            ))?;
            let rows = db(statement.query_map([], |row| row.get::<_, String>(0)))?;
            db(rows.collect::<rusqlite::Result<HashSet<_>>>())?
        };
        let mut count = 0;
        let galleries = files::child(&self.root, Path::new("galleries"))?;
        for entry in fs::read_dir(galleries).map_err(|_| io_error())? {
            let entry = entry.map_err(|_| io_error())?;
            if entry
                .file_name()
                .to_str()
                .is_none_or(|name| !indexed.contains(name))
            {
                count += 1;
            }
        }
        Ok(count)
    }
    fn folder(&self, parent: &str, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        files::child(&self.root, &Path::new(parent).join(id))
    }

    pub fn create_task(&self, site: SiteKind, gid: u64, token: &str) -> Result<String> {
        let id = gallery_id(site, gid, token)?;
        let connection = self.lock()?;
        let unavailable: bool = db(connection.query_row("SELECT EXISTS(SELECT 1 FROM books WHERE id=?1 UNION ALL SELECT 1 FROM trash WHERE id=?1)", [&id], |row| row.get(0)))?;
        if unavailable {
            return Err(invalid("Gallery is already local or still being removed"));
        }
        if db(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1)",
            [&id],
            |row| row.get::<_, bool>(0),
        ))? {
            return Ok(id);
        }
        if self.folder("galleries", &id)?.exists() || self.folder(".partial", &id)?.exists() {
            return Err(invalid(
                "An unindexed gallery directory already exists; it was not overwritten",
            ));
        }
        let count: u32 =
            db(connection.query_row("SELECT count(*) FROM tasks", [], |row| row.get(0)))?;
        if count >= 200 {
            return Err(invalid("Download queue is full (200 tasks)"));
        }
        files::directory(&self.root, &Path::new(".partial").join(&id))?;
        db(connection.execute(
            "INSERT OR IGNORE INTO tasks(id,site,gid,token,state) VALUES(?1,?2,?3,?4,'queued')",
            params![id, site_name(site), sql_gid(gid)?, token],
        ))?;
        Ok(id)
    }

    pub fn tasks(&self) -> Result<Vec<DownloadTask>> {
        let connection = self.lock()?;
        let mut statement = db(connection.prepare("SELECT t.id,t.site,t.gid,t.token,t.metadata,t.state,t.error,(SELECT count(*) FROM pages p WHERE p.task_id=t.id AND p.verified IS NOT NULL),EXISTS(SELECT 1 FROM trash WHERE id=t.id AND kind='task') FROM tasks t ORDER BY t.rowid"))?;
        let mut rows = db(statement.query([]))?;
        let mut tasks = Vec::new();
        while let Some(row) = db(rows.next())? {
            let metadata: Option<String> = db(row.get(4))?;
            let state: String = db(row.get(5))?;
            let site: String = db(row.get(1))?;
            tasks.push(DownloadTask {
                id: db(row.get(0))?,
                site: parse_site(&site)?,
                gid: u64::try_from(db(row.get::<_, i64>(2))?)
                    .map_err(|_| invalid("Invalid stored gallery ID"))?,
                token: db(row.get(3))?,
                metadata: metadata.map(|value| parse(&value)).transpose()?,
                state: parse(&format!("\"{state}\""))?,
                error: db(row.get(6))?,
                verified_pages: db(row.get(7))?,
                cancel_requested: db(row.get(8))?,
            });
        }
        Ok(tasks)
    }

    pub fn task_state(&self, id: &str, state: TaskState, error: Option<&str>) -> Result<()> {
        validate_id(id)?;
        let error = error.map(|message| {
            message
                .chars()
                .take(128)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
        });
        if db(self.lock()?.execute(
            "UPDATE tasks SET state=?2,error=?3 WHERE id=?1",
            params![id, state.as_str(), error],
        ))? != 1
        {
            return Err(invalid("Download task no longer exists"));
        }
        Ok(())
    }

    pub fn register_pages(
        &self,
        id: &str,
        metadata: &GalleryMetadata,
        pages: &[(u32, String)],
    ) -> Result<()> {
        if metadata.id()? != id || pages.len() != metadata.page_count as usize {
            return Err(invalid("Gallery scan is incomplete"));
        }
        let mut pages = pages.to_vec();
        pages.sort_by_key(|entry| entry.0);
        for (index, (page, token)) in pages.iter().enumerate() {
            if *page as usize != index + 1
                || token.len() != 10
                || !token
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            {
                return Err(invalid("Gallery scan contains invalid page tokens"));
            }
        }
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        let old: Option<String> = db(tx
            .query_row("SELECT metadata FROM tasks WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional())?
        .flatten();
        if let Some(old) = old {
            if parse::<GalleryMetadata>(&old)?.page_count != metadata.page_count {
                return Err(invalid("Gallery changed since the download started"));
            }
        }
        if db(tx.execute(
            "UPDATE tasks SET metadata=?2 WHERE id=?1",
            params![id, json(metadata)?],
        ))? != 1
        {
            return Err(invalid("Download task no longer exists"));
        }
        for (page, token) in pages {
            db(tx.execute("INSERT INTO pages(task_id,page,token) VALUES(?1,?2,?3) ON CONFLICT(task_id,page) DO UPDATE SET verified=CASE WHEN pages.token=excluded.token THEN pages.verified ELSE NULL END,token=excluded.token", params![id, page, token]))?;
        }
        db(tx.commit())
    }

    pub fn pages(&self, id: &str) -> Result<Vec<TaskPage>> {
        validate_id(id)?;
        let connection = self.lock()?;
        let mut statement = db(connection
            .prepare("SELECT page,token,verified FROM pages WHERE task_id=?1 ORDER BY page"))?;
        let mut rows = db(statement.query([id]))?;
        let mut pages = Vec::new();
        while let Some(row) = db(rows.next())? {
            let verified: Option<String> = db(row.get(2))?;
            pages.push(TaskPage {
                page: db(row.get(0))?,
                token: db(row.get(1))?,
                verified: verified.map(|value| parse(&value)).transpose()?,
            });
        }
        Ok(pages)
    }

    pub fn save_page(&self, id: &str, page: u32, bytes: &[u8]) -> Result<BookPage> {
        let verified = BookPage {
            page,
            image: image::validate(bytes)?,
        };
        self.save_verified_page(id, &verified, bytes)?;
        Ok(verified)
    }

    pub(crate) fn save_verified_page(&self, id: &str, page: &BookPage, bytes: &[u8]) -> Result<()> {
        validate_id(id)?;
        if page.image.size != bytes.len() as u64 || image::digest(bytes) != page.image.sha256 {
            return Err(invalid("Verified image bytes changed before commit"));
        }
        let relative = Path::new(".partial").join(id).join(page.filename()?);
        files::atomic_write(&self.root, &relative, bytes)?;
        if db(self.lock()?.execute(
            "UPDATE pages SET verified=?3 WHERE task_id=?1 AND page=?2",
            params![id, page.page, json(page)?],
        ))? != 1
        {
            return Err(invalid("Download page no longer exists"));
        }
        Ok(())
    }

    fn read_verified(&self, parent: &str, id: &str, page: &BookPage) -> Result<Vec<u8>> {
        let path = files::child(
            &self.root,
            &Path::new(parent).join(id).join(page.filename()?),
        )?;
        let metadata = fs::metadata(&path).map_err(|_| io_error())?;
        if !metadata.is_file() || metadata.len() != page.image.size {
            return Err(invalid("Local page is missing or its length changed"));
        }
        let bytes = files::read(
            &self.root,
            &Path::new(parent).join(id).join(page.filename()?),
            crate::assets::MAX_IMAGE_BYTES as u64,
        )?;
        if bytes.len() as u64 != page.image.size {
            return Err(invalid("Local page length changed while reading"));
        }
        if image::digest(&bytes) != page.image.sha256 {
            return Err(invalid("Local page failed its integrity check"));
        }
        Ok(bytes)
    }

    /// Called by the background recovery worker, never an implicit network restart.
    pub fn recover_task_pages(&self, id: &str) -> Result<()> {
        if !self.tasks()?.iter().any(|task| task.id == id) {
            return Err(invalid("Download task no longer exists"));
        }
        if self.has_deletion_intent(id)? {
            return Err(invalid("Download cancellation is pending"));
        }
        if self.folder("galleries", id)?.exists() {
            return Err(invalid(
                "Download directory has moved; recover finalization before resuming",
            ));
        }
        let folder = files::directory(&self.root, &Path::new(".partial").join(id))?;
        for page in self.pages(id)? {
            if let Some(verified) = page.verified {
                if self.read_verified(".partial", id, &verified).is_ok() {
                    continue;
                }
                db(self.lock()?.execute(
                    "UPDATE pages SET verified=NULL WHERE task_id=?1 AND page=?2",
                    params![id, page.page],
                ))?;
            }
        }
        if folder.exists() {
            let verified: Vec<_> = self
                .pages(id)?
                .into_iter()
                .filter_map(|page| page.verified)
                .map(|page| page.filename())
                .collect::<Result<_>>()?;
            for entry in fs::read_dir(&folder).map_err(|_| io_error())? {
                let entry = entry.map_err(|_| io_error())?;
                let name = entry.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| invalid("Unrecognized partial library file"))?;
                let path = files::child(&self.root, &Path::new(".partial").join(id).join(name))?;
                let temporary_page = name
                    .strip_suffix(".part")
                    .is_some_and(|name| is_page_filename(name) || name == "gallery.json");
                if temporary_page
                    || (is_page_filename(name) && !verified.iter().any(|file| file == name))
                {
                    if !path.is_file() {
                        return Err(invalid("Partial page is not a regular file"));
                    }
                    fs::remove_file(path).map_err(|_| io_error())?;
                }
            }
        }
        Ok(())
    }

    pub fn finalize(&self, id: &str) -> Result<()> {
        if self.has_deletion_intent(id)? {
            return Err(invalid("Download cancellation is pending"));
        }
        let task = self
            .tasks()?
            .into_iter()
            .find(|task| task.id == id)
            .ok_or_else(|| invalid("Download task no longer exists"))?;
        let metadata = task
            .metadata
            .ok_or_else(|| invalid("Download metadata is not complete"))?;
        let pages = self
            .pages(id)?
            .into_iter()
            .map(|page| {
                page.verified
                    .ok_or_else(|| invalid("Not all pages are verified"))
            })
            .collect::<Result<Vec<_>>>()?;
        let manifest = BookManifest {
            version: 1,
            id: id.into(),
            metadata,
            pages,
        };
        manifest.validate()?;
        for page in &manifest.pages {
            self.read_verified(".partial", id, page)?;
        }
        files::atomic_write(
            &self.root,
            &Path::new(".partial").join(id).join("gallery.json"),
            json(&manifest)?.as_bytes(),
        )?;
        if db(self.lock()?.execute("UPDATE tasks SET state='finalizing',error=NULL WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM trash WHERE id=?1)", [id]))? != 1 {
            return Err(invalid("Download was cancelled before finalization"));
        }
        self.commit_finalizing(&manifest)
    }

    fn commit_finalizing(&self, manifest: &BookManifest) -> Result<()> {
        manifest.validate()?;
        if self.has_deletion_intent(&manifest.id)? {
            return Err(invalid(
                "Download cancellation takes precedence over finalization",
            ));
        }
        let partial = self.folder(".partial", &manifest.id)?;
        let target = self.folder("galleries", &manifest.id)?;
        if partial.exists() && target.exists() {
            return Err(invalid(
                "Both partial and completed directories exist; neither was overwritten",
            ));
        }
        let parent = if target.exists() {
            "galleries"
        } else {
            ".partial"
        };
        for page in &manifest.pages {
            self.read_verified(parent, &manifest.id, page)?;
        }
        if !target.exists() {
            fs::rename(partial, &target).map_err(|_| io_error())?;
            files::sync_directory(&self.root.join(".partial"))?;
            files::sync_directory(&self.root.join("galleries"))?;
        }
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        if db(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM trash WHERE id=?1)",
            [&manifest.id],
            |row| row.get::<_, bool>(0),
        ))? {
            return Err(invalid("Download was cancelled before library commit"));
        }
        if !db(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND state='finalizing')",
            [&manifest.id],
            |row| row.get::<_, bool>(0),
        ))? {
            return Err(invalid(
                "Finalizing task no longer exists; no library entry was committed",
            ));
        }
        db(tx.execute(
            "INSERT INTO books(id,manifest,title,title_jpn) VALUES(?1,?2,?3,?4)",
            params![
                manifest.id,
                json(manifest)?,
                manifest.metadata.title,
                manifest.metadata.title_jpn
            ],
        ))?;
        shelf::insert_site_tags(
            &tx,
            &manifest.id,
            &shelf::flat_tags(&manifest.metadata.tags),
        )?;
        db(tx.execute("DELETE FROM tasks WHERE id=?1", [&manifest.id]))?;
        db(tx.commit())
    }

    pub fn recover_finalizing(&self) -> Result<()> {
        // A durable cancel is authoritative even if the download directory was already renamed.
        self.recover_trash()?;
        for task in self.tasks()? {
            if task.state != TaskState::Finalizing {
                self.recover_task_pages(&task.id)?;
                continue;
            }
            self.recover_one_finalizing(&task.id)?;
        }
        self.recover_trash()
    }

    pub(crate) fn recover_one_finalizing(&self, id: &str) -> Result<()> {
        let target = self.folder("galleries", id)?;
        let parent = if target.exists() {
            "galleries"
        } else {
            ".partial"
        };
        let bytes = files::read(
            &self.root,
            &Path::new(parent).join(id).join("gallery.json"),
            64 * 1024 * 1024,
        )?;
        let manifest: BookManifest = parse(
            std::str::from_utf8(&bytes)
                .map_err(|_| invalid("Local manifest is not valid UTF-8"))?,
        )?;
        if manifest.id != id {
            return Err(invalid(
                "Manifest does not belong to the interrupted download",
            ));
        }
        self.commit_finalizing(&manifest)
    }

    pub fn book(&self, id: &str) -> Result<BookManifest> {
        validate_id(id)?;
        let encoded: Option<String> = db(self
            .lock()?
            .query_row(
                "SELECT manifest FROM books WHERE id=?1 AND deleting=0",
                [id],
                |row| row.get(0),
            )
            .optional())?;
        let manifest: BookManifest =
            parse(&encoded.ok_or_else(|| invalid("Local book does not exist"))?)?;
        manifest.validate()?;
        if manifest.id != id {
            return Err(invalid("Local book identity mismatch"));
        }
        Ok(manifest)
    }

    pub fn local_page(&self, id: &str, page: u32) -> Result<(Vec<u8>, BookPage)> {
        let manifest = self.book(id)?;
        let record = manifest
            .pages
            .into_iter()
            .find(|record| record.page == page)
            .ok_or_else(|| invalid("Local page does not exist"))?;
        let bytes = self.read_verified("galleries", id, &record)?;
        Ok((bytes, record))
    }

    pub fn book_tags(&self, id: &str) -> Result<Vec<String>> {
        let connection = self.lock()?;
        let mut statement =
            db(connection.prepare("SELECT tag FROM book_tags WHERE book_id=?1 ORDER BY tag"))?;
        let values = db(statement.query_map([id], |row| row.get::<_, String>(0)))?;
        db(values.collect())
    }

    pub fn tags(&self) -> Result<Vec<String>> {
        let connection = self.lock()?;
        let mut statement = db(connection.prepare("SELECT name FROM tags ORDER BY name"))?;
        let values = db(statement.query_map([], |row| row.get::<_, String>(0)))?;
        db(values.collect())
    }

    pub fn set_tags(&self, id: &str, tags: &[String]) -> Result<()> {
        self.book(id)?;
        if tags.len() > 100 {
            return Err(invalid("A book supports at most 100 local tags"));
        }
        let tags = tags
            .iter()
            .map(|tag| normalize_tag(tag))
            .collect::<Result<Vec<_>>>()?;
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        db(tx.execute("DELETE FROM book_tags WHERE book_id=?1", [id]))?;
        for tag in tags {
            db(tx.execute("INSERT OR IGNORE INTO tags(name) VALUES(?1)", [&tag]))?;
            db(tx.execute(
                "INSERT OR IGNORE INTO book_tags(book_id,tag) VALUES(?1,?2)",
                params![id, tag],
            ))?;
        }
        // shortcut: bound a single JSONL tag-list response; add pagination if libraries need more than 2048 tags.
        if db(tx.query_row("SELECT count(*) FROM tags", [], |row| row.get::<_, u32>(0)))? > 2048 {
            return Err(invalid(
                "Local tag limit reached (2048); delete unused tags before adding more",
            ));
        }
        db(tx.commit())
    }

    pub fn rename_tag(&self, old: &str, new: &str) -> Result<()> {
        let old = normalize_tag(old)?;
        let new = normalize_tag(new)?;
        if old == new {
            return Ok(());
        }
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        if !db(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tags WHERE name=?1)",
            [&old],
            |row| row.get::<_, bool>(0),
        ))? {
            return Err(invalid("Local tag does not exist"));
        }
        db(tx.execute("INSERT OR IGNORE INTO tags(name) VALUES(?1)", [&new]))?;
        db(tx.execute("INSERT OR IGNORE INTO book_tags(book_id,tag) SELECT book_id,?2 FROM book_tags WHERE tag=?1", params![old, new]))?;
        db(tx.execute("DELETE FROM tags WHERE name=?1", [&old]))?;
        db(tx.commit())
    }

    pub fn delete_tag(&self, tag: &str) -> Result<()> {
        let tag = normalize_tag(tag)?;
        db(self
            .lock()?
            .execute("DELETE FROM tags WHERE name=?1", [tag]))?;
        Ok(())
    }

    pub fn remove_book(&self, id: &str) -> Result<()> {
        self.request_remove_book(id)?;
        self.recover_trash()
    }

    pub(crate) fn request_remove_book(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        if self
            .pending_deletions()?
            .iter()
            .any(|(pending, kind)| pending == id && kind == "book")
        {
            return Ok(());
        }
        self.book(id)?;
        self.folder("galleries", id)?;
        self.folder(".trash", id)?;
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        db(tx.execute("UPDATE books SET deleting=1 WHERE id=?1", [id]))?;
        db(tx.execute("INSERT INTO trash(id,kind) VALUES(?1,'book')", [id]))?;
        db(tx.commit())?;
        drop(connection);
        Ok(())
    }

    pub fn remove_task(&self, id: &str) -> Result<()> {
        self.request_cancel(id)?;
        self.recover_trash()
    }

    pub(crate) fn request_cancel(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        if !self.tasks()?.iter().any(|task| task.id == id) {
            return Err(invalid("Download task does not exist"));
        }
        self.task_deletion_source(id)?;
        self.folder(".trash", id)?;
        if self.has_deletion_intent(id)? {
            return Ok(());
        }
        if db(self.lock()?.execute(
            "INSERT INTO trash(id,kind) SELECT id,'task' FROM tasks WHERE id=?1",
            [id],
        ))? != 1
        {
            return Err(invalid(
                "Download has already completed; remove it from the local library instead",
            ));
        }
        Ok(())
    }

    fn has_deletion_intent(&self, id: &str) -> Result<bool> {
        db(self.lock()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM trash WHERE id=?1)",
            [id],
            |row| row.get(0),
        ))
    }

    fn task_deletion_source(&self, id: &str) -> Result<PathBuf> {
        let partial = self.folder(".partial", id)?;
        let completed = self.folder("galleries", id)?;
        if !completed.exists() {
            return Ok(partial);
        }
        if partial.exists() {
            return Err(invalid(
                "Cancellation has conflicting download directories; neither was removed",
            ));
        }
        let task = self.tasks()?.into_iter().find(|task| task.id == id);
        let committed = db(self.lock()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM books WHERE id=?1)",
            [id],
            |row| row.get::<_, bool>(0),
        ))?;
        if !task.is_some_and(|task| task.state == TaskState::Finalizing) && !committed {
            return Err(invalid(
                "Completed directory is not owned by a finalizing download; it was preserved",
            ));
        }
        let bytes = files::read(
            &self.root,
            &Path::new("galleries").join(id).join("gallery.json"),
            64 * 1024 * 1024,
        )?;
        let manifest: BookManifest =
            parse(std::str::from_utf8(&bytes).map_err(|_| invalid("Invalid local manifest"))?)?;
        manifest.validate()?;
        if manifest.id != id {
            return Err(invalid("Cancellation manifest identity does not match"));
        }
        Ok(completed)
    }

    pub(crate) fn pending_deletions(&self) -> Result<Vec<(String, String)>> {
        {
            let connection = self.lock()?;
            let mut statement = db(connection.prepare("SELECT id,kind FROM trash"))?;
            let values = db(statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }))?;
            db(values.collect::<rusqlite::Result<Vec<_>>>())
        }
    }

    pub fn recover_trash(&self) -> Result<()> {
        for (id, _) in self.pending_deletions()? {
            self.recover_deletion(&id)?;
        }
        Ok(())
    }

    pub(crate) fn recover_deletion(&self, id: &str) -> Result<()> {
        let Some((id, kind)) = self
            .pending_deletions()?
            .into_iter()
            .find(|(pending, _)| pending == id)
        else {
            return Ok(());
        };
        let source = match kind.as_str() {
            "book" => self.folder("galleries", &id)?,
            "task" => self.task_deletion_source(&id)?,
            _ => return Err(invalid("Invalid library deletion record")),
        };
        let trash = self.folder(".trash", &id)?;
        if source.exists() {
            if trash.exists() {
                return Err(invalid(
                    "Deletion has conflicting directories; neither was overwritten",
                ));
            }
            fs::rename(&source, &trash).map_err(|_| io_error())?;
            files::sync_directory(source.parent().ok_or_else(io_error)?)?;
            files::sync_directory(trash.parent().ok_or_else(io_error)?)?;
        }
        if trash.exists() {
            reject_symlinks(&self.root, &trash)?;
            fs::remove_dir_all(&trash).map_err(|_| io_error())?;
            files::sync_directory(trash.parent().ok_or_else(io_error)?)?;
        }
        let mut connection = self.lock()?;
        let tx = db(connection.transaction())?;
        if kind == "book" {
            db(tx.execute("DELETE FROM books WHERE id=?1", [&id]))?;
        } else {
            db(tx.execute("DELETE FROM tasks WHERE id=?1", [&id]))?;
            db(tx.execute("DELETE FROM books WHERE id=?1", [&id]))?;
        }
        db(tx.execute("DELETE FROM trash WHERE id=?1", [&id]))?;
        db(tx.commit())?;
        Ok(())
    }
}

fn site_name(site: SiteKind) -> &'static str {
    if site == SiteKind::Eh {
        "eh"
    } else {
        "ex"
    }
}
fn parse_site(site: &str) -> Result<SiteKind> {
    match site {
        "eh" => Ok(SiteKind::Eh),
        "ex" => Ok(SiteKind::Ex),
        _ => Err(invalid("Invalid stored site")),
    }
}
fn normalize_tag(tag: &str) -> Result<String> {
    if tag.chars().any(char::is_control) {
        return Err(invalid("Local tags cannot contain control characters"));
    }
    let tag = tag.trim();
    if tag.is_empty() || tag.chars().count() > 80 || tag.chars().any(char::is_control) {
        return Err(invalid(
            "Local tags must contain 1–80 characters without control characters",
        ));
    }
    Ok(tag.into())
}
fn is_page_filename(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    stem.len() == 6
        && stem.bytes().all(|b| b.is_ascii_digit())
        && matches!(extension, "jpg" | "png" | "gif" | "webp")
}
fn reject_symlinks(root: &Path, directory: &Path) -> Result<()> {
    for entry in fs::read_dir(directory).map_err(|_| io_error())? {
        let entry = entry.map_err(|_| io_error())?;
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| invalid("Library path escapes its root"))?
            .to_path_buf();
        let safe = files::child(root, &relative)?;
        if safe.is_dir() {
            reject_symlinks(root, &safe)?;
        }
    }
    Ok(())
}
