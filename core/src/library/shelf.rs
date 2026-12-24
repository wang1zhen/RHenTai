//! Organizing the library: searching, reading state, history and export.
use super::{
    db, files, gallery_id, invalid, io_error, parse_site, site_name, sql_gid, validate_id,
    LibraryStore, LocalBook, Result,
};
use crate::site::SiteKind;
use rusqlite::{params, OptionalExtension};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PAGE: u32 = 20;
const HISTORY_LIMIT: u32 = 2000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReadState {
    #[default]
    Unread,
    Reading,
    Finished,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Added,
    Title,
    Read,
}

#[derive(Debug, Clone, Default)]
pub struct BookQuery {
    /// Matches titles and the site's tags.
    pub text: String,
    /// A local tag.
    pub tag: Option<String>,
    /// A site tag such as `artist:name`.
    pub site_tag: Option<String>,
    pub state: Option<ReadState>,
    pub order: Order,
    pub offset: u32,
}

/// A gallery that was opened before.
#[derive(Debug, Clone, PartialEq)]
pub struct Visit {
    pub site: SiteKind,
    pub gid: u64,
    pub token: String,
    pub title: String,
    pub category: String,
    pub thumb_url: String,
    pub page_count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub visit: Visit,
    pub progress: Option<u32>,
    pub finished: bool,
}

pub fn flat_tags(tags: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    tags.iter()
        .flat_map(|(namespace, tags)| tags.iter().map(move |tag| format!("{namespace}:{tag}")))
        .collect()
}

impl LibraryStore {
    pub fn find_books(&self, query: &BookQuery) -> Result<Vec<LocalBook>> {
        let state = match query.state {
            None => "1",
            Some(ReadState::Unread) => "p.page IS NULL",
            Some(ReadState::Reading) => "p.finished=0",
            Some(ReadState::Finished) => "p.finished=1",
        };
        let order = match query.order {
            Order::Added => "b.rowid DESC",
            Order::Title => "b.title COLLATE NOCASE, b.rowid DESC",
            Order::Read => "p.updated_at IS NULL, p.updated_at DESC, b.rowid DESC",
        };
        let sql = format!(
            "SELECT b.id,p.page,p.finished FROM books b
             LEFT JOIN progress p ON p.site=substr(b.id,1,2) AND p.gid=CAST(substr(b.id,4) AS INTEGER)
             WHERE b.deleting=0
             AND (b.title LIKE '%'||?1||'%' OR b.title_jpn LIKE '%'||?1||'%'
                  OR EXISTS(SELECT 1 FROM site_tags s WHERE s.book_id=b.id AND CASE WHEN instr(?1,':') THEN s.tag
                             ELSE substr(s.tag,instr(s.tag,':')+1) END LIKE '%'||?1||'%'))
             AND (?2 IS NULL OR EXISTS(SELECT 1 FROM book_tags t WHERE t.book_id=b.id AND t.tag=?2))
             AND (?3 IS NULL OR EXISTS(SELECT 1 FROM site_tags s WHERE s.book_id=b.id AND s.tag=?3))
             AND {state} ORDER BY {order} LIMIT {PAGE} OFFSET ?4"
        );
        type Row = (String, Option<u32>, Option<bool>);
        let found: Vec<Row> = {
            let connection = self.lock()?;
            let mut statement = db(connection.prepare(&sql))?;
            let rows = db(statement.query_map(
                params![query.text, query.tag, query.site_tag, query.offset],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ))?;
            db(rows.collect::<rusqlite::Result<_>>())?
        };
        found
            .into_iter()
            .map(|(id, page, finished)| {
                Ok(LocalBook {
                    metadata: self.book(&id)?.metadata,
                    tags: self.book_tags(&id)?,
                    site_tags: self.site_tags(&id)?,
                    page,
                    state: match finished {
                        None => ReadState::Unread,
                        Some(false) => ReadState::Reading,
                        Some(true) => ReadState::Finished,
                    },
                    id,
                })
            })
            .collect()
    }

    pub fn site_tags(&self, id: &str) -> Result<Vec<String>> {
        let connection = self.lock()?;
        let mut statement =
            db(connection.prepare("SELECT tag FROM site_tags WHERE book_id=?1 ORDER BY tag"))?;
        let rows = db(statement.query_map([id], |row| row.get(0)))?;
        db(rows.collect())
    }

    /// Artists and circles found in the library, for filtering.
    pub fn creators(&self) -> Result<Vec<String>> {
        let connection = self.lock()?;
        let mut statement = db(connection.prepare(
            "SELECT DISTINCT s.tag FROM site_tags s JOIN books b ON b.id=s.book_id
             WHERE b.deleting=0 AND (s.tag LIKE 'artist:%' OR s.tag LIKE 'group:%')
             ORDER BY substr(s.tag,instr(s.tag,':')+1) COLLATE NOCASE",
        ))?;
        let rows = db(statement.query_map([], |row| row.get(0)))?;
        db(rows.collect())
    }

