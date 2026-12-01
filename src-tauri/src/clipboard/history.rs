//! Clipboard history, kept in SQLite so it survives restarts. Images are PNG
//! files in a folder next to the database; their rows only hold the file name.
//!
//! The store stays small even if the app is never quit: an entry expires once
//! it has not been copied for the retention period (a week at most), and the
//! history never holds more than [`MAX_ENTRIES`].
//!
//! It also keeps the list of apps whose copies are never recorded, and drops
//! any text entry that holds a secret each time it is opened.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use super::secrets;
use super::{Capture, Captured};
use crate::lock::LockAfter;

/// Oldest entries (and their image files) are dropped past this count.
pub const MAX_ENTRIES: usize = 200;

/// Retention periods offered in the settings, in days. A week is the most.
pub const RETENTION_CHOICES: [u32; 3] = [1, 3, 7];
pub const DEFAULT_RETENTION_DAYS: u32 = 7;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DB_FILE: &str = "history.sqlite3";
const WAL_FILE: &str = "history.sqlite3-wal";
const IMAGES_DIR: &str = "images";
const RETENTION_KEY: &str = "retention_days";
const LOCK_AFTER_KEY: &str = "lock_after";

/// Version 1 of the schema. Never edited: the next versions are migrations on
/// top of it, since users already have a history in this shape.
const SCHEMA_V1: &str = "
    CREATE TABLE entries (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        -- FNV-1a of the kind and the content: copying the same thing again
        -- moves its entry back on top instead of adding a duplicate.
        hash INTEGER NOT NULL UNIQUE,
        kind TEXT NOT NULL CHECK (kind IN ('text', 'image')),
        text TEXT,
        image_file TEXT,
        width INTEGER,
        height INTEGER,
        bytes INTEGER,
        source_app TEXT,
        source_bundle_id TEXT,
        -- Last time it was copied, in ms since the Unix epoch.
        captured_at INTEGER NOT NULL,
        CHECK ((kind = 'text') = (text IS NOT NULL)),
        CHECK ((kind = 'image') = (image_file IS NOT NULL))
    ) STRICT;
    CREATE INDEX entries_by_time ON entries (captured_at);
    CREATE TABLE settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;
";
/// Version 2: apps whose copies are never kept. Seeded once, by the migration
/// (see [`DEFAULT_IGNORED_APPS`]), so an app the user removes stays removed.
const SCHEMA_V2: &str = "
    CREATE TABLE ignored_apps (
        bundle_id TEXT PRIMARY KEY,
        name TEXT NOT NULL
    ) STRICT;
";
const SCHEMA_VERSION: i32 = 2;

/// Password managers, ignored out of the box: `(bundle id, name)`. Added to
/// the list when the database is migrated to version 2, then the user's to
/// edit.
pub const DEFAULT_IGNORED_APPS: [(&str, &str); 9] = [
    ("com.nordsec.nordpass", "NordPass"),
    ("com.apple.Passwords", "Mots de passe"),
    ("com.apple.keychainaccess", "Trousseaux d'accès"),
    ("com.1password.1password", "1Password"),
    ("com.agilebits.onepassword7", "1Password 7"),
    ("com.bitwarden.desktop", "Bitwarden"),
    ("org.keepassxc.keepassxc", "KeePassXC"),
    ("me.proton.pass.electron", "Proton Pass"),
    ("in.sinew.Enpass-Desktop", "Enpass"),
];

const COLUMNS: &str =
    "id, kind, text, image_file, width, height, bytes, source_app, source_bundle_id, captured_at";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipEntry {
    pub id: i64,
    #[serde(flatten)]
    pub content: EntryContent,
    pub source_app: Option<String>,
    pub source_bundle_id: Option<String>,
    /// Milliseconds since the Unix epoch, updated when the same content is
    /// copied again.
    pub captured_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EntryContent {
    Text {
        text: String,
    },
    Image {
        path: PathBuf,
        width: u32,
        height: u32,
        /// Size of the PNG file.
        bytes: u64,
    },
}

/// What the history holds, for the settings panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub texts: u64,
    pub images: u64,
    /// Database and image files together.
    pub disk_bytes: u64,
}

/// An app whose copies are never kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredApp {
    pub bundle_id: String,
    /// What the settings panel shows.
    pub name: String,
}

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Io(io::Error),
    InvalidRetention(u32),
    /// An app to ignore needs a bundle identifier.
    EmptyBundleId,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(err) => write!(f, "history database: {err}"),
            Self::Io(err) => write!(f, "history files: {err}"),
            Self::InvalidRetention(days) => {
                write!(
                    f,
                    "{days} days is not a retention choice ({RETENTION_CHOICES:?})"
                )
            }
            Self::EmptyBundleId => write!(f, "an app needs a bundle identifier"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Self::Db(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct History {
    dir: PathBuf,
    images_dir: PathBuf,
    conn: Mutex<Connection>,
}

impl History {
    /// Opens (or creates) the history in `dir`, then drops what expired
    /// while the app was not running, and any text that holds a secret.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_at(dir, now_ms())
    }

    fn open_at(dir: &Path, now: i64) -> Result<Self> {
        let images_dir = dir.join(IMAGES_DIR);
        create_private_dir(dir)?;
        create_private_dir(&images_dir)?;

        let conn = Connection::open(dir.join(DB_FILE))?;
        // Clipboard content can be sensitive: deleted rows are zeroed and the
        // file shrinks, so what is purged really leaves the disk.
        // `auto_vacuum` only takes effect before the first table exists.
        conn.execute_batch(
            "PRAGMA auto_vacuum = FULL;
             PRAGMA secure_delete = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        migrate(&conn)?;

        let history = Self {
            dir: dir.to_owned(),
            images_dir,
            conn: Mutex::new(conn),
        };
        history.sweep()?;
        // On every open, not once: a pattern added in a later version also
        // cleans what earlier versions kept.
        let secrets = history.purge_secrets()?;
        if secrets > 0 {
            log::warn!("{secrets} entries holding a secret removed from the history");
        }
        history.purge_expired_at(now)?;
        Ok(history)
    }

    /// Adds a capture on top of the history. Content already in the history
    /// is moved back on top instead of being duplicated.
    pub fn record(&self, capture: Capture) -> Result<ClipEntry> {
        self.record_at(capture, now_ms())
    }

    fn record_at(&self, capture: Capture, now: i64) -> Result<ClipEntry> {
        let hash = content_hash(&capture.content);
        let mut conn = self.lock();
        let tx = conn.transaction()?;

        let existing: Option<i64> = tx
            .query_row("SELECT id FROM entries WHERE hash = ?1", [hash], |row| {
                row.get(0)
            })
            .optional()?;

        let id = if let Some(id) = existing {
            tx.execute(
                "UPDATE entries SET captured_at = ?2, source_app = ?3, source_bundle_id = ?4
                 WHERE id = ?1",
                params![id, now, capture.source_app, capture.source_bundle_id],
            )?;
            id
        } else {
            match &capture.content {
                Captured::Text(text) => tx.execute(
                    "INSERT INTO entries (hash, kind, text, source_app, source_bundle_id, captured_at)
                     VALUES (?1, 'text', ?2, ?3, ?4, ?5)",
                    params![hash, text, capture.source_app, capture.source_bundle_id, now],
                )?,
                Captured::Image { png, width, height } => {
                    let file = format!("{:016x}.png", hash.cast_unsigned());
                    fs::write(self.images_dir.join(&file), png)?;
                    tx.execute(
                        "INSERT INTO entries
                         (hash, kind, image_file, width, height, bytes, source_app, source_bundle_id, captured_at)
                         VALUES (?1, 'image', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            hash,
                            file,
                            width,
                            height,
                            i64::try_from(png.len()).unwrap_or(i64::MAX),
                            capture.source_app,
                            capture.source_bundle_id,
                            now
                        ],
                    )?
                }
            };
            tx.last_insert_rowid()
        };

        let evicted = delete_returning_files(
            &tx,
            "DELETE FROM entries WHERE id IN (
                 SELECT id FROM entries ORDER BY captured_at DESC, id DESC LIMIT -1 OFFSET ?1
             ) RETURNING image_file",
            [MAX_ENTRIES as i64],
        )?;
        let entry = self
            .select_one(&tx, id)?
            .ok_or(Error::Db(rusqlite::Error::QueryReturnedNoRows))?;
        tx.commit()?;
        drop(conn);

        self.remove_files(evicted.into_iter().flatten());
        Ok(entry)
    }

    pub fn get(&self, id: i64) -> Result<Option<ClipEntry>> {
        self.select_one(&self.lock(), id)
    }

    /// Moves an entry back on top, as when it is copied again.
    pub fn touch(&self, id: i64) -> Result<Option<ClipEntry>> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE entries SET captured_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.select_one(&conn, id)
    }

    /// Newest first.
    pub fn list(&self) -> Result<Vec<ClipEntry>> {
        let conn = self.lock();
        let mut statement = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM entries ORDER BY captured_at DESC, id DESC LIMIT ?1"
        ))?;
        let entries = statement
            .query_map([MAX_ENTRIES as i64], |row| self.entry_from_row(row))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(entries)
    }

    pub fn retention_days(&self) -> Result<u32> {
        let value: Option<String> = self
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [RETENTION_KEY],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value
            .and_then(|v| v.parse().ok())
            .filter(|days| RETENTION_CHOICES.contains(days))
            .unwrap_or(DEFAULT_RETENTION_DAYS))
    }

    /// Saves the retention period and applies it right away. Returns how many
    /// entries were dropped.
    pub fn set_retention_days(&self, days: u32) -> Result<usize> {
        if !RETENTION_CHOICES.contains(&days) {
            return Err(Error::InvalidRetention(days));
        }
        self.lock().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![RETENTION_KEY, days.to_string()],
        )?;
        self.purge_expired()
    }

    /// Drops the entries not copied for longer than the retention period.
    /// Returns how many were dropped.
    pub fn purge_expired(&self) -> Result<usize> {
        self.purge_expired_at(now_ms())
    }

    fn purge_expired_at(&self, now: i64) -> Result<usize> {
        let cutoff = now - i64::from(self.retention_days()?) * DAY_MS;
        let removed = delete_returning_files(
            &self.lock(),
            "DELETE FROM entries WHERE captured_at < ?1 RETURNING image_file",
            [cutoff],
        )?;
        let count = removed.len();
        self.remove_files(removed.into_iter().flatten());
        Ok(count)
    }

    /// Empties the history: every row, every image file. Returns how many
    /// entries were dropped.
    pub fn clear(&self) -> Result<usize> {
        let conn = self.lock();
        let removed = conn.execute("DELETE FROM entries", [])?;
        forget_deleted(&conn)?;
        drop(conn);

        for file in fs::read_dir(&self.images_dir)? {
            let path = file?.path();
            if let Err(err) = fs::remove_file(&path) {
                log::warn!("could not delete {}: {err}", path.display());
            }
        }
        Ok(removed)
    }

    /// The apps whose copies are never kept, sorted by name.
    pub fn ignored_apps(&self) -> Result<Vec<IgnoredApp>> {
        let conn = self.lock();
        let mut apps = conn
            .prepare("SELECT bundle_id, name FROM ignored_apps")?
            .query_map([], |row| {
                Ok(IgnoredApp {
                    bundle_id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.bundle_id.clone()));
        Ok(apps)
    }

    /// Whether what `bundle_id` copies must be dropped.
    pub fn is_ignored(&self, bundle_id: &str) -> Result<bool> {
        Ok(self.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM ignored_apps WHERE bundle_id = ?1)",
            [bundle_id],
            |row| row.get(0),
        )?)
    }

    /// Stops keeping what `bundle_id` copies, and deletes what it already
    /// copied (image files included, nothing left in the database file).
    /// Returns how many entries were deleted.
    pub fn ignore_app(&self, bundle_id: &str, name: &str) -> Result<usize> {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty() {
            return Err(Error::EmptyBundleId);
        }
        let name = match name.trim() {
            "" => bundle_id,
            name => name,
        };

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO ignored_apps (bundle_id, name) VALUES (?1, ?2)
             ON CONFLICT (bundle_id) DO UPDATE SET name = excluded.name",
            params![bundle_id, name],
        )?;
        let removed = delete_returning_files(
            &tx,
            "DELETE FROM entries WHERE source_bundle_id = ?1 RETURNING image_file",
            [bundle_id],
        )?;
        tx.commit()?;
        if !removed.is_empty() {
            forget_deleted(&conn)?;
        }
        drop(conn);

        let count = removed.len();
        self.remove_files(removed.into_iter().flatten());
        Ok(count)
    }

    /// Keeps what `bundle_id` copies again. What it copied while ignored is
    /// gone for good.
    pub fn unignore_app(&self, bundle_id: &str) -> Result<()> {
        self.lock()
            .execute("DELETE FROM ignored_apps WHERE bundle_id = ?1", [bundle_id])?;
        Ok(())
    }

    /// Deletes the text entries in which a secret is found. Returns how many.
    fn purge_secrets(&self) -> Result<usize> {
        let mut conn = self.lock();
        let leaking: Vec<i64> = conn
            .prepare("SELECT id, text FROM entries WHERE kind = 'text'")?
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, text)| secrets::detect(text).is_some())
            .map(|(id, _)| id)
            .collect();
        if leaking.is_empty() {
            return Ok(0);
        }

        let tx = conn.transaction()?;
        for id in &leaking {
            tx.execute("DELETE FROM entries WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        forget_deleted(&conn)?;
        Ok(leaking.len())
    }

    pub fn stats(&self) -> Result<Stats> {
        let (texts, images, image_bytes): (i64, i64, i64) = self.lock().query_row(
            "SELECT count(*) FILTER (WHERE kind = 'text'),
                    count(*) FILTER (WHERE kind = 'image'),
                    coalesce(sum(bytes), 0)
             FROM entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let db_bytes: u64 = [DB_FILE, WAL_FILE]
            .iter()
            .filter_map(|file| fs::metadata(self.dir.join(file)).ok())
            .map(|meta| meta.len())
            .sum();
        Ok(Stats {
            texts: texts.cast_unsigned(),
            images: images.cast_unsigned(),
            disk_bytes: image_bytes.cast_unsigned() + db_bytes,
        })
    }

    /// Keeps the rows and the image folder in step after a crash or a manual
    /// cleanup: rows whose file is gone, and files no row points to, go.
    fn sweep(&self) -> Result<()> {
        let conn = self.lock();
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, image_file FROM entries WHERE kind = 'image'")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;

        let mut kept = HashSet::new();
        for (id, file) in rows {
            if self.images_dir.join(&file).is_file() {
                kept.insert(file);
            } else {
                log::warn!("image of entry #{id} is missing, dropping the entry");
                conn.execute("DELETE FROM entries WHERE id = ?1", [id])?;
            }
        }
        drop(conn);

        for file in fs::read_dir(&self.images_dir)? {
            let file = file?;
            if !kept.contains(file.file_name().to_string_lossy().as_ref()) {
                let _ = fs::remove_file(file.path());
            }
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn select_one(&self, conn: &Connection, id: i64) -> Result<Option<ClipEntry>> {
        Ok(conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM entries WHERE id = ?1"),
                [id],
                |row| self.entry_from_row(row),
            )
            .optional()?)
    }

    fn entry_from_row(&self, row: &Row<'_>) -> rusqlite::Result<ClipEntry> {
        let kind: String = row.get("kind")?;
        let content = if kind == "image" {
            let file: String = row.get("image_file")?;
            let bytes: i64 = row.get("bytes")?;
            EntryContent::Image {
                path: self.images_dir.join(file),
                width: row.get("width")?,
                height: row.get("height")?,
                bytes: bytes.cast_unsigned(),
            }
        } else {
            EntryContent::Text {
                text: row.get("text")?,
            }
        };
        Ok(ClipEntry {
            id: row.get("id")?,
            content,
            source_app: row.get("source_app")?,
            source_bundle_id: row.get("source_bundle_id")?,
            captured_at: row.get("captured_at")?,
        })
    }

    fn remove_files(&self, files: impl IntoIterator<Item = String>) {
        for file in files {
            let path = self.images_dir.join(file);
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != io::ErrorKind::NotFound
            {
                log::warn!("could not delete {}: {err}", path.display());
            }
        }
    }
}

/// The Touch ID lock setting (see `crate::lock`), in the same table as the retention.
impl History {
    /// What is saved, or the default when nothing valid is.
    pub fn lock_after(&self) -> Result<LockAfter> {
        let value: Option<String> = self
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [LOCK_AFTER_KEY],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value
            .and_then(|key| LockAfter::from_key(&key))
            .unwrap_or(LockAfter::DEFAULT))
    }

    pub fn set_lock_after(&self, after: LockAfter) -> Result<()> {
        self.lock().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![LOCK_AFTER_KEY, after.key()],
        )?;
        Ok(())
    }
}