    /// Records the site's current tags for a downloaded gallery; anything else is ignored.
    /// Books from before version 0.3 get their tags this way.
    pub fn refresh_site_tags(
        &self,
        site: SiteKind,
        gid: u64,
        token: &str,
        tags: &[String],
    ) -> Result<()> {
        let id = gallery_id(site, gid, token)?;
        if tags.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock()?;
        let known: bool = db(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM books WHERE id=?1)",
            [&id],
            |row| row.get(0),
        ))?;
        if !known {
            return Ok(());
        }
        let tx = db(connection.transaction())?;
        db(tx.execute("DELETE FROM site_tags WHERE book_id=?1", [&id]))?;
        insert_site_tags(&tx, &id, tags)?;
        db(tx.commit())
    }

    pub fn save_progress(&self, site: SiteKind, gid: u64, page: u32, finished: bool) -> Result<()> {
        if gid == 0 || page == 0 || page > 100_000 {
            return Err(invalid("Invalid reading progress"));
        }
        // Looking into a finished book again does not make it unfinished.
        db(self.lock()?.execute(
            "INSERT INTO progress(site,gid,page,finished,updated_at) VALUES(?1,?2,?3,?4,unixepoch())
             ON CONFLICT(site,gid) DO UPDATE SET page=excluded.page,
             finished=max(finished,excluded.finished),updated_at=excluded.updated_at",
            params![site_name(site), sql_gid(gid)?, page, finished],
        ))?;
        Ok(())
    }

    pub fn progress(&self, site: SiteKind, gid: u64) -> Result<Option<u32>> {
        if gid == 0 {
            return Err(invalid("Invalid gallery ID"));
        }
        db(self
            .lock()?
            .query_row(
                "SELECT page FROM progress WHERE site=?1 AND gid=?2",
                params![site_name(site), sql_gid(gid)?],
                |row| row.get(0),
            )
            .optional())
    }

    pub fn record_visit(&self, visit: &Visit) -> Result<()> {
        gallery_id(visit.site, visit.gid, &visit.token)?;
        let short = |text: &str| text.chars().take(1024).collect::<String>();
        let connection = self.lock()?;
        db(connection.execute(
            "INSERT OR REPLACE INTO history(site,gid,token,title,category,thumb_url,page_count,opened_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,unixepoch('subsec'))",
            params![
                site_name(visit.site),
                sql_gid(visit.gid)?,
                visit.token,
                short(&visit.title),
                short(&visit.category),
                short(&visit.thumb_url),
                visit.page_count
            ],
        ))?;
        db(connection.execute(
            "DELETE FROM history WHERE rowid IN
             (SELECT rowid FROM history ORDER BY opened_at DESC LIMIT -1 OFFSET ?1)",
            [HISTORY_LIMIT],
        ))?;
        Ok(())
    }

    pub fn history(&self, text: &str, offset: u32) -> Result<Vec<HistoryEntry>> {
        let connection = self.lock()?;
        let mut statement = db(connection.prepare(
            "SELECT h.site,h.gid,h.token,h.title,h.category,h.thumb_url,h.page_count,p.page,p.finished
             FROM history h LEFT JOIN progress p ON p.site=h.site AND p.gid=h.gid
             WHERE h.title LIKE '%'||?1||'%' ORDER BY h.opened_at DESC LIMIT ?2 OFFSET ?3",
        ))?;
        let mut rows = db(statement.query(params![text, PAGE, offset]))?;
        let mut entries = Vec::new();
        while let Some(row) = db(rows.next())? {
            let site: String = db(row.get(0))?;
            entries.push(HistoryEntry {
                visit: Visit {
                    site: parse_site(&site)?,
                    gid: u64::try_from(db(row.get::<_, i64>(1))?)
                        .map_err(|_| invalid("Invalid stored gallery ID"))?,
                    token: db(row.get(2))?,
                    title: db(row.get(3))?,
                    category: db(row.get(4))?,
                    thumb_url: db(row.get(5))?,
                    page_count: db(row.get(6))?,
                },
                progress: db(row.get(7))?,
                finished: db(row.get::<_, Option<bool>>(8))?.unwrap_or(false),
            });
        }
        Ok(entries)
    }

    /// Forgets one gallery, or all of them. Reading positions stay.
    pub fn forget_history(&self, only: Option<(SiteKind, u64)>) -> Result<()> {
        let connection = self.lock()?;
        db(match only {
            Some((site, gid)) => connection.execute(
                "DELETE FROM history WHERE site=?1 AND gid=?2",
                params![site_name(site), sql_gid(gid)?],
            ),
            None => connection.execute("DELETE FROM history", []),
        })?;
        Ok(())
    }

    /// Writes a verified copy of a book as a CBZ file into `directory` and returns its path.
    /// An existing file is never replaced.
    pub fn export_cbz(&self, id: &str, directory: &Path) -> Result<PathBuf> {
        validate_id(id)?;
        // A library containing files it does not know refuses to open.
        let directory = &directory.canonicalize().map_err(|_| io_error())?;
        if directory.starts_with(self.root()) {
            return Err(invalid("Books cannot be exported into the library"));
        }
        let manifest = self.book(id)?;
        let tags = self.site_tags(id)?;
        let name = export_name(&manifest.metadata.title, manifest.metadata.gid);
        let temporary = directory.join(format!(".{name}.part"));
        let result = (|| {
            let file = fs::File::create(&temporary).map_err(|_| io_error())?;
            let mut archive = zip::ZipWriter::new(std::io::BufWriter::new(file));
            // Images are compressed already.
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            let mut add = |name: &str, bytes: &[u8]| {
                archive.start_file(name, options).map_err(|_| io_error())?;
                archive.write_all(bytes).map_err(|_| io_error())
            };
            add("ComicInfo.xml", comic_info(&manifest, &tags).as_bytes())?;
            for page in &manifest.pages {
                add(
                    &page.filename()?,
                    &self.read_verified("galleries", id, page)?,
                )?;
            }
            let file = archive
                .finish()
                .map_err(|_| io_error())?
                .into_inner()
                .map_err(|_| io_error())?;
            file.sync_all().map_err(|_| io_error())?;
            for copy in 1..1000 {
                let target = directory.join(match copy {
                    1 => format!("{name}.cbz"),
                    _ => format!("{name} ({copy}).cbz"),
                });
                if !target.try_exists().map_err(|_| io_error())? {
                    fs::rename(&temporary, &target).map_err(|_| io_error())?;
                    return Ok(target);
                }
            }
            Err(invalid("Too many exports with the same name"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    /// A copy of the database from before an upgrade, in case the upgrade goes wrong.
    pub(super) fn back_up(
        connection: &rusqlite::Connection,
        root: &Path,
        name: &str,
    ) -> Result<()> {
        let temporary = files::child(root, Path::new(&format!("{name}.part")))?;
        let target = files::child(root, Path::new(name))?;
        if temporary.exists() {
            fs::remove_file(&temporary).map_err(|_| io_error())?;
        }
        db(connection.execute("VACUUM INTO ?1", [temporary.to_str().ok_or_else(io_error)?]))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))
                .map_err(|_| io_error())?;
        }
        // Windows flushes only through a writable handle.
        fs::OpenOptions::new()
            .write(true)
            .open(&temporary)
            .and_then(|file| file.sync_all())
            .map_err(|_| io_error())?;
        fs::rename(&temporary, &target).map_err(|_| io_error())?;
        files::sync_directory(root)
    }
}

pub(super) fn insert_site_tags(
    connection: &rusqlite::Connection,
    id: &str,
    tags: &[String],
) -> Result<()> {
    for tag in tags.iter().take(1000) {
        db(connection.execute(
            "INSERT OR IGNORE INTO site_tags(book_id,tag) VALUES(?1,?2)",
            params![id, tag],
        ))?;
    }
    Ok(())
}

/// A file name that every supported system accepts, unique per gallery.
fn export_name(title: &str, gid: u64) -> String {
    let mut name = String::new();
    for c in title.chars() {
        // Leaves room for the suffixes below the usual limit of 255 bytes.
        if name.len() + c.len_utf8() > 180 {
            break;
        }
        let bad = c.is_control() || r#"/\:*?"<>|"#.contains(c);
        name.push(if bad { '_' } else { c });
    }
    let name = name.trim_matches([' ', '.']);
    format!("{} [{gid}]", if name.is_empty() { "RHenTai" } else { name })
}

fn comic_info(manifest: &super::BookManifest, tags: &[String]) -> String {
    let data = &manifest.metadata;
    let named = |namespace: &str| {
        tags.iter()
            .filter_map(|tag| tag.strip_prefix(namespace)?.strip_prefix(':'))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let language = match data.language.as_deref().map(str::to_ascii_lowercase) {
        Some(name) => match name.split_whitespace().next().unwrap_or("") {
            "japanese" => "ja",
            "chinese" => "zh",
            "english" => "en",
            "korean" => "ko",
            _ => "",
        },
        None => "",
    };
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n");
    for (element, value) in [
        ("Title", data.title.clone()),
        ("Series", data.title_jpn.clone().unwrap_or_default()),
        ("Writer", named("artist")),
        ("Publisher", named("group")),
        ("Characters", named("character")),
        ("Genre", data.category.clone()),
        ("Tags", tags.join(", ")),
        (
            "Web",
            format!("{}/g/{}/{}/", data.site.base_url(), data.gid, data.token),
        ),
        ("LanguageISO", language.into()),
        ("PageCount", data.page_count.to_string()),
    ] {
        if !value.is_empty() {
            let value = value
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            xml.push_str(&format!("  <{element}>{value}</{element}>\n"));
        }
    }
    xml.push_str("</ComicInfo>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::export_name;

    #[test]
    fn exported_names_work_on_every_system() {
        assert_eq!(export_name("a/b: c?", 7), "a_b_ c_ [7]");
        assert_eq!(export_name("...", 7), "RHenTai [7]");
        let long = export_name(&"书".repeat(500), 7);
        assert!(long.len() < 200 && long.ends_with("书 [7]"));
    }
}