/// Brings the database to [`SCHEMA_VERSION`], from nothing (a new install) or
/// from any older version, keeping what it holds. All or nothing.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }

    let tx = conn.unchecked_transaction()?;
    if version < 1 {
        tx.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        tx.execute_batch(SCHEMA_V2)?;
        for (bundle_id, name) in DEFAULT_IGNORED_APPS {
            tx.execute(
                "INSERT INTO ignored_apps (bundle_id, name) VALUES (?1, ?2)",
                [bundle_id, name],
            )?;
            // What earlier versions kept from these apps goes too. Their
            // image files no longer have a row: `sweep` deletes them next.
            tx.execute(
                "DELETE FROM entries WHERE source_bundle_id = ?1",
                [bundle_id],
            )?;
        }
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()
}

/// Folds the write-ahead log into the database and empties it: deleted
/// content (zeroed in the database by `secure_delete`) must not linger in
/// the log either.
fn forget_deleted(conn: &Connection) -> rusqlite::Result<()> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

/// Runs a `DELETE … RETURNING image_file` and collects the file names
/// (`None` for text rows).
fn delete_returning_files(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Option<String>>> {
    conn.prepare(sql)?
        .query_map(params, |row| row.get(0))?
        .collect()
}

/// Only the user may read the history: it can hold anything they copied.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// FNV-1a over a kind byte and the content. Unlike `DefaultHasher`, its
/// output never changes between Rust releases, which matters now that the
/// hashes are stored.
fn content_hash(content: &Captured) -> i64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let (kind, bytes): (u8, &[u8]) = match content {
        Captured::Text(text) => (0, text.as_bytes()),
        Captured::Image { png, .. } => (1, png),
    };
    let hash = std::iter::once(&kind)
        .chain(bytes)
        .fold(OFFSET, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        });
    hash.cast_signed()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder per test, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("abajoue-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // In the past, so `touch` (which uses the real clock) moves entries forward.
    const NOW: i64 = 1_700_000_000_000;

    fn text(s: &str) -> Capture {
        Capture {
            content: Captured::Text(s.to_owned()),
            source_app: Some("Notes".into()),
            source_bundle_id: Some("com.apple.Notes".into()),
        }
    }

    fn image(bytes: &[u8]) -> Capture {
        Capture {
            content: Captured::Image {
                png: bytes.to_vec(),
                width: 2,
                height: 1,
            },
            source_app: None,
            source_bundle_id: None,
        }
    }

    fn text_from(s: &str, bundle_id: &str) -> Capture {
        Capture {
            source_bundle_id: Some(bundle_id.into()),
            ..text(s)
        }
    }

    fn image_from(bytes: &[u8], bundle_id: &str) -> Capture {
        Capture {
            source_bundle_id: Some(bundle_id.into()),
            ..image(bytes)
        }
    }

    /// Made up at run time: a realistic key written out in the source would
    /// be flagged by secret scanners.
    fn fake_token() -> String {
        format!("ghp_{}", "a1B2".repeat(9))
    }

    /// Everything the history leaves on disk besides images, as one blob.
    fn disk_content(dir: &Path) -> Vec<u8> {
        [DB_FILE, WAL_FILE, "history.sqlite3-shm"]
            .iter()
            .filter_map(|file| fs::read(dir.join(file)).ok())
            .flatten()
            .collect()
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    /// A database as version 1 of Abajoue left it: a text, an image, a
    /// retention of 3 days, and no `ignored_apps` table.
    fn write_v1_database(dir: &Path) {
        fs::create_dir_all(dir.join(IMAGES_DIR)).unwrap();
        fs::write(
            dir.join(IMAGES_DIR).join("0000000000000002.png"),
            b"old png",
        )
        .unwrap();
        let conn = Connection::open(dir.join(DB_FILE)).unwrap();
        conn.execute_batch("PRAGMA auto_vacuum = FULL; PRAGMA journal_mode = WAL;")
            .unwrap();
        conn.execute_batch(&format!(
            "BEGIN; {SCHEMA_V1} PRAGMA user_version = 1; COMMIT;"
        ))
        .unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO entries (hash, kind, text, source_app, source_bundle_id, captured_at)
             VALUES (1, 'text', 'my old history', 'Notes', 'com.apple.Notes', ?1)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (hash, kind, image_file, width, height, bytes, captured_at)
             VALUES (2, 'image', '0000000000000002.png', 2, 1, 7, ?1)",
            [now - 1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('retention_days', '3')",
            [],
        )
        .unwrap();
    }

    fn user_version(history: &History) -> i32 {
        history
            .lock()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    fn ignored_ids(history: &History) -> Vec<String> {
        history
            .ignored_apps()
            .unwrap()
            .into_iter()
            .map(|app| app.bundle_id)
            .collect()
    }

    fn texts(history: &History) -> Vec<String> {
        history
            .list()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.content {
                EntryContent::Text { text } => Some(text),
                EntryContent::Image { .. } => None,
            })
            .collect()
    }

    fn image_path(entry: &ClipEntry) -> PathBuf {
        match &entry.content {
            EntryContent::Image { path, .. } => path.clone(),
            EntryContent::Text { .. } => panic!("expected an image entry"),
        }
    }

    #[test]
    fn newest_entry_comes_first() {
        let dir = TempDir::new("order");
        let history = History::open(&dir.0).unwrap();
        history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();

        assert_eq!(texts(&history), ["b", "a"]);
    }

    #[test]
    fn copying_again_moves_entry_to_top_without_duplicate() {
        let dir = TempDir::new("dedupe");
        let history = History::open(&dir.0).unwrap();
        let first = history.record_at(text("a"), NOW).unwrap();
        let second = history.record_at(text("b"), NOW + 1).unwrap();
        let again = history.record_at(text("a"), NOW + 2).unwrap();

        assert_eq!(again.id, first.id);
        assert_eq!(again.captured_at, NOW + 2);
        let ids: Vec<_> = history.list().unwrap().iter().map(|e| e.id).collect();
        assert_eq!(ids, [first.id, second.id]);
    }

    #[test]
    fn touch_moves_entry_to_top_and_keeps_its_source() {
        let dir = TempDir::new("touch");
        let history = History::open(&dir.0).unwrap();
        let first = history.record_at(text("a"), NOW).unwrap();
        history.record_at(text("b"), NOW + 1).unwrap();

        let touched = history.touch(first.id).unwrap().unwrap();

        assert_eq!(touched.source_bundle_id.as_deref(), Some("com.apple.Notes"));
        assert!(touched.captured_at > first.captured_at);
        assert_eq!(history.list().unwrap()[0].id, first.id);
        assert!(history.touch(999).unwrap().is_none());
        assert_eq!(history.get(first.id).unwrap().unwrap().id, first.id);
    }

    #[test]
    fn emoji_and_accents_survive_the_database() {
        let dir = TempDir::new("unicode");
        let history = History::open(&dir.0).unwrap();
        let value = "Café crème, naïve « ok » ☕️ 🥕 👨‍👩‍👧 🇫🇷 日本語 — fin";
        history.record(text(value)).unwrap();
        drop(history);

        assert_eq!(texts(&History::open(&dir.0).unwrap()), [value]);
    }

    #[test]
    fn history_survives_a_restart() {
        let dir = TempDir::new("restart");
        let history = History::open(&dir.0).unwrap();
        history.record(text("a")).unwrap();
        let shot = history.record(image(b"png bytes")).unwrap();
        drop(history);

        let reopened = History::open(&dir.0).unwrap();
        let entries = reopened.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, shot.id);
        assert_eq!(fs::read(image_path(&entries[0])).unwrap(), b"png bytes");

        // Ids keep growing: an old id never comes back for another entry.
        let next = reopened.record(text("b")).unwrap();
        assert!(next.id > shot.id);
    }

    #[test]
    fn image_is_written_as_png_file() {
        let dir = TempDir::new("image");
        let history = History::open(&dir.0).unwrap();
        let entry = history.record(image(b"fake png")).unwrap();

        let EntryContent::Image { path, bytes, .. } = &entry.content else {
            panic!("expected an image entry");
        };
        assert!(path.starts_with(dir.0.join(IMAGES_DIR)));
        assert_eq!(fs::read(path).unwrap(), b"fake png");
        assert_eq!(*bytes, 8);
    }

    #[test]
    fn evicted_image_file_is_deleted() {
        let dir = TempDir::new("evict");
        let history = History::open(&dir.0).unwrap();
        let oldest = history.record_at(image(b"oldest"), NOW).unwrap();

        for i in 0..MAX_ENTRIES {
            history
                .record_at(text(&i.to_string()), NOW + 1 + i as i64)
                .unwrap();
        }

        assert_eq!(history.list().unwrap().len(), MAX_ENTRIES);
        assert!(history.get(oldest.id).unwrap().is_none());
        assert!(!image_path(&oldest).exists());
    }

    #[test]
    fn expired_entries_and_their_files_are_purged() {
        let dir = TempDir::new("expire");
        let history = History::open(&dir.0).unwrap();
        let old = history.record_at(image(b"old"), NOW - 8 * DAY_MS).unwrap();
        history.record_at(text("recent"), NOW - DAY_MS).unwrap();

        assert_eq!(history.purge_expired_at(NOW).unwrap(), 1);
        assert_eq!(texts(&history), ["recent"]);
        assert!(!image_path(&old).exists());
    }

    #[test]
    fn opening_purges_what_expired_meanwhile() {
        let dir = TempDir::new("expire-open");
        let history = History::open_at(&dir.0, NOW).unwrap();
        history.record_at(text("old"), NOW).unwrap();
        drop(history);

        let later = History::open_at(&dir.0, NOW + 7 * DAY_MS + 1).unwrap();
        assert!(later.list().unwrap().is_empty());
    }

    #[test]
    fn retention_defaults_to_a_week_and_only_takes_the_offered_choices() {
        let dir = TempDir::new("retention");
        let history = History::open(&dir.0).unwrap();
        assert_eq!(history.retention_days().unwrap(), 7);

        let now = now_ms();
        history
            .record_at(text("two days old"), now - 2 * DAY_MS)
            .unwrap();
        history.record_at(text("fresh"), now).unwrap();

        assert_eq!(history.set_retention_days(1).unwrap(), 1);
        assert_eq!(history.retention_days().unwrap(), 1);
        assert_eq!(texts(&history), ["fresh"]);

        for days in [0, 5, 30] {
            assert!(matches!(
                history.set_retention_days(days),
                Err(Error::InvalidRetention(_))
            ));
        }
        drop(history);
        assert_eq!(History::open(&dir.0).unwrap().retention_days().unwrap(), 1);
    }

    #[test]
    fn lock_defaults_to_ten_minutes_and_the_choice_survives_a_restart() {
        let dir = TempDir::new("lock-after");
        let history = History::open(&dir.0).unwrap();
        assert_eq!(history.lock_after().unwrap(), LockAfter::Min10);

        for choice in LockAfter::CHOICES {
            history.set_lock_after(choice).unwrap();
            assert_eq!(history.lock_after().unwrap(), choice);
        }
        history.set_lock_after(LockAfter::Off).unwrap();
        drop(history);
        assert_eq!(
            History::open(&dir.0).unwrap().lock_after().unwrap(),
            LockAfter::Off
        );
    }

    #[test]
    fn an_unknown_stored_lock_choice_falls_back_to_the_default() {
        let dir = TempDir::new("lock-after-garbage");
        let history = History::open(&dir.0).unwrap();
        history
            .lock()
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, 'whenever')",
                [LOCK_AFTER_KEY],
            )
            .unwrap();
        // Never "off" by accident: an unreadable value asks for Touch ID.
        assert_eq!(history.lock_after().unwrap(), LockAfter::DEFAULT);
    }

    #[test]
    fn the_lock_and_the_retention_settings_do_not_touch_each_other() {
        let dir = TempDir::new("lock-and-retention");
        let history = History::open(&dir.0).unwrap();
        history.set_lock_after(LockAfter::Always).unwrap();
        history.set_retention_days(3).unwrap();
        assert_eq!(history.lock_after().unwrap(), LockAfter::Always);
        assert_eq!(history.retention_days().unwrap(), 3);
    }

    #[test]
    fn clear_empties_everything() {
        let dir = TempDir::new("clear");
        let history = History::open(&dir.0).unwrap();
        history.record(text("a")).unwrap();
        let shot = history.record(image(b"png")).unwrap();
        fs::write(dir.0.join(IMAGES_DIR).join("stray.png"), b"x").unwrap();

        assert_eq!(history.clear().unwrap(), 2);
        assert!(history.list().unwrap().is_empty());
        assert_eq!(fs::read_dir(dir.0.join(IMAGES_DIR)).unwrap().count(), 0);
        let stats = history.stats().unwrap();
        assert_eq!((stats.texts, stats.images), (0, 0));

        let next = history.record(text("b")).unwrap();
        assert!(next.id > shot.id);
    }

    #[test]
    fn stats_count_each_kind_and_the_disk_space() {
        let dir = TempDir::new("stats");
        let history = History::open(&dir.0).unwrap();
        history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();
        history.record(image(&[0; 5000])).unwrap();

        let stats = history.stats().unwrap();
        assert_eq!((stats.texts, stats.images), (2, 1));
        assert!(stats.disk_bytes > 5000);
    }

    #[test]
    fn opening_drops_rows_without_file_and_files_without_row() {
        let dir = TempDir::new("sweep");
        let history = History::open(&dir.0).unwrap();
        let lost = history.record(image(b"lost")).unwrap();
        let kept = history.record(image(b"kept")).unwrap();
        drop(history);
        fs::remove_file(image_path(&lost)).unwrap();
        let stray = dir.0.join(IMAGES_DIR).join("stray.png");
        fs::write(&stray, b"x").unwrap();

        let history = History::open(&dir.0).unwrap();
        let ids: Vec<_> = history.list().unwrap().iter().map(|e| e.id).collect();
        assert_eq!(ids, [kept.id]);
        assert!(!stray.exists());
        assert!(image_path(&kept).exists());
    }

    #[test]
    fn database_shrinks_and_zeroes_what_it_deletes() {
        let dir = TempDir::new("pragmas");
        let history = History::open(&dir.0).unwrap();
        let conn = history.lock();
        let auto_vacuum: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        let secure_delete: i64 = conn
            .query_row("PRAGMA secure_delete", [], |row| row.get(0))
            .unwrap();
        assert_eq!((auto_vacuum, secure_delete), (1, 1));
    }

    #[test]
    fn content_hash_is_stable_across_releases() {
        // FNV-1a of [0] + "Café ☕️" in UTF-8: must never change, the hashes
        // of the stored entries depend on it.
        assert_eq!(
            content_hash(&Captured::Text("Café ☕️".into())),
            -8_347_814_095_649_035_490
        );
        assert_ne!(
            content_hash(&Captured::Text("abc".into())),
            content_hash(&Captured::Image {
                png: b"abc".to_vec(),
                width: 1,
                height: 1
            })
        );
    }

    #[test]
    fn a_new_database_comes_with_the_default_ignored_apps() {
        let dir = TempDir::new("ignored-fresh");
        let history = History::open(&dir.0).unwrap();

        assert_eq!(user_version(&history), SCHEMA_VERSION);
        let names: Vec<_> = history
            .ignored_apps()
            .unwrap()
            .into_iter()
            .map(|app| app.name)
            .collect();
        assert_eq!(
            names,
            [
                "1Password",
                "1Password 7",
                "Bitwarden",
                "Enpass",
                "KeePassXC",
                "Mots de passe",
                "NordPass",
                "Proton Pass",
                "Trousseaux d'accès",
            ]
        );
        for (bundle_id, _) in DEFAULT_IGNORED_APPS {
            assert!(history.is_ignored(bundle_id).unwrap(), "{bundle_id}");
        }
        assert!(!history.is_ignored("com.apple.Notes").unwrap());
        assert!(!history.is_ignored("").unwrap());
    }

    #[test]
    fn opening_a_version_1_database_adds_the_ignored_apps_and_keeps_the_history() {
        let dir = TempDir::new("ignored-v1");
        write_v1_database(&dir.0);

        let history = History::open(&dir.0).unwrap();

        assert_eq!(user_version(&history), 2);
        assert_eq!(
            history.ignored_apps().unwrap().len(),
            DEFAULT_IGNORED_APPS.len()
        );
        assert!(history.is_ignored("com.nordsec.nordpass").unwrap());
        // What the user had is still there.
        let entries = history.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(texts(&history), ["my old history"]);
        assert_eq!(fs::read(image_path(&entries[1])).unwrap(), b"old png");
        assert_eq!(history.retention_days().unwrap(), 3);
        // And it is a working database: new copies go in.
        history.record(text("new")).unwrap();
        assert_eq!(history.list().unwrap().len(), 3);
    }

    #[test]
    fn upgrading_drops_what_password_managers_copied_before() {
        let dir = TempDir::new("ignored-v1-cleanup");
        write_v1_database(&dir.0);
        fs::write(
            dir.0.join(IMAGES_DIR).join("0000000000000003.png"),
            b"secret screenshot",
        )
        .unwrap();
        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        conn.execute(
            "INSERT INTO entries (hash, kind, text, source_app, source_bundle_id, captured_at)
             VALUES (3, 'text', 'hunter2', 'NordPass', 'com.nordsec.nordpass', ?1)",
            [now_ms()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (hash, kind, image_file, width, height, bytes, source_bundle_id, captured_at)
             VALUES (4, 'image', '0000000000000003.png', 2, 1, 17, 'com.apple.Passwords', ?1)",
            [now_ms()],
        )
        .unwrap();
        drop(conn);

        let history = History::open(&dir.0).unwrap();

        assert_eq!(texts(&history), ["my old history"]);
        assert_eq!(history.list().unwrap().len(), 2);
        assert!(!dir.0.join(IMAGES_DIR).join("0000000000000003.png").exists());
    }

    #[test]
    fn a_removed_default_app_does_not_come_back() {
        for from_v1 in [false, true] {
            let dir = TempDir::new(&format!("ignored-removed-{from_v1}"));
            if from_v1 {
                write_v1_database(&dir.0);
            }
            let history = History::open(&dir.0).unwrap();
            history.unignore_app("com.nordsec.nordpass").unwrap();
            assert!(!history.is_ignored("com.nordsec.nordpass").unwrap());
            drop(history);

            let reopened = History::open(&dir.0).unwrap();
            assert!(!reopened.is_ignored("com.nordsec.nordpass").unwrap());
            assert_eq!(
                reopened.ignored_apps().unwrap().len(),
                DEFAULT_IGNORED_APPS.len() - 1
            );
        }
    }

    #[test]
    fn a_failed_migration_changes_nothing() {
        let dir = TempDir::new("ignored-atomic");
        write_v1_database(&dir.0);
        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        // In the way of version 2's table.
        conn.execute_batch("CREATE TABLE ignored_apps (oops TEXT)")
            .unwrap();

        assert!(migrate(&conn).is_err());

        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 1);
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[test]
    fn ignoring_an_app_deletes_what_it_copied_and_nothing_else() {
        let dir = TempDir::new("ignore-app");
        let history = History::open(&dir.0).unwrap();
        let kept = history.record(text("from notes")).unwrap();
        let kept_shot = history
            .record(image_from(b"notes shot", "com.apple.Notes"))
            .unwrap();
        history
            .record(text_from("typed in the vault", "com.example.vault"))
            .unwrap();
        history
            .record(text_from("another vault note", "com.example.vault"))
            .unwrap();
        let vault_shot = history
            .record(image_from(b"vault shot", "com.example.vault"))
            .unwrap();
        assert!(!history.is_ignored("com.example.vault").unwrap());
        assert!(contains(&disk_content(&dir.0), "typed in the vault"));

        let removed = history.ignore_app("com.example.vault", "Vault").unwrap();

        assert_eq!(removed, 3);
        assert!(history.is_ignored("com.example.vault").unwrap());
        assert!(history.ignored_apps().unwrap().contains(&IgnoredApp {
            bundle_id: "com.example.vault".into(),
            name: "Vault".into()
        }));
        let ids: Vec<_> = history.list().unwrap().iter().map(|e| e.id).collect();
        assert_eq!(ids, [kept_shot.id, kept.id]);
        assert!(!image_path(&vault_shot).exists());
        assert!(image_path(&kept_shot).exists());
        // Nothing of it stays in the database file or its log.
        let disk = disk_content(&dir.0);
        assert!(!contains(&disk, "typed in the vault"));
        assert!(!contains(&disk, "another vault note"));
        assert!(contains(&disk, "from notes"));
    }

    #[test]
    fn ignoring_an_app_again_renames_it_and_removes_nothing() {
        let dir = TempDir::new("ignore-twice");
        let history = History::open(&dir.0).unwrap();

        assert_eq!(history.ignore_app("com.example.vault", "Vault").unwrap(), 0);
        assert_eq!(
            history
                .ignore_app("com.example.vault", "Coffre-fort")
                .unwrap(),
            0
        );
        assert_eq!(
            history.ignore_app("com.example.other", "  ").unwrap(),
            0,
            "a blank name falls back to the bundle id"
        );

        let apps = history.ignored_apps().unwrap();
        assert!(apps.iter().any(|a| a.name == "Coffre-fort"));
        assert!(apps.iter().any(|a| a.name == "com.example.other"));
        assert_eq!(
            apps.iter()
                .filter(|a| a.bundle_id == "com.example.vault")
                .count(),
            1
        );
    }

    #[test]
    fn an_ignored_app_can_be_kept_again() {
        let dir = TempDir::new("unignore");
        let history = History::open(&dir.0).unwrap();
        history
            .record(text_from("old", "com.example.vault"))
            .unwrap();
        history.ignore_app("com.example.vault", "Vault").unwrap();

        history.unignore_app("com.example.vault").unwrap();
        // Unknown apps are not an error.
        history.unignore_app("com.example.never-ignored").unwrap();

        assert!(!history.is_ignored("com.example.vault").unwrap());
        assert!(!ignored_ids(&history).contains(&"com.example.vault".to_owned()));
        // What was deleted stays deleted.
        assert!(history.list().unwrap().is_empty());
    }

    #[test]
    fn an_app_to_ignore_needs_a_bundle_id() {
        let dir = TempDir::new("ignore-empty");
        let history = History::open(&dir.0).unwrap();
        history.record(text("kept")).unwrap();

        for bundle_id in ["", "   "] {
            assert!(matches!(
                history.ignore_app(bundle_id, "Nothing"),
                Err(Error::EmptyBundleId)
            ));
        }
        assert_eq!(
            history.ignored_apps().unwrap().len(),
            DEFAULT_IGNORED_APPS.len()
        );
        assert_eq!(history.list().unwrap().len(), 1);
    }

    #[test]
    fn opening_removes_the_texts_that_hold_a_secret() {
        let dir = TempDir::new("secrets");
        let history = History::open(&dir.0).unwrap();
        let token = fake_token();
        history.record(text("a normal copy")).unwrap();
        history
            .record(text(&format!("# prod\nAPI_KEY={token}\nPORT=8080")))
            .unwrap();
        history
            .record(text(&format!(
                "{}://app:{}@db:5432/prod",
                "postgres", "hunter2"
            )))
            .unwrap();
        let shot = history.record(image(b"a screenshot")).unwrap();
        assert_eq!(history.list().unwrap().len(), 4);
        drop(history);
        // It is on disk, as earlier versions would have left it.
        assert!(contains(&disk_content(&dir.0), &token));

        let history = History::open(&dir.0).unwrap();

        assert_eq!(texts(&history), ["a normal copy"]);
        assert_eq!(history.list().unwrap().len(), 2);
        assert!(image_path(&shot).exists());
        let disk = disk_content(&dir.0);
        assert!(!contains(&disk, &token));
        assert!(!contains(&disk, "hunter2"));
        assert!(contains(&disk, "a normal copy"));
    }

    #[test]
    fn secrets_are_looked_for_on_every_open() {
        let dir = TempDir::new("secrets-every-open");
        let history = History::open(&dir.0).unwrap();
        history.record(text("fine")).unwrap();
        drop(history);
        assert_eq!(texts(&History::open(&dir.0).unwrap()), ["fine"]);

        // A secret that slipped in between two launches goes at the next one.
        let history = History::open(&dir.0).unwrap();
        history.record(text(&fake_token())).unwrap();
        assert_eq!(history.list().unwrap().len(), 2);
        drop(history);

        assert_eq!(texts(&History::open(&dir.0).unwrap()), ["fine"]);
    }

    #[test]
    fn ignored_apps_serialize_for_the_frontend() {
        let dir = TempDir::new("ignored-json");
        let history = History::open(&dir.0).unwrap();
        let json = serde_json::to_value(history.ignored_apps().unwrap()).unwrap();

        assert_eq!(json[0]["bundleId"], "com.1password.1password");
        assert_eq!(json[0]["name"], "1Password");
        assert!(json[0].get("bundle_id").is_none());
    }

    #[test]
    fn serializes_for_the_frontend() {
        let dir = TempDir::new("json");
        let history = History::open(&dir.0).unwrap();
        let entry = history.record(text("hello")).unwrap();
        let json = serde_json::to_value(&entry).unwrap();

        assert_eq!(json["kind"], "text");
        assert_eq!(json["text"], "hello");
        assert_eq!(json["sourceBundleId"], "com.apple.Notes");
        assert!(json.get("hash").is_none());

        let stats = serde_json::to_value(history.stats().unwrap()).unwrap();
        assert_eq!(stats["texts"], 1);
        assert!(stats["diskBytes"].as_u64().unwrap() > 0);
    }
}
