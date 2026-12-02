//! Clipboard history, kept in SQLite so it survives restarts, and encrypted so
//! that what is on disk reads as nothing without the user's Touch ID (see
//! `crate::crypto` for the keys and the formats). Images are encrypted files
//! in a folder next to the database, under random names; their rows only hold
//! the name.
//!
//! What stays in clear is what the history needs while it is locked, when
//! captures keep coming in and old entries keep expiring: the id, the kind,
//! the time of the copy, the size of an image, how the entry's key is wrapped
//! and the dedupe hash. The text, the app it came from and the size of an
//! image are encrypted with the entry's own key.
//!
//! The store stays small even if the app is never quit: an entry expires once
//! it has not been copied for the retention period (a week at most), and the
//! history never holds more than [`MAX_ENTRIES`].
//!
//! It also keeps the list of apps whose copies are never recorded, and drops
//! any text entry that holds a secret each time the history is unlocked (the
//! only moment texts can be read).
//!
//! # Locked and unlocked
//!
//! The history key (HK) is in memory only while the history is unlocked (see
//! [`KeyRing`]); [`History::unlock`] is the one place that asks the Secure
//! Enclave for it. Recording, expiring, evicting and clearing work either way.
//! An entry captured while locked has its key wrapped to the Secure Enclave
//! and no dedupe hash; unlocking turns those wraps into ones under HK, so the
//! next unlock costs a single operation of the Secure Enclave, and merges the
//! duplicates.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::secrets;
use super::{Capture, Captured};
use crate::crypto::{self, PUBLIC_KEY_LEN, Secret, label};
use crate::enclave::{Enclave, EnclaveError};
use crate::lock::{LOCKED_ERROR, LockAfter};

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
const LAST_VERSION_KEY: &str = "last_version";
/// Set by the migration to version 3 until the database file and its log
/// were rewritten without the plaintext it used to hold (see `scrub`).
const SCRUB_PENDING_KEY: &str = "scrub_pending";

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
/// Version 3: encryption. `entries` is rebuilt (as `entries_next`, renamed
/// once it is filled) and the Secure Enclave key is stored.
const SCHEMA_V3: &str = "
    -- One row: the handle of the Secure Enclave key (only this Mac's chip can
    -- use it), its public key, and the history key wrapped to it.
    CREATE TABLE enclave (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        key_blob BLOB NOT NULL,
        public_key BLOB NOT NULL,
        wrapped_history_key BLOB NOT NULL
    ) STRICT;
    CREATE TABLE entries_next (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        kind TEXT NOT NULL CHECK (kind IN ('text', 'image')),
        -- Last time it was copied, in ms since the Unix epoch.
        captured_at INTEGER NOT NULL,
        -- Size of the PNG, for images only: a text's size stays secret.
        bytes INTEGER,
        -- How `wrapped_key` is wrapped: to the Secure Enclave (captured while
        -- locked), or under the history key.
        wrap TEXT NOT NULL CHECK (wrap IN ('enclave', 'history')),
        wrapped_key BLOB NOT NULL,
        -- HMAC of the content under a key derived from the history key, so
        -- that copying the same thing again moves its entry back on top.
        -- NULL for an entry captured while locked, until the next unlock.
        hash INTEGER UNIQUE,
        -- Random name of the encrypted PNG, in the images folder.
        image_file TEXT,
        -- The text, the source app and the size, sealed with the entry's key.
        payload BLOB NOT NULL,
        CHECK ((kind = 'image') = (image_file IS NOT NULL)),
        CHECK ((kind = 'image') = (bytes IS NOT NULL)),
        CHECK (hash IS NULL OR wrap = 'history')
    ) STRICT;
";
const SCHEMA_VERSION: i32 = 3;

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

const COLUMNS: &str = "id, kind, captured_at, bytes, wrap, wrapped_key, image_file, payload";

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
    /// The picture itself is not in here: it is served decrypted, from memory,
    /// by `abajoue-image://localhost/<id>` (see `crate::images`).
    Image {
        width: u32,
        height: u32,
        /// Size of the PNG.
        bytes: u64,
    },
}

/// What an entry holds, decrypted, to put it back on the pasteboard. Wiped
/// from memory when dropped.
pub enum Plain {
    Text(Zeroizing<String>),
    Image(Zeroizing<Vec<u8>>),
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
    Crypto(crypto::Error),
    Enclave(EnclaveError),
    InvalidRetention(u32),
    /// An app to ignore needs a bundle identifier.
    EmptyBundleId,
    /// The history is locked: its content cannot be read.
    Locked,
    /// The Secure Enclave key (or what was wrapped to it) cannot be used any
    /// more. The history is unreadable for good: see [`History::reset`].
    KeyLost,
    /// An unlock is already waiting for the user.
    Busy,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(err) => write!(f, "history database: {err}"),
            Self::Io(err) => write!(f, "history files: {err}"),
            Self::Crypto(err) => write!(f, "history encryption: {err}"),
            Self::Enclave(err) => write!(f, "history encryption: {err}"),
            Self::InvalidRetention(days) => {
                write!(
                    f,
                    "{days} days is not a retention choice ({RETENTION_CHOICES:?})"
                )
            }
            Self::EmptyBundleId => write!(f, "an app needs a bundle identifier"),
            // What the commands return while locked: the frontend tells it
            // apart by this exact text.
            Self::Locked => f.write_str(LOCKED_ERROR),
            Self::KeyLost => f.write_str("the key of the history cannot be used any more"),
            Self::Busy => f.write_str("the history is already being unlocked"),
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

impl From<crypto::Error> for Error {
    fn from(err: crypto::Error) -> Self {
        Self::Crypto(err)
    }
}

impl From<EnclaveError> for Error {
    fn from(err: EnclaveError) -> Self {
        Self::Enclave(err)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Where the history key lives while the history is unlocked: shared between
/// the history, which needs it, and the lock, which empties it whenever it
/// locks, whatever the reason. Never anywhere else.
#[derive(Clone, Default)]
pub struct KeyRing(Arc<Mutex<Option<Secret>>>);

impl KeyRing {
    fn slot(&self) -> MutexGuard<'_, Option<Secret>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_open(&self) -> bool {
        self.slot().is_some()
    }

    pub(crate) fn set(&self, key: Secret) {
        *self.slot() = Some(key);
    }

    /// Drops the key, which wipes it from memory.
    pub fn clear(&self) {
        *self.slot() = None;
    }

    /// A copy for the duration of one operation (wiped when dropped).
    fn get(&self) -> Option<Secret> {
        self.slot().as_ref().map(|key| Zeroizing::new(**key))
    }
}

pub struct History {
    dir: PathBuf,
    images_dir: PathBuf,
    conn: Mutex<Connection>,
    enclave: Arc<dyn Enclave>,
    keys: KeyRing,
    /// `Some` while an unlock waits for the user. A capture that comes in
    /// then is wrapped to the Secure Enclave like any capture made while
    /// locked, and its key is also kept here, so the unlock can re-wrap it
    /// without asking for Touch ID a second time. Lock order: `conn` first.
    unlocking: Mutex<Option<Vec<(i64, Secret)>>>,
    /// The last unlock found the key unusable: starting over is offered.
    key_lost: AtomicBool,
}

impl History {
    /// Opens (or creates) the history in `dir`, then drops what expired
    /// while the app was not running. The first time (and for a history from
    /// before the encryption), the key is made in the Secure Enclave, and what
    /// was kept is encrypted. Fails closed: with no Secure Enclave, nothing
    /// is kept in clear instead.
    ///
    /// The history starts locked; [`KeyRing`] is empty until `unlock`.
    pub fn open(dir: &Path, enclave: Arc<dyn Enclave>) -> Result<Self> {
        Self::open_at(dir, enclave, now_ms())
    }

    fn open_at(dir: &Path, enclave: Arc<dyn Enclave>, now: i64) -> Result<Self> {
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
        migrate(&conn, enclave.as_ref(), &images_dir)?;

        let history = Self {
            dir: dir.to_owned(),
            images_dir,
            conn: Mutex::new(conn),
            enclave,
            keys: KeyRing::default(),
            unlocking: Mutex::new(None),
            key_lost: AtomicBool::new(false),
        };
        history.sweep()?;
        history.finish_scrub();
        history.purge_expired_at(now)?;
        Ok(history)
    }

    /// The place the history key lives in, for the lock to empty.
    pub fn keyring(&self) -> KeyRing {
        self.keys.clone()
    }

    /// Whether the last unlock found the Secure Enclave key unusable.
    pub fn key_lost(&self) -> bool {
        self.key_lost.load(Ordering::Relaxed)
    }

    /// Adds a capture on top of the history. Content already in the history
    /// is moved back on top instead of being duplicated (only while unlocked:
    /// the dedupe hash needs the history key, the next unlock merges what was
    /// captured meanwhile).
    pub fn record(&self, capture: Capture) -> Result<ClipEntry> {
        self.record_at(capture, now_ms())
    }

    fn record_at(&self, capture: Capture, now: i64) -> Result<ClipEntry> {
        // Everything under one hold of the connection: whether the history
        // is unlocked is decided once, and an unlock cannot slip in between
        // the insert and the moment it is noted for the unlock to find.
        let mut conn = self.lock();
        let hk = self.keys.get();
        let mut new_file = None;
        let mut stale = Vec::new();
        let recorded = self.record_in(
            &mut conn,
            hk.as_ref(),
            &capture,
            now,
            &mut new_file,
            &mut stale,
        );
        drop(conn);
        match recorded {
            Ok(id) => {
                self.remove_files(stale);
                Ok(clip_entry(id, &capture, now))
            }
            Err(err) => {
                self.remove_files(new_file);
                Err(err)
            }
        }
    }

    fn record_in(
        &self,
        conn: &mut Connection,
        hk: Option<&Secret>,
        capture: &Capture,
        now: i64,
        new_file: &mut Option<String>,
        stale: &mut Vec<String>,
    ) -> Result<i64> {
        let tx = conn.transaction()?;
        let id = match hk {
            Some(hk) => self.store_open(&tx, hk, capture, now, new_file, stale)?,
            None => self.store_locked(&tx, capture, now, new_file)?,
        };
        stale.extend(
            delete_returning_files(
                &tx,
                "DELETE FROM entries WHERE id IN (
                     SELECT id FROM entries ORDER BY captured_at DESC, id DESC LIMIT -1 OFFSET ?1
                 ) RETURNING image_file",
                [MAX_ENTRIES as i64],
            )?
            .into_iter()
            .flatten(),
        );
        tx.commit()?;
        Ok(id)
    }

    /// The history is unlocked: the entry gets a dedupe hash and a key
    /// wrapped under the history key.
    fn store_open(
        &self,
        tx: &Connection,
        hk: &Secret,
        capture: &Capture,
        now: i64,
        new_file: &mut Option<String>,
        stale: &mut Vec<String>,
    ) -> Result<i64> {
        let (kind, content) = content_of(&capture.content);
        let hash = crypto::dedupe_hash(hk, kind.byte(), content);

        let twin = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM entries WHERE hash = ?1"),
                [hash],
                Stored::from_row,
            )
            .optional()?;
        if let Some(twin) = twin {
            // The same thing again: back on top, with the app it comes from now.
            match twin.refresh(tx, hk, capture, now) {
                Ok(()) => return Ok(twin.id),
                Err(err) => {
                    // Unreadable (altered, or made with another key): it can
                    // never be shown, and would block this content for good.
                    log::warn!("entry #{} cannot be opened, replacing it: {err}", twin.id);
                    tx.execute("DELETE FROM entries WHERE id = ?1", [twin.id])?;
                    stale.extend(twin.image_file);
                }
            }
        }

        let key = crypto::random_secret()?;
        let wrapped = crypto::wrap_entry_key(hk, &key)?;
        self.insert(
            tx,
            capture,
            &key,
            Wrap::History,
            &wrapped,
            Some(hash),
            now,
            new_file,
        )
    }

    /// The history is locked: the entry's key is wrapped to the Secure Enclave
    /// (no Touch ID needed for that), and the hash waits for the next unlock.
    fn store_locked(
        &self,
        tx: &Connection,
        capture: &Capture,
        now: i64,
        new_file: &mut Option<String>,
    ) -> Result<i64> {
        let enclave = read_enclave(tx)?.ok_or(Error::KeyLost)?;
        let key = crypto::random_secret()?;
        let wrapped = crypto::ecies_wrap(
            &enclave.public_key,
            label::ENTRY_KEY_ENCLAVE,
            key.as_slice(),
        )?;
        let id = self.insert(
            tx,
            capture,
            &key,
            Wrap::Enclave,
            &wrapped,
            None,
            now,
            new_file,
        )?;
        if let Some(pending) = self.pending().as_mut() {
            pending.push((id, key));
        }
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        tx: &Connection,
        capture: &Capture,
        key: &Secret,
        wrap: Wrap,
        wrapped_key: &[u8],
        hash: Option<i64>,
        now: i64,
        new_file: &mut Option<String>,
    ) -> Result<i64> {
        let payload = seal_payload(key, &Payload::of(capture))?;
        let (kind, bytes, file) = match &capture.content {
            Captured::Text(_) => (Kind::Text, None, None),
            Captured::Image { png, .. } => {
                let file = self.write_image(key, png)?;
                *new_file = Some(file.clone());
                (
                    Kind::Image,
                    Some(i64::try_from(png.len()).unwrap_or(i64::MAX)),
                    Some(file),
                )
            }
        };
        tx.execute(
            "INSERT INTO entries (kind, captured_at, bytes, wrap, wrapped_key, hash, image_file, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![kind.as_str(), now, bytes, wrap.as_str(), wrapped_key, hash, file, payload],
        )?;
        Ok(tx.last_insert_rowid())
    }

    /// Encrypts a PNG into a new file under a random name (never one derived
    /// from the content) and returns the name.
    fn write_image(&self, key: &Secret, png: &[u8]) -> Result<String> {
        let name: String = crypto::random::<16>()?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let file = format!("{name}.enc");
        fs::write(
            self.images_dir.join(&file),
            crypto::seal(key, label::IMAGE, png)?,
        )?;
        Ok(file)
    }

    /// Moves an entry back on top, as when it is copied again.
    pub fn touch(&self, id: i64) -> Result<Option<ClipEntry>> {
        let hk = self.keys.get().ok_or(Error::Locked)?;
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE entries SET captured_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        select_one(&conn, &hk, id)
    }

    /// Newest first. An entry that cannot be decrypted (altered on disk) is
    /// left out, and logged by id.
    pub fn list(&self) -> Result<Vec<ClipEntry>> {
        let hk = self.keys.get().ok_or(Error::Locked)?;
        let conn = self.lock();
        let rows = conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM entries ORDER BY captured_at DESC, id DESC LIMIT ?1"
            ))?
            .query_map([MAX_ENTRIES as i64], Stored::from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .iter()
            .filter_map(|row| match row.entry(&hk) {
                Ok(entry) => Some(entry),
                Err(err) => {
                    log::warn!("entry #{} cannot be opened: {err}", row.id);
                    None
                }
            })
            .collect())
    }

    /// What an entry holds, decrypted, to put it back on the pasteboard.
    pub fn content(&self, id: i64) -> Result<Option<Plain>> {
        let hk = self.keys.get().ok_or(Error::Locked)?;
        let Some(row) = select_row(&self.lock(), id)? else {
            return Ok(None);
        };
        let key = row.key(&hk)?;
        Ok(Some(match row.kind {
            Kind::Text => Plain::Text(Zeroizing::new(
                row.payload(&key)?.text.ok_or(crypto::Error::Format)?,
            )),
            Kind::Image => Plain::Image(self.read_image(&row, &key)?),
        }))
    }

    /// The PNG of an image entry, decrypted; `None` for a text or an unknown id.
    pub fn image(&self, id: i64) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let hk = self.keys.get().ok_or(Error::Locked)?;
        let Some(row) = select_row(&self.lock(), id)? else {
            return Ok(None);
        };
        if row.kind != Kind::Image {
            return Ok(None);
        }
        let key = row.key(&hk)?;
        Ok(Some(self.read_image(&row, &key)?))
    }

    fn read_image(&self, row: &Stored, key: &Secret) -> Result<Zeroizing<Vec<u8>>> {
        let file = row.image_file.as_deref().ok_or(crypto::Error::Format)?;
        let sealed = fs::read(self.images_dir.join(file))?;
        Ok(crypto::open(key, label::IMAGE, &sealed)?)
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
    /// Returns how many were dropped. Works while locked: it only looks at
    /// the time of the copy.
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
        self.remove_all_images()?;
        Ok(removed)
    }

    fn remove_all_images(&self) -> Result<()> {
        for file in fs::read_dir(&self.images_dir)? {
            let path = file?.path();
            if let Err(err) = fs::remove_file(&path) {
                log::warn!("could not delete {}: {err}", path.display());
            }
        }
        Ok(())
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
    /// copied (image files included). Needs the history unlocked: the app an
    /// entry came from is encrypted. Returns how many entries were deleted.
    pub fn ignore_app(&self, bundle_id: &str, name: &str) -> Result<usize> {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty() {
            return Err(Error::EmptyBundleId);
        }
        let name = match name.trim() {
            "" => bundle_id,
            name => name,
        };
        let hk = self.keys.get().ok_or(Error::Locked)?;

        let mut conn = self.lock();
        let doomed = find(&conn, &hk, |_, payload| {
            payload.source_bundle_id.as_deref() == Some(bundle_id)
        })?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO ignored_apps (bundle_id, name) VALUES (?1, ?2)
             ON CONFLICT (bundle_id) DO UPDATE SET name = excluded.name",
            params![bundle_id, name],
        )?;
        let removed = delete_ids(&tx, &doomed)?;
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
    /// Run once the history is unlocked, the only time texts can be read.
    fn purge_secrets(&self, hk: &Secret) -> Result<usize> {
        let mut conn = self.lock();
        let leaking = find(&conn, hk, |kind, payload| {
            kind == Kind::Text
                && payload
                    .text
                    .as_deref()
                    .is_some_and(|text| secrets::detect(text).is_some())
        })?;
        if leaking.is_empty() {
            return Ok(0);
        }

        let tx = conn.transaction()?;
        let removed = delete_ids(&tx, &leaking)?;
        tx.commit()?;
        forget_deleted(&conn)?;
        drop(conn);
        self.remove_files(removed.into_iter().flatten());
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

    fn pending(&self) -> MutexGuard<'_, Option<Vec<(i64, Secret)>>> {
        self.unlocking
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
    /// What is saved, or the default when nothing valid is (a history from
    /// before the lock could not be turned off any more reads as "off").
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

/// The version of Abajoue that ran last, in the same table. It is not secret,
/// so, like the settings above, it can be read and written while the history is
/// locked: the "just updated" reminder is shown before anyone unlocks.
impl History {
    /// Records that `version` is the one running and returns the one recorded
    /// before: `None` the first time (and for a history from before this was
    /// kept), the same version after a plain restart, another one after an
    /// update.
    pub fn swap_last_version(&self, version: &str) -> Result<Option<String>> {
        let conn = self.lock();
        let previous = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [LAST_VERSION_KEY],
                |row| row.get(0),
            )
            .optional()?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![LAST_VERSION_KEY, version],
        )?;
        Ok(previous)
    }
}

/// Unlocking, and starting over.
impl History {
    /// Asks the Secure Enclave for the history key, with one Touch ID (or Mac
    /// password) for everything: the history key itself, and the key of every
    /// entry still wrapped to the Secure Enclave (the ones captured while
    /// locked). The history key goes in the [`KeyRing`]; those entries'
    /// keys are wrapped under it from now on, their duplicates merged, and the
    /// texts that hold a secret deleted.
    ///
    /// Blocks until the user answers: call it from a blocking thread. On any
    /// error the history stays locked.
    pub fn unlock(&self, reason: &str) -> Result<()> {
        let result = self.unlock_with(reason);
        // A failed unlock leaves no key behind.
        match &result {
            Ok(()) => self.key_lost.store(false, Ordering::Relaxed),
            // Another unlock is under way: leave it alone.
            Err(Error::Busy) => {}
            Err(err) => {
                self.keys.clear();
                if matches!(
                    err,
                    Error::KeyLost | Error::Enclave(EnclaveError::KeyUnusable)
                ) {
                    self.key_lost.store(true, Ordering::Relaxed);
                }
            }
        }
        result
    }

    fn unlock_with(&self, reason: &str) -> Result<()> {
        // What is wrapped to the Secure Enclave right now, and from here on
        // every capture is noted too: none can be missed.
        let (enclave, wrapped_entries) = {
            let conn = self.lock();
            let mut pending = self.pending();
            if pending.is_some() {
                return Err(Error::Busy);
            }
            let enclave = read_enclave(&conn)?.ok_or(Error::KeyLost)?;
            let rows = conn
                .prepare("SELECT id, wrapped_key FROM entries WHERE wrap = 'enclave'")?
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            *pending = Some(Vec::new());
            (enclave, rows)
        };
        let _waiting = Waiting(self);

        // Entries whose wrap is not even the right shape can never be opened.
        let (batch, corrupt): (Vec<_>, Vec<_>) = wrapped_entries
            .into_iter()
            .partition(|(_, wrapped)| crypto::ecies_ephemeral(wrapped).is_ok());
        let ephemeral = |wrapped: &[u8]| crypto::ecies_ephemeral(wrapped).copied();
        let mut ephemerals =
            vec![ephemeral(&enclave.wrapped_history_key).map_err(|_| Error::KeyLost)?];
        for (_, wrapped) in &batch {
            ephemerals.push(ephemeral(wrapped)?);
        }

        // The prompt. No lock is held: captures go on meanwhile.
        let shared = self.enclave.agree(&enclave.key_blob, &ephemerals, reason)?;
        if shared.len() != ephemerals.len() {
            return Err(Error::Enclave(EnclaveError::Other { code: 0 }));
        }

        // The secret of a key that opens nothing is no use: whatever it
        // agrees on, the history key does not open.
        let hk = crypto::ecies_unwrap(&enclave.wrapped_history_key, &shared[0], label::HISTORY_KEY)
            .map_err(|_| Error::KeyLost)?;
        let hk: Secret = Zeroizing::new(hk.as_slice().try_into().map_err(|_| Error::KeyLost)?);

        let mut keys: Vec<(i64, Secret)> = Vec::new();
        let mut unreadable: Vec<i64> = corrupt.into_iter().map(|(id, _)| id).collect();
        for ((id, wrapped), shared) in batch.iter().zip(&shared[1..]) {
            let key = crypto::ecies_unwrap(wrapped, shared, label::ENTRY_KEY_ENCLAVE)
                .ok()
                .and_then(|key| <[u8; crypto::KEY_LEN]>::try_from(key.as_slice()).ok());
            match key {
                Some(key) => keys.push((*id, Zeroizing::new(key))),
                None => unreadable.push(*id),
            }
        }
        drop(shared);

        let mut conn = self.lock();
        // Under the connection, like a capture: from now on they come in
        // unlocked, and the ones that came in during the prompt are here.
        keys.extend(self.pending().take().unwrap_or_default());
        self.keys.set(hk.clone());

        let tx = conn.transaction()?;
        let mut files = Vec::new();
        for id in unreadable {
            log::warn!("entry #{id} cannot be opened, dropping it");
            files.extend(delete_ids(&tx, &[id])?.into_iter().flatten());
        }
        for (id, key) in &keys {
            files.extend(self.adopt(&tx, &hk, *id, key)?);
        }
        tx.commit()?;
        drop(conn);
        self.remove_files(files);

        let secrets = self.purge_secrets(&hk)?;
        if secrets > 0 {
            log::warn!("{secrets} entries holding a secret removed from the history");
        }
        Ok(())
    }

    /// Moves an entry captured while locked to the history key: its key is
    /// wrapped under it, it gets its dedupe hash, and a duplicate (same
    /// content, copied before or after) is merged: the newest copy stays.
    /// Returns the files to delete.
    fn adopt(&self, tx: &Connection, hk: &Secret, id: i64, key: &Secret) -> Result<Vec<String>> {
        let Some(row) = select_row(tx, id)? else {
            // Evicted or expired since.
            return Ok(Vec::new());
        };
        if row.wrap != Wrap::Enclave {
            return Ok(Vec::new());
        }
        let Ok(hash) = self.hash_of(&row, hk, key) else {
            log::warn!("entry #{id} cannot be opened, dropping it");
            return Ok(delete_ids(tx, &[id])?.into_iter().flatten().collect());
        };

        let mut stale = Vec::new();
        let twin: Option<(i64, i64, Option<String>)> = tx
            .query_row(
                "SELECT id, captured_at, image_file FROM entries WHERE hash = ?1",
                [hash],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((twin_id, twin_at, twin_file)) = twin {
            if (twin_at, twin_id) >= (row.captured_at, row.id) {
                // The other copy is the newest: this one goes.
                stale.extend(delete_ids(tx, &[id])?.into_iter().flatten());
                return Ok(stale);
            }
            tx.execute("DELETE FROM entries WHERE id = ?1", [twin_id])?;
            stale.extend(twin_file);
        }
        tx.execute(
            "UPDATE entries SET wrap = 'history', wrapped_key = ?2, hash = ?3 WHERE id = ?1",
            params![id, crypto::wrap_entry_key(hk, key)?, hash],
        )?;
        Ok(stale)
    }

    /// The dedupe hash of an entry, from its decrypted content.
    fn hash_of(&self, row: &Stored, hk: &Secret, key: &Secret) -> Result<i64> {
        Ok(match row.kind {
            Kind::Text => {
                let text = row.payload(key)?.text.ok_or(crypto::Error::Format)?;
                crypto::dedupe_hash(hk, Kind::Text.byte(), text.as_bytes())
            }
            Kind::Image => crypto::dedupe_hash(hk, Kind::Image.byte(), &self.read_image(row, key)?),
        })
    }

    /// Starts over, for when the Secure Enclave key cannot be used any more
    /// (another Mac, a reset): what is in the history can never be read again,
    /// so it is deleted, and a new key is made. The history stays locked.
    /// Returns how many entries were dropped.
    pub fn reset(&self) -> Result<usize> {
        let fresh = new_enclave_key(self.enclave.as_ref())?;

        let mut conn = self.lock();
        self.keys.clear();
        *self.pending() = None;
        let tx = conn.transaction()?;
        let removed = delete_returning_files(&tx, "DELETE FROM entries RETURNING image_file", [])?;
        tx.execute("DELETE FROM enclave", [])?;
        store_enclave(&tx, &fresh)?;
        tx.commit()?;
        forget_deleted(&conn)?;
        drop(conn);

        self.remove_all_images()?;
        self.key_lost.store(false, Ordering::Relaxed);
        Ok(removed.len())
    }

    /// Finishes what the migration to version 3 started if it was interrupted.
    fn finish_scrub(&self) {
        let pending: rusqlite::Result<Option<String>> = self
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [SCRUB_PENDING_KEY],
                |row| row.get(0),
            )
            .optional();
        if matches!(pending, Ok(Some(_)))
            && let Err(err) = scrub(&self.lock())
        {
            log::error!("could not clean the database of its old content: {err}");
        }
    }
}

/// Nobody waits for the user any more, however the unlock ended.
struct Waiting<'a>(&'a History);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        *self.0.pending() = None;
    }
}

// ---------------------------------------------------------------------------
// Stored rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Image,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            _ => None,
        }
    }

    /// Tells a text from an image of the same bytes in the dedupe hash.
    /// Part of the stored hashes: never change.
    fn byte(self) -> u8 {
        match self {
            Self::Text => 0,
            Self::Image => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wrap {
    Enclave,
    History,
}

impl Wrap {
    fn as_str(self) -> &'static str {
        match self {
            Self::Enclave => "enclave",
            Self::History => "history",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "enclave" => Some(Self::Enclave),
            "history" => Some(Self::History),
            _ => None,
        }
    }
}

/// What is encrypted in a row, with the entry's own key. JSON: small, and
/// readable by a later version that adds a field.
#[derive(Serialize, Deserialize)]
struct Payload {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    source_app: Option<String>,
    #[serde(default)]
    source_bundle_id: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

impl Payload {
    fn of(capture: &Capture) -> Self {
        let (text, width, height) = match &capture.content {
            Captured::Text(text) => (Some(text.clone()), None, None),
            Captured::Image { width, height, .. } => (None, Some(*width), Some(*height)),
        };
        Self {
            text,
            source_app: capture.source_app.clone(),
            source_bundle_id: capture.source_bundle_id.clone(),
            width,
            height,
        }
    }
}

fn seal_payload(key: &Secret, payload: &Payload) -> Result<Vec<u8>> {
    let json = Zeroizing::new(serde_json::to_vec(payload).map_err(|_| crypto::Error::Format)?);
    Ok(crypto::seal(key, label::PAYLOAD, &json)?)
}

/// A row of `entries`, as stored.
struct Stored {
    id: i64,
    kind: Kind,
    captured_at: i64,
    bytes: Option<i64>,
    wrap: Wrap,
    wrapped_key: Vec<u8>,
    image_file: Option<String>,
    payload: Vec<u8>,
}

impl Stored {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let bad = |index: usize| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                "unknown value".into(),
            )
        };
        let kind: String = row.get("kind")?;
        let wrap: String = row.get("wrap")?;
        Ok(Self {
            id: row.get("id")?,
            kind: Kind::parse(&kind).ok_or_else(|| bad(1))?,
            captured_at: row.get("captured_at")?,
            bytes: row.get("bytes")?,
            wrap: Wrap::parse(&wrap).ok_or_else(|| bad(4))?,
            wrapped_key: row.get("wrapped_key")?,
            image_file: row.get("image_file")?,
            payload: row.get("payload")?,
        })
    }

    /// The entry's own key. Needs it to be wrapped under the history key: an
    /// entry still wrapped to the Secure Enclave is only opened by `unlock`.
    fn key(&self, hk: &Secret) -> Result<Secret> {
        match self.wrap {
            Wrap::History => Ok(crypto::unwrap_entry_key(hk, &self.wrapped_key)?),
            Wrap::Enclave => Err(Error::Crypto(crypto::Error::Decrypt)),
        }
    }

    fn payload(&self, key: &Secret) -> Result<Payload> {
        let json = crypto::open(key, label::PAYLOAD, &self.payload)?;
        serde_json::from_slice(&json).map_err(|_| Error::Crypto(crypto::Error::Format))
    }

    fn entry(&self, hk: &Secret) -> Result<ClipEntry> {
        let payload = self.payload(&self.key(hk)?)?;
        let content = match self.kind {
            Kind::Text => EntryContent::Text {
                text: payload.text.ok_or(crypto::Error::Format)?,
            },
            Kind::Image => EntryContent::Image {
                width: payload.width.ok_or(crypto::Error::Format)?,
                height: payload.height.ok_or(crypto::Error::Format)?,
                bytes: self.bytes.unwrap_or(0).cast_unsigned(),
            },
        };
        Ok(ClipEntry {
            id: self.id,
            content,
            source_app: payload.source_app,
            source_bundle_id: payload.source_bundle_id,
            captured_at: self.captured_at,
        })
    }

    /// The same content copied again, from `capture`'s app: back on top.
    fn refresh(&self, conn: &Connection, hk: &Secret, capture: &Capture, now: i64) -> Result<()> {
        let key = self.key(hk)?;
        let mut payload = self.payload(&key)?;
        payload.source_app.clone_from(&capture.source_app);
        payload
            .source_bundle_id
            .clone_from(&capture.source_bundle_id);
        conn.execute(
            "UPDATE entries SET captured_at = ?2, payload = ?3 WHERE id = ?1",
            params![self.id, now, seal_payload(&key, &payload)?],
        )?;
        Ok(())
    }
}

fn select_row(conn: &Connection, id: i64) -> Result<Option<Stored>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM entries WHERE id = ?1"),
            [id],
            Stored::from_row,
        )
        .optional()?)
}

fn select_one(conn: &Connection, hk: &Secret, id: i64) -> Result<Option<ClipEntry>> {
    select_row(conn, id)?.map(|row| row.entry(hk)).transpose()
}

/// The ids of the entries `matching` accepts (given the kind and the decrypted
/// payload). An entry that cannot be opened is not a match.
fn find(
    conn: &Connection,
    hk: &Secret,
    matching: impl Fn(Kind, &Payload) -> bool,
) -> Result<Vec<i64>> {
    let rows = conn
        .prepare(&format!("SELECT {COLUMNS} FROM entries"))?
        .query_map([], Stored::from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .iter()
        .filter(|row| {
            row.key(hk)
                .and_then(|key| row.payload(&key))
                .is_ok_and(|payload| matching(row.kind, &payload))
        })
        .map(|row| row.id)
        .collect())
}

/// What a capture shows the interface, without decrypting what was just encrypted.
fn clip_entry(id: i64, capture: &Capture, captured_at: i64) -> ClipEntry {
    let content = match &capture.content {
        Captured::Text(text) => EntryContent::Text { text: text.clone() },
        Captured::Image { png, width, height } => EntryContent::Image {
            width: *width,
            height: *height,
            bytes: png.len() as u64,
        },
    };
    ClipEntry {
        id,
        content,
        source_app: capture.source_app.clone(),
        source_bundle_id: capture.source_bundle_id.clone(),
        captured_at,
    }
}

fn content_of(content: &Captured) -> (Kind, &[u8]) {
    match content {
        Captured::Text(text) => (Kind::Text, text.as_bytes()),
        Captured::Image { png, .. } => (Kind::Image, png),
    }
}

fn delete_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<Option<String>>> {
    let mut files = Vec::new();
    for id in ids {
        files.extend(delete_returning_files(
            conn,
            "DELETE FROM entries WHERE id = ?1 RETURNING image_file",
            [id],
        )?);
    }
    Ok(files)
}

// ---------------------------------------------------------------------------
// The Secure Enclave key
// ---------------------------------------------------------------------------

/// The `enclave` row.
struct EnclaveRow {
    key_blob: Vec<u8>,
    public_key: [u8; PUBLIC_KEY_LEN],
    wrapped_history_key: Vec<u8>,
}

fn read_enclave(conn: &Connection) -> Result<Option<EnclaveRow>> {
    let row = conn
        .query_row(
            "SELECT key_blob, public_key, wrapped_history_key FROM enclave WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .optional()?;
    // A public key that is not one is as good as no key.
    Ok(row.and_then(|(key_blob, public_key, wrapped_history_key)| {
        Some(EnclaveRow {
            key_blob,
            public_key: public_key.try_into().ok()?,
            wrapped_history_key,
        })
    }))
}

fn store_enclave(conn: &Connection, key: &FreshKey) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO enclave (id, key_blob, public_key, wrapped_history_key)
         VALUES (1, ?1, ?2, ?3)",
        params![key.blob, key.public_key.as_slice(), key.wrapped_history_key],
    )?;
    Ok(())
}

/// A key just made in the Secure Enclave, with a history key wrapped to it.
struct FreshKey {
    blob: Vec<u8>,
    public_key: [u8; PUBLIC_KEY_LEN],
    wrapped_history_key: Vec<u8>,
    /// Only for the caller that encrypts with it before it is dropped (the
    /// migration): the app starts locked, with no history key in memory.
    history_key: Secret,
}

fn new_enclave_key(enclave: &dyn Enclave) -> Result<FreshKey> {
    let key = enclave.create_key().inspect_err(|err| {
        log::error!("cannot protect the history: {err}. Nothing will be kept in clear instead");
    })?;
    let history_key = crypto::random_secret()?;
    let wrapped_history_key =
        crypto::ecies_wrap(&key.public_key, label::HISTORY_KEY, history_key.as_slice())?;
    Ok(FreshKey {
        blob: key.blob,
        public_key: key.public_key,
        wrapped_history_key,
        history_key,
    })
}

// ---------------------------------------------------------------------------
// Migrations
// ---------------------------------------------------------------------------

/// Brings the database to [`SCHEMA_VERSION`], from nothing (a new install) or
/// from any older version, keeping what it holds. All or nothing for each
/// version.
fn migrate(conn: &Connection, enclave: &dyn Enclave, images_dir: &Path) -> Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 2 {
        migrate_to_v2(conn, version)?;
    }
    if version < 3 {
        migrate_to_v3(conn, enclave, images_dir)?;
    }
    Ok(())
}

fn migrate_to_v2(conn: &Connection, version: i32) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    if version < 1 {
        tx.execute_batch(SCHEMA_V1)?;
    }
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
    tx.pragma_update(None, "user_version", 2)?;
    tx.commit()
}

/// A row of version 2's `entries`, in clear.
struct Legacy {
    id: i64,
    kind: Kind,
    text: Option<String>,
    image_file: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    source_app: Option<String>,
    source_bundle_id: Option<String>,
    captured_at: i64,
}

/// Version 3 encrypts the history. In order:
/// 1. the Secure Enclave key and the history key are made (no Touch ID: only
///    the public key is needed to wrap);
/// 2. the texts that hold a secret are left out;
/// 3. every other row is encrypted with a key of its own, wrapped under the
///    history key (which is in memory for this and dropped at once), and
///    every image is written, encrypted, to a new file;
/// 4. the tables are swapped, all in one transaction;
/// 5. only then are the old plaintext files deleted and the database file and
///    its log rewritten (`scrub`), so no plaintext stays in the folder.
///
/// Anything that fails before the commit leaves the old history as it was,
/// and the new files are deleted.
fn migrate_to_v3(conn: &Connection, enclave: &dyn Enclave, images_dir: &Path) -> Result<()> {
    let fresh = new_enclave_key(enclave)?;
    let legacy = conn
        .prepare(
            "SELECT id, kind, text, image_file, width, height, source_app, source_bundle_id, captured_at
             FROM entries ORDER BY id",
        )?
        .query_map([], |row| {
            let kind: String = row.get("kind")?;
            Ok(Legacy {
                id: row.get("id")?,
                kind: Kind::parse(&kind).unwrap_or(Kind::Text),
                text: row.get("text")?,
                image_file: row.get("image_file")?,
                width: row.get("width")?,
                height: row.get("height")?,
                source_app: row.get("source_app")?,
                source_bundle_id: row.get("source_bundle_id")?,
                captured_at: row.get("captured_at")?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let old_files: Vec<PathBuf> = legacy
        .iter()
        .filter_map(|row| row.image_file.as_deref())
        .map(|file| images_dir.join(file))
        .collect();

    let mut written = Vec::new();
    let result = encrypt_legacy(conn, &fresh, &legacy, images_dir, &mut written);
    match result {
        Ok(kept) => {
            if kept < legacy.len() {
                log::warn!(
                    "{} entries left out of the encrypted history (secrets, or missing images)",
                    legacy.len() - kept
                );
            }
            for file in old_files {
                if let Err(err) = fs::remove_file(&file)
                    && err.kind() != io::ErrorKind::NotFound
                {
                    log::warn!("could not delete {}: {err}", file.display());
                }
            }
            if let Err(err) = scrub(conn) {
                // The marker stays: the next open tries again.
                log::error!("could not clean the database of its old content: {err}");
            }
            Ok(())
        }
        Err(err) => {
            for file in written {
                let _ = fs::remove_file(images_dir.join(file));
            }
            Err(err)
        }
    }
}

/// Steps 2 to 4 of [`migrate_to_v3`]. Returns how many rows were kept.
fn encrypt_legacy(
    conn: &Connection,
    fresh: &FreshKey,
    legacy: &[Legacy],
    images_dir: &Path,
    written: &mut Vec<String>,
) -> Result<usize> {
    struct Prepared {
        legacy_id: i64,
        kind: Kind,
        captured_at: i64,
        bytes: Option<i64>,
        wrapped_key: Vec<u8>,
        hash: i64,
        image_file: Option<String>,
        payload: Vec<u8>,
    }

    let hk = &fresh.history_key;
    let mut prepared = Vec::new();
    for row in legacy {
        let key = crypto::random_secret()?;
        let (content, bytes, image_file): (Zeroizing<Vec<u8>>, _, _) = match row.kind {
            Kind::Text => {
                let text = row.text.clone().unwrap_or_default();
                if secrets::detect(&text).is_some() {
                    continue;
                }
                (Zeroizing::new(text.into_bytes()), None, None)
            }
            Kind::Image => {
                let Some(file) = row.image_file.as_deref() else {
                    continue;
                };
                let Ok(png) = fs::read(images_dir.join(file)).map(Zeroizing::new) else {
                    log::warn!("image of entry #{} is missing, dropping the entry", row.id);
                    continue;
                };
                let name: String = crypto::random::<16>()?
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                let new_file = format!("{name}.enc");
                fs::write(
                    images_dir.join(&new_file),
                    crypto::seal(&key, label::IMAGE, &png)?,
                )?;
                written.push(new_file.clone());
                let len = i64::try_from(png.len()).unwrap_or(i64::MAX);
                (png, Some(len), Some(new_file))
            }
        };
        let payload = Payload {
            text: match row.kind {
                Kind::Text => row.text.clone(),
                Kind::Image => None,
            },
            source_app: row.source_app.clone(),
            source_bundle_id: row.source_bundle_id.clone(),
            width: row.width,
            height: row.height,
        };
        prepared.push(Prepared {
            legacy_id: row.id,
            kind: row.kind,
            captured_at: row.captured_at,
            bytes,
            wrapped_key: crypto::wrap_entry_key(hk, &key)?,
            hash: crypto::dedupe_hash(hk, row.kind.byte(), &content),
            image_file,
            payload: seal_payload(&key, &payload)?,
        });
    }

    let tx = conn.unchecked_transaction()?;
    let sequence: Option<i64> = tx
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'entries'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    tx.execute_batch(SCHEMA_V3)?;
    store_enclave(&tx, fresh)?;
    for row in &prepared {
        tx.execute(
            "INSERT INTO entries_next
             (id, kind, captured_at, bytes, wrap, wrapped_key, hash, image_file, payload)
             VALUES (?1, ?2, ?3, ?4, 'history', ?5, ?6, ?7, ?8)",
            params![
                row.legacy_id,
                row.kind.as_str(),
                row.captured_at,
                row.bytes,
                row.wrapped_key,
                row.hash,
                row.image_file,
                row.payload
            ],
        )?;
    }
    tx.execute_batch(
        "DROP TABLE entries;
         ALTER TABLE entries_next RENAME TO entries;
         CREATE INDEX entries_by_time ON entries (captured_at);",
    )?;
    // An id that was used is never used again, even if its entry was the
    // newest and is gone.
    if let Some(sequence) = sequence {
        let updated = tx.execute(
            "UPDATE sqlite_sequence SET seq = max(seq, ?1) WHERE name = 'entries'",
            [sequence],
        )?;
        if updated == 0 {
            tx.execute(
                "INSERT INTO sqlite_sequence (name, seq) VALUES ('entries', ?1)",
                [sequence],
            )?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, '1')",
        [SCRUB_PENDING_KEY],
    )?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(prepared.len())
}

/// Rewrites the database file and empties its log, so the plaintext of
/// versions 1 and 2 is in neither: the migration only deleted it, and what is
/// deleted can linger in free pages and in the log.
fn scrub(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("VACUUM")?;
    conn.execute("DELETE FROM settings WHERE key = ?1", [SCRUB_PENDING_KEY])?;
    forget_deleted(conn)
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

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enclave::la_error;
    use crate::enclave::soft::{Outcome, Soft};
    use crate::testing::TempDir;

    // In the past, so `touch` (which uses the real clock) moves entries forward.
    const NOW: i64 = 1_700_000_000_000;
    const REASON: &str = "pour le test";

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

    /// The history of `dir`, locked, as at launch.
    fn open(dir: &TempDir) -> History {
        History::open(&dir.0, Arc::new(Soft::new())).unwrap()
    }

    /// The history of `dir`, with Touch ID accepted.
    fn unlocked(dir: &TempDir) -> History {
        let history = open(dir);
        history.unlock(REASON).unwrap();
        history
    }

    /// The history locks again: the key leaves the memory.
    fn lock_again(history: &History) {
        history.keyring().clear();
    }

    /// Every file the history leaves in `dir`, content included, as one blob.
    fn disk_content(dir: &Path) -> Vec<u8> {
        fn walk(dir: &Path, out: &mut Vec<u8>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.extend(fs::read(path).unwrap());
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, &mut out);
        out
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    /// The names of the files in the images folder, sorted.
    fn image_files(dir: &TempDir) -> Vec<String> {
        let mut files: Vec<_> = fs::read_dir(dir.0.join(IMAGES_DIR))
            .unwrap()
            .map(|file| file.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    }

    /// The file an image entry is stored in.
    fn image_file_of(history: &History, id: i64) -> String {
        history
            .lock()
            .query_row(
                "SELECT image_file FROM entries WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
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

    /// What the user has today: a database as version 2 left it, with
    /// readable texts, screenshots and a retention. Nothing is closed
    /// properly: the log still holds all of it, as after a crash.
    fn write_v2_database(dir: &Path) {
        fs::create_dir_all(dir.join(IMAGES_DIR)).unwrap();
        let conn = Connection::open(dir.join(DB_FILE)).unwrap();
        conn.execute_batch("PRAGMA auto_vacuum = FULL; PRAGMA journal_mode = WAL;")
            .unwrap();
        conn.execute_batch(&format!(
            "BEGIN; {SCHEMA_V1} {SCHEMA_V2} PRAGMA user_version = 2; COMMIT;"
        ))
        .unwrap();
        let now = now_ms();
        let text = |hash: i64, text: &str, app: &str, bundle: &str, at: i64| {
            conn.execute(
                "INSERT INTO entries (hash, kind, text, source_app, source_bundle_id, captured_at)
                 VALUES (?1, 'text', ?2, ?3, ?4, ?5)",
                params![hash, text, app, bundle, at],
            )
            .unwrap();
        };
        let shot = |hash: i64, file: &str, png: &[u8], bundle: &str, at: i64| {
            fs::write(dir.join(IMAGES_DIR).join(file), png).unwrap();
            conn.execute(
                "INSERT INTO entries
                 (hash, kind, image_file, width, height, bytes, source_app, source_bundle_id, captured_at)
                 VALUES (?1, 'image', ?2, 40, 30, ?3, 'Aperçu', ?4, ?5)",
                params![hash, file, png.len() as i64, bundle, at],
            )
            .unwrap();
        };
        text(
            10,
            "MARKER-TEXT-ONE café ☕",
            "Notes",
            "com.apple.Notes",
            now - 5,
        );
        text(
            11,
            "MARKER-TEXT-TWO",
            "Terminal",
            "com.apple.Terminal",
            now - 4,
        );
        text(
            12,
            &format!("MARKER-TOKEN {}", fake_token()),
            "Safari",
            "com.apple.Safari",
            now - 3,
        );
        shot(
            13,
            "00000000000000aa.png",
            b"PNG MARKER-SHOT-ONE",
            "com.apple.Preview",
            now - 2,
        );
        shot(
            14,
            "00000000000000bb.png",
            b"PNG MARKER-SHOT-TWO",
            "com.apple.Preview",
            now - 1,
        );
        // Its file is gone: nothing to keep.
        conn.execute(
            "INSERT INTO entries
             (hash, kind, image_file, width, height, bytes, captured_at)
             VALUES (15, 'image', '00000000000000cc.png', 1, 1, 1, ?1)",
            [now - 6],
        )
        .unwrap();
        // Another file, no row points to it.
        fs::write(
            dir.join(IMAGES_DIR).join("00000000000000dd.png"),
            b"PNG MARKER-STRAY",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO settings (key, value) VALUES ('retention_days', '3');
             INSERT INTO settings (key, value) VALUES ('lock_after', 'off');
             INSERT INTO ignored_apps (bundle_id, name) VALUES ('com.example.vault', 'Vault');",
        )
        .unwrap();
        // Entries too old to matter (they would be gone with the retention)
        // are not part of the fixture: the user's are all recent.
        std::mem::forget(conn);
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

    fn ids(history: &History) -> Vec<i64> {
        history.list().unwrap().iter().map(|e| e.id).collect()
    }

    /// `(wrap, has a hash)` of every row, by id.
    fn wraps(history: &History) -> Vec<(i64, String, bool)> {
        let conn = history.lock();
        let mut statement = conn
            .prepare("SELECT id, wrap, hash IS NOT NULL FROM entries ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn png_of(history: &History, id: i64) -> Vec<u8> {
        history.image(id).unwrap().unwrap().to_vec()
    }

    #[test]
    fn newest_entry_comes_first() {
        let dir = TempDir::new("order");
        let history = unlocked(&dir);
        history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();

        assert_eq!(texts(&history), ["b", "a"]);
    }

    #[test]
    fn copying_again_moves_entry_to_top_without_duplicate() {
        let dir = TempDir::new("dedupe");
        let history = unlocked(&dir);
        let first = history.record_at(text("a"), NOW).unwrap();
        let second = history.record_at(text("b"), NOW + 1).unwrap();
        let again = history.record_at(text("a"), NOW + 2).unwrap();

        assert_eq!(again.id, first.id);
        assert_eq!(again.captured_at, NOW + 2);
        assert_eq!(ids(&history), [first.id, second.id]);
    }

    #[test]
    fn copying_again_from_another_app_updates_the_source() {
        let dir = TempDir::new("dedupe-source");
        let history = unlocked(&dir);
        history.record_at(text("a"), NOW).unwrap();
        history
            .record_at(text_from("a", "com.apple.Terminal"), NOW + 1)
            .unwrap();
        history
            .record_at(image_from(b"shot", "com.apple.Notes"), NOW + 2)
            .unwrap();
        history
            .record_at(image_from(b"shot", "com.apple.Preview"), NOW + 3)
            .unwrap();

        let entries = history.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].source_bundle_id.as_deref(),
            Some("com.apple.Preview")
        );
        assert_eq!(
            entries[1].source_bundle_id.as_deref(),
            Some("com.apple.Terminal")
        );
        // One file for the image, not two.
        assert_eq!(image_files(&dir).len(), 1);
    }

    #[test]
    fn a_text_and_an_image_of_the_same_bytes_are_two_entries() {
        let dir = TempDir::new("dedupe-kind");
        let history = unlocked(&dir);
        history.record(text("abc")).unwrap();
        history.record(image(b"abc")).unwrap();
        assert_eq!(history.list().unwrap().len(), 2);
    }

    #[test]
    fn touch_moves_entry_to_top_and_keeps_its_source() {
        let dir = TempDir::new("touch");
        let history = unlocked(&dir);
        let first = history.record_at(text("a"), NOW).unwrap();
        history.record_at(text("b"), NOW + 1).unwrap();

        let touched = history.touch(first.id).unwrap().unwrap();

        assert_eq!(touched.source_bundle_id.as_deref(), Some("com.apple.Notes"));
        assert!(touched.captured_at > first.captured_at);
        assert_eq!(history.list().unwrap()[0].id, first.id);
        assert!(history.touch(999).unwrap().is_none());
    }

    #[test]
    fn emoji_and_accents_survive_the_database() {
        let dir = TempDir::new("unicode");
        let history = unlocked(&dir);
        let value = "Café crème, naïve « ok » ☕️ 🥕 👨‍👩‍👧 🇫🇷 日本語 — fin";
        history.record(text(value)).unwrap();
        drop(history);

        assert_eq!(texts(&unlocked(&dir)), [value]);
    }

    #[test]
    fn history_survives_a_restart() {
        let dir = TempDir::new("restart");
        let history = unlocked(&dir);
        history.record(text("a")).unwrap();
        let shot = history.record(image(b"png bytes")).unwrap();
        drop(history);

        let reopened = unlocked(&dir);
        let entries = reopened.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, shot.id);
        assert_eq!(png_of(&reopened, shot.id), b"png bytes");

        // Ids keep growing: an old id never comes back for another entry.
        let next = reopened.record(text("b")).unwrap();
        assert!(next.id > shot.id);
    }

    #[test]
    fn what_was_copied_comes_back_decrypted_for_the_pasteboard() {
        let dir = TempDir::new("content");
        let history = unlocked(&dir);
        let words = history.record(text("some words")).unwrap();
        let shot = history.record(image(b"the png")).unwrap();

        assert!(matches!(
            history.content(words.id).unwrap(),
            Some(Plain::Text(text)) if text.as_str() == "some words"
        ));
        assert!(matches!(
            history.content(shot.id).unwrap(),
            Some(Plain::Image(png)) if png.as_slice() == b"the png"
        ));
        assert!(history.content(999).unwrap().is_none());
        // `image` is for images only.
        assert!(history.image(words.id).unwrap().is_none());
        assert!(history.image(999).unwrap().is_none());
    }

    // ----- Encryption at rest -----

    #[test]
    fn nothing_that_was_copied_is_readable_on_disk() {
        let dir = TempDir::new("encrypted");
        let history = unlocked(&dir);
        history
            .record(text_from(
                "MARKER-WORDS very secret",
                "com.example.MARKER-APP",
            ))
            .unwrap();
        history.record(image(b"PNG MARKER-PNG")).unwrap();
        // Locked captures too.
        lock_again(&history);
        history.record(text("MARKER-WHILE-LOCKED")).unwrap();
        drop(history);

        let disk = disk_content(&dir.0);
        for marker in [
            "MARKER-WORDS",
            "MARKER-APP",
            "MARKER-PNG",
            "MARKER-WHILE-LOCKED",
            "Notes",
        ] {
            assert!(!contains(&disk, marker), "{marker} is on disk in clear");
        }
        // The folder is there, and has something in it.
        assert!(disk.len() > 4096);
    }

    #[test]
    fn images_are_encrypted_files_under_names_that_say_nothing() {
        let dir = TempDir::new("image-files");
        let history = unlocked(&dir);
        let png = b"\x89PNG fake picture, long enough to be recognised";
        let entry = history.record(image(png)).unwrap();

        let files = image_files(&dir);
        assert_eq!(files.len(), 1);
        let name = &files[0];
        // Not derived from the content: another history stores it elsewhere.
        let other = TempDir::new("image-files-other");
        let other_history = unlocked(&other);
        other_history.record(image(png)).unwrap();
        assert_ne!(&image_files(&other)[0], name);
        assert!(name.ends_with(".enc") && name.len() == 32 + 4, "{name}");

        let stored = fs::read(dir.0.join(IMAGES_DIR).join(name)).unwrap();
        assert!(!contains(&stored, "fake picture"));
        // nonce + ciphertext + tag
        assert_eq!(stored.len(), png.len() + 12 + 16);
        assert_eq!(png_of(&history, entry.id), png);
    }

    #[test]
    fn the_dedupe_hash_does_not_leak_what_was_copied() {
        // A plain hash of a short copy (a code, a PIN) can be brute-forced
        // by anyone holding the file. Here it needs the history key.
        let hash_of = |name: &str| {
            let dir = TempDir::new(name);
            let history = unlocked(&dir);
            history.record(text("4815")).unwrap();
            let hash: i64 = history
                .lock()
                .query_row("SELECT hash FROM entries", [], |row| row.get(0))
                .unwrap();
            hash
        };
        let (first, second) = (hash_of("hash-one"), hash_of("hash-two"));

        // FNV-1a of the kind byte and "4815", what the history stored before.
        let fnv = [0_u8]
            .iter()
            .chain(b"4815")
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
            .cast_signed();
        assert_ne!(first, second, "each history has its own key");
        assert_ne!(first, fnv);
        assert_ne!(second, fnv);
    }

    #[test]
    fn an_altered_entry_is_left_out_and_does_not_break_the_others() {
        let dir = TempDir::new("tamper");
        let history = unlocked(&dir);
        let intact = history.record(text("intact")).unwrap();
        let altered = history.record(text("altered")).unwrap();
        let shot = history.record(image(b"a picture")).unwrap();
        {
            let conn = history.lock();
            let mut payload: Vec<u8> = conn
                .query_row(
                    "SELECT payload FROM entries WHERE id = ?1",
                    [altered.id],
                    |row| row.get(0),
                )
                .unwrap();
            let last = payload.len() - 1;
            payload[last] ^= 1;
            conn.execute(
                "UPDATE entries SET payload = ?2 WHERE id = ?1",
                params![altered.id, payload],
            )
            .unwrap();
        }
        let file = dir
            .0
            .join(IMAGES_DIR)
            .join(image_file_of(&history, shot.id));
        let mut stored = fs::read(&file).unwrap();
        stored[20] ^= 1;
        fs::write(&file, stored).unwrap();

        assert_eq!(texts(&history), ["intact"]);
        assert!(history.content(altered.id).is_err());
        assert!(history.image(shot.id).is_err());
        assert!(history.content(intact.id).unwrap().is_some());
    }

    #[test]
    fn an_entry_cannot_be_opened_with_the_key_of_another_one() {
        let dir = TempDir::new("swap");
        let history = unlocked(&dir);
        let first = history.record(image(b"first picture")).unwrap();
        let second = history.record(image(b"second picture")).unwrap();
        // Someone with the files swaps the pictures of two entries.
        let a = dir
            .0
            .join(IMAGES_DIR)
            .join(image_file_of(&history, first.id));
        let b = dir
            .0
            .join(IMAGES_DIR)
            .join(image_file_of(&history, second.id));
        let (bytes_a, bytes_b) = (fs::read(&a).unwrap(), fs::read(&b).unwrap());
        fs::write(&a, bytes_b).unwrap();
        fs::write(&b, bytes_a).unwrap();

        assert!(history.image(first.id).is_err());
        assert!(history.image(second.id).is_err());
    }

    // ----- Locked -----

    #[test]
    fn a_locked_history_gives_nothing_away_and_says_so() {
        let dir = TempDir::new("locked-reads");
        let history = unlocked(&dir);
        let entry = history.record(text("a")).unwrap();
        lock_again(&history);

        assert!(matches!(history.list(), Err(Error::Locked)));
        assert!(matches!(history.touch(entry.id), Err(Error::Locked)));
        assert!(matches!(history.content(entry.id), Err(Error::Locked)));
        assert!(matches!(history.image(entry.id), Err(Error::Locked)));
        assert!(matches!(
            history.ignore_app("com.example.vault", "Vault"),
            Err(Error::Locked)
        ));
        // What the commands return, and the frontend recognises.
        assert_eq!(Error::Locked.to_string(), crate::lock::LOCKED_ERROR);
        // Nothing was changed by the refusals.
        assert!(!history.is_ignored("com.example.vault").unwrap());
    }

    #[test]
    fn capture_keeps_working_while_locked_without_asking_for_touch_id() {
        let dir = TempDir::new("locked-capture");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();

        let words = history.record(text("while locked")).unwrap();
        let shot = history.record(image(b"a picture while locked")).unwrap();

        assert_eq!(soft.prompts(), 0);
        assert_eq!(
            wraps(&history),
            [
                (words.id, "enclave".into(), false),
                (shot.id, "enclave".into(), false)
            ]
        );
        assert_eq!(history.stats().unwrap().texts, 1);
        assert_eq!(history.stats().unwrap().images, 1);

        history.unlock(REASON).unwrap();

        assert_eq!(texts(&history), ["while locked"]);
        assert_eq!(png_of(&history, shot.id), b"a picture while locked");
    }

    #[test]
    fn one_touch_id_opens_everything_and_the_next_unlock_costs_a_single_operation() {
        let dir = TempDir::new("one-prompt");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();
        history.record(text("one")).unwrap();
        history.record(text("two")).unwrap();
        history.record(image(b"three")).unwrap();

        history.unlock(REASON).unwrap();
        // The history key and the three keys wrapped to the Secure Enclave.
        assert_eq!(soft.batches(), [4]);
        assert_eq!(soft.last_reason().as_deref(), Some(REASON));
        // Wrapped under the history key now, and hashed.
        assert!(
            wraps(&history)
                .iter()
                .all(|(_, wrap, hashed)| wrap == "history" && *hashed)
        );

        lock_again(&history);
        history.record(text("four")).unwrap();
        history.unlock(REASON).unwrap();
        assert_eq!(soft.batches(), [4, 2]);

        lock_again(&history);
        history.unlock(REASON).unwrap();
        assert_eq!(soft.batches(), [4, 2, 1]);
        assert_eq!(texts(&history), ["four", "two", "one"]);
    }

    #[test]
    fn a_big_image_is_never_encrypted_again() {
        let dir = TempDir::new("no-reencrypt");
        let history = open(&dir);
        let shot = history.record(image(&[7; 50_000])).unwrap();
        let file = dir
            .0
            .join(IMAGES_DIR)
            .join(image_file_of(&history, shot.id));
        let before = fs::read(&file).unwrap();

        history.unlock(REASON).unwrap();

        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(png_of(&history, shot.id), vec![7; 50_000]);
    }

    #[test]
    fn copies_made_while_locked_are_merged_with_what_was_there_on_unlock() {
        let dir = TempDir::new("merge");
        let history = unlocked(&dir);
        let early = history.record_at(text("same"), NOW).unwrap();
        let other = history.record_at(text("other"), NOW + 1).unwrap();
        let shot = history
            .record_at(image_from(b"same picture", "com.apple.Preview"), NOW + 2)
            .unwrap();
        lock_again(&history);

        // Copied again, twice, and a picture again, while locked.
        let late_a = history
            .record_at(text_from("same", "com.apple.Terminal"), NOW + 10)
            .unwrap();
        let late_b = history
            .record_at(text_from("same", "com.apple.mail"), NOW + 20)
            .unwrap();
        let shot_again = history
            .record_at(image_from(b"same picture", "com.apple.Safari"), NOW + 30)
            .unwrap();
        let fresh = history.record_at(text("fresh"), NOW + 40).unwrap();
        assert_eq!(history.stats().unwrap().texts, 5);
        assert_eq!(image_files(&dir).len(), 2);

        history.unlock(REASON).unwrap();

        // The newest copy of each stays, the older rows and files are gone.
        let entries = history.list().unwrap();
        let kept: Vec<_> = entries.iter().map(|e| e.id).collect();
        assert_eq!(kept, [fresh.id, shot_again.id, late_b.id, other.id]);
        assert!(
            ![early.id, shot.id, late_a.id]
                .iter()
                .any(|id| kept.contains(id))
        );
        assert_eq!(
            entries[2].source_bundle_id.as_deref(),
            Some("com.apple.mail")
        );
        assert_eq!(image_files(&dir).len(), 1);
        assert_eq!(png_of(&history, shot_again.id), b"same picture");
        // And it dedupes on its own from now on.
        let again = history.record_at(text("same"), NOW + 50).unwrap();
        assert_eq!(again.id, late_b.id);
        assert_eq!(history.list().unwrap().len(), 4);
    }

    #[test]
    fn an_older_copy_made_while_locked_does_not_replace_a_newer_one() {
        let dir = TempDir::new("merge-older");
        let history = unlocked(&dir);
        let newest = history.record_at(text("same"), NOW + 100).unwrap();
        lock_again(&history);
        history.record_at(text("same"), NOW).unwrap();

        history.unlock(REASON).unwrap();

        assert_eq!(ids(&history), [newest.id]);
        assert_eq!(history.list().unwrap()[0].captured_at, NOW + 100);
    }

    #[test]
    fn a_copy_made_while_the_prompt_is_up_is_opened_by_the_same_touch_id() {
        let dir = TempDir::new("during-prompt");
        let soft = Arc::new(Soft::new());
        let history = Arc::new(History::open(&dir.0, soft.clone()).unwrap());
        let before = history.record(text("before the prompt")).unwrap();
        let during = Arc::new(Mutex::new(None));
        soft.on_prompt({
            let (history, during) = (history.clone(), during.clone());
            move || {
                // Still locked: it is wrapped to the Secure Enclave, and its
                // key is kept for the unlock to re-wrap.
                *during.lock().unwrap() = Some(history.record(text("during the prompt")).unwrap());
                // Nobody can start a second unlock meanwhile.
                assert!(matches!(history.unlock(REASON), Err(Error::Busy)));
            }
        });

        history.unlock(REASON).unwrap();

        let during = during.lock().unwrap().take().unwrap();
        assert_eq!(soft.prompts(), 1);
        assert_eq!(ids(&history), [during.id, before.id]);
        assert!(
            wraps(&history)
                .iter()
                .all(|(_, wrap, hashed)| wrap == "history" && *hashed)
        );
        // Open now: the next copy is wrapped under the history key at once.
        let after = history.record(text("after")).unwrap();
        assert_eq!(
            wraps(&history).last().unwrap(),
            &(after.id, "history".into(), true)
        );
    }

    #[test]
    fn an_unlock_that_does_not_happen_leaves_the_history_locked_and_untouched() {
        let dir = TempDir::new("unlock-fails");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();
        let entry = history.record(text("kept")).unwrap();

        soft.answer(Outcome::Cancel);
        assert!(matches!(
            history.unlock(REASON),
            Err(Error::Enclave(EnclaveError::Authentication { code }))
                if code == la_error::USER_CANCEL
        ));
        soft.answer(Outcome::Refuse);
        assert!(matches!(
            history.unlock(REASON),
            Err(Error::Enclave(EnclaveError::Authentication { code }))
                if code == la_error::AUTHENTICATION_FAILED
        ));

        assert!(!history.keyring().is_open());
        assert!(matches!(history.list(), Err(Error::Locked)));
        assert!(!history.key_lost());
        assert_eq!(wraps(&history), [(entry.id, "enclave".into(), false)]);
        // Captures go on, and the next try works.
        history.record(text("also kept")).unwrap();
        soft.answer(Outcome::Accept);
        history.unlock(REASON).unwrap();
        assert_eq!(texts(&history), ["also kept", "kept"]);
    }

    #[test]
    fn a_key_that_cannot_be_used_any_more_is_not_a_cancel_and_can_be_started_over() {
        let dir = TempDir::new("key-lost");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();
        history.unlock(REASON).unwrap();
        history.record(text("lost for good")).unwrap();
        history.record(image(b"lost too")).unwrap();
        lock_again(&history);
        history.record(text("lost as well")).unwrap();

        soft.answer(Outcome::KeyLost);
        assert!(matches!(
            history.unlock(REASON),
            Err(Error::Enclave(EnclaveError::KeyUnusable))
        ));
        assert!(history.key_lost());
        assert!(!history.keyring().is_open());

        // Starting over: nothing of the old history stays, and the key is new.
        let public_key = |history: &History| {
            history
                .lock()
                .query_row("SELECT public_key FROM enclave", [], |row| {
                    row.get::<_, Vec<u8>>(0)
                })
                .unwrap()
        };
        let old_key = public_key(&history);
        let removed = history.reset().unwrap();
        assert_eq!(removed, 3);
        assert!(!history.key_lost());
        assert!(image_files(&dir).is_empty());
        assert_ne!(public_key(&history), old_key);

        // With a new key, everything works again.
        soft.answer(Outcome::Accept);
        history.unlock(REASON).unwrap();
        assert!(history.list().unwrap().is_empty());
        history.record(text("a new start")).unwrap();
        assert_eq!(texts(&history), ["a new start"]);
        drop(history);
        assert_eq!(texts(&unlocked(&dir)), ["a new start"]);
    }

    #[test]
    fn a_key_that_does_not_open_the_history_key_counts_as_lost() {
        // Another Secure Enclave key under the stored handle: it agrees on
        // something, which opens nothing.
        let dir = TempDir::new("wrong-key");
        let history = open(&dir);
        history.record(text("a")).unwrap();
        let stranger = Soft::new().create_key().unwrap();
        history
            .lock()
            .execute("UPDATE enclave SET key_blob = ?1", [stranger.blob])
            .unwrap();

        assert!(matches!(history.unlock(REASON), Err(Error::KeyLost)));
        assert!(history.key_lost());
        assert!(!history.keyring().is_open());
    }

    #[test]
    fn an_unusable_handle_is_refused_before_anyone_is_asked_anything() {
        let dir = TempDir::new("bad-handle");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();
        history
            .lock()
            .execute("UPDATE enclave SET key_blob = x'0102'", [])
            .unwrap();

        assert!(matches!(
            history.unlock(REASON),
            Err(Error::Enclave(EnclaveError::KeyUnusable))
        ));
        assert!(history.key_lost());
        assert_eq!(soft.prompts(), 0);
    }

    #[test]
    fn a_history_with_no_key_row_is_lost_not_crashing() {
        let dir = TempDir::new("no-key-row");
        let history = open(&dir);
        history.lock().execute("DELETE FROM enclave", []).unwrap();

        assert!(matches!(history.unlock(REASON), Err(Error::KeyLost)));
        // Nothing can be recorded safely either.
        assert!(history.record(text("a")).is_err());
        history.reset().unwrap();
        history.unlock(REASON).unwrap();
        history.record(text("b")).unwrap();
    }

    #[test]
    fn an_entry_that_cannot_be_opened_at_unlock_is_dropped_not_kept_forever() {
        let dir = TempDir::new("unreadable-at-unlock");
        let history = open(&dir);
        let good = history.record(text("good")).unwrap();
        let bad = history.record(text("bad")).unwrap();
        history
            .lock()
            .execute(
                "UPDATE entries SET wrapped_key = x'00' WHERE id = ?1",
                [bad.id],
            )
            .unwrap();

        history.unlock(REASON).unwrap();

        assert_eq!(ids(&history), [good.id]);
    }

    #[test]
    fn eviction_works_while_locked_and_deletes_the_image_file() {
        let dir = TempDir::new("locked-eviction");
        let history = open(&dir);
        history.record_at(image(b"oldest"), NOW).unwrap();
        assert_eq!(image_files(&dir).len(), 1);

        for i in 0..MAX_ENTRIES {
            history
                .record_at(text(&i.to_string()), NOW + 1 + i as i64)
                .unwrap();
        }

        // Past the maximum: the oldest went, and its file with it.
        let stats = history.stats().unwrap();
        assert_eq!((stats.texts, stats.images), (MAX_ENTRIES as u64, 0));
        assert!(image_files(&dir).is_empty());
    }

    #[test]
    fn expiry_and_clearing_work_while_locked() {
        let dir = TempDir::new("locked-expiry");
        let history = open(&dir);
        history.record_at(image(b"old"), NOW - 8 * DAY_MS).unwrap();
        history.record_at(text("recent"), NOW - DAY_MS).unwrap();
        history.record_at(text("also recent"), NOW).unwrap();
        assert_eq!(image_files(&dir).len(), 1);

        assert_eq!(history.purge_expired_at(NOW).unwrap(), 1);
        assert!(image_files(&dir).is_empty());

        assert_eq!(history.clear().unwrap(), 2);
        assert_eq!(history.stats().unwrap().texts, 0);
        assert!(matches!(history.list(), Err(Error::Locked)));
    }

    // ----- Behaviour that did not change -----

    #[test]
    fn image_stats_and_info_come_from_what_was_stored() {
        let dir = TempDir::new("image-info");
        let history = unlocked(&dir);
        let entry = history.record(image(b"fake png")).unwrap();

        let EntryContent::Image {
            width,
            height,
            bytes,
        } = &entry.content
        else {
            panic!("expected an image entry");
        };
        assert_eq!((*width, *height, *bytes), (2, 1, 8));
        let listed = history.list().unwrap();
        let EntryContent::Image {
            width,
            height,
            bytes,
        } = &listed[0].content
        else {
            panic!("expected an image entry");
        };
        assert_eq!((*width, *height, *bytes), (2, 1, 8));
    }

    #[test]
    fn evicted_image_file_is_deleted() {
        let dir = TempDir::new("evict");
        let history = unlocked(&dir);
        let oldest = history.record_at(image(b"oldest"), NOW).unwrap();
        assert_eq!(image_files(&dir).len(), 1);

        for i in 0..MAX_ENTRIES {
            history
                .record_at(text(&i.to_string()), NOW + 1 + i as i64)
                .unwrap();
        }

        assert_eq!(history.list().unwrap().len(), MAX_ENTRIES);
        assert!(!ids(&history).contains(&oldest.id));
        assert!(image_files(&dir).is_empty());
    }

    #[test]
    fn expired_entries_and_their_files_are_purged() {
        let dir = TempDir::new("expire");
        let history = unlocked(&dir);
        history.record_at(image(b"old"), NOW - 8 * DAY_MS).unwrap();
        history.record_at(text("recent"), NOW - DAY_MS).unwrap();

        assert_eq!(history.purge_expired_at(NOW).unwrap(), 1);
        assert_eq!(texts(&history), ["recent"]);
        assert!(image_files(&dir).is_empty());
    }

    #[test]
    fn opening_purges_what_expired_meanwhile() {
        let dir = TempDir::new("expire-open");
        let history = History::open_at(&dir.0, Arc::new(Soft::new()), NOW).unwrap();
        history.record_at(text("old"), NOW).unwrap();
        drop(history);

        let later = History::open_at(&dir.0, Arc::new(Soft::new()), NOW + 7 * DAY_MS + 1).unwrap();
        assert_eq!(later.stats().unwrap().texts, 0);
    }

    #[test]
    fn retention_defaults_to_a_week_and_only_takes_the_offered_choices() {
        let dir = TempDir::new("retention");
        let history = unlocked(&dir);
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
        assert_eq!(open(&dir).retention_days().unwrap(), 1);
    }

    #[test]
    fn lock_defaults_to_ten_minutes_and_the_choice_survives_a_restart() {
        let dir = TempDir::new("lock-after");
        let history = open(&dir);
        assert_eq!(history.lock_after().unwrap(), LockAfter::Min10);

        for choice in LockAfter::CHOICES {
            history.set_lock_after(choice).unwrap();
            assert_eq!(history.lock_after().unwrap(), choice);
        }
        history.set_lock_after(LockAfter::Always).unwrap();
        drop(history);
        assert_eq!(open(&dir).lock_after().unwrap(), LockAfter::Always);
    }

    #[test]
    fn an_unknown_stored_lock_choice_falls_back_to_the_default() {
        let dir = TempDir::new("lock-after-garbage");
        let history = open(&dir);
        // "off" was a choice once: the history cannot be opened without
        // Touch ID any more, so it reads as the default.
        for stored in ["whenever", "off"] {
            history
                .lock()
                .execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                    params![LOCK_AFTER_KEY, stored],
                )
                .unwrap();
            assert_eq!(history.lock_after().unwrap(), LockAfter::DEFAULT);
        }
    }

    #[test]
    fn the_last_version_is_swapped_for_the_running_one_even_while_locked() {
        let dir = TempDir::new("last-version");
        // Locked, as at launch: the version is not secret and needs no key.
        let history = open(&dir);
        assert_eq!(history.swap_last_version("0.4.0").unwrap(), None);
        assert_eq!(
            history.swap_last_version("0.4.0").unwrap().as_deref(),
            Some("0.4.0")
        );
        assert_eq!(
            history.swap_last_version("0.5.0").unwrap().as_deref(),
            Some("0.4.0")
        );
        drop(history);

        // The next launch finds what the last one left.
        assert_eq!(
            open(&dir).swap_last_version("0.5.0").unwrap().as_deref(),
            Some("0.5.0")
        );
    }

    #[test]
    fn the_last_version_does_not_touch_the_other_settings() {
        let dir = TempDir::new("last-version-and-settings");
        let history = open(&dir);
        history.set_lock_after(LockAfter::Always).unwrap();
        history.set_retention_days(3).unwrap();
        history.swap_last_version("0.4.0").unwrap();
        assert_eq!(history.lock_after().unwrap(), LockAfter::Always);
        assert_eq!(history.retention_days().unwrap(), 3);
    }

    #[test]
    fn the_lock_and_the_retention_settings_do_not_touch_each_other() {
        let dir = TempDir::new("lock-and-retention");
        let history = open(&dir);
        history.set_lock_after(LockAfter::Always).unwrap();
        history.set_retention_days(3).unwrap();
        assert_eq!(history.lock_after().unwrap(), LockAfter::Always);
        assert_eq!(history.retention_days().unwrap(), 3);
    }

    #[test]
    fn clear_empties_everything() {
        let dir = TempDir::new("clear");
        let history = unlocked(&dir);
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
        let history = unlocked(&dir);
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
        let history = unlocked(&dir);
        let lost = history.record(image(b"lost")).unwrap();
        let kept = history.record(image(b"kept")).unwrap();
        let lost_file = image_file_of(&history, lost.id);
        let kept_file = image_file_of(&history, kept.id);
        drop(history);
        fs::remove_file(dir.0.join(IMAGES_DIR).join(&lost_file)).unwrap();
        let stray = dir.0.join(IMAGES_DIR).join("stray.png");
        fs::write(&stray, b"x").unwrap();

        let history = unlocked(&dir);
        assert_eq!(ids(&history), [kept.id]);
        assert!(!stray.exists());
        assert_eq!(image_files(&dir), [kept_file]);
    }

    #[test]
    fn database_shrinks_and_zeroes_what_it_deletes() {
        let dir = TempDir::new("pragmas");
        let history = open(&dir);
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
    fn a_new_database_comes_with_the_default_ignored_apps() {
        let dir = TempDir::new("ignored-fresh");
        let history = open(&dir);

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
    fn a_removed_default_app_does_not_come_back() {
        for from_v1 in [false, true] {
            let dir = TempDir::new(&format!("ignored-removed-{from_v1}"));
            if from_v1 {
                write_v1_database(&dir.0);
            }
            let history = open(&dir);
            history.unignore_app("com.nordsec.nordpass").unwrap();
            assert!(!history.is_ignored("com.nordsec.nordpass").unwrap());
            drop(history);

            let reopened = open(&dir);
            assert!(!reopened.is_ignored("com.nordsec.nordpass").unwrap());
            assert_eq!(
                reopened.ignored_apps().unwrap().len(),
                DEFAULT_IGNORED_APPS.len() - 1
            );
        }
    }

    #[test]
    fn ignoring_an_app_deletes_what_it_copied_and_nothing_else() {
        let dir = TempDir::new("ignore-app");
        let history = unlocked(&dir);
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
        history
            .record(image_from(b"vault shot", "com.example.vault"))
            .unwrap();
        assert!(!history.is_ignored("com.example.vault").unwrap());
        assert_eq!(image_files(&dir).len(), 2);

        let removed = history.ignore_app("com.example.vault", "Vault").unwrap();

        assert_eq!(removed, 3);
        assert!(history.is_ignored("com.example.vault").unwrap());
        assert!(history.ignored_apps().unwrap().contains(&IgnoredApp {
            bundle_id: "com.example.vault".into(),
            name: "Vault".into()
        }));
        assert_eq!(ids(&history), [kept_shot.id, kept.id]);
        assert_eq!(image_files(&dir).len(), 1);
        assert_eq!(png_of(&history, kept_shot.id), b"notes shot");
    }

    #[test]
    fn ignoring_an_app_again_renames_it_and_removes_nothing() {
        let dir = TempDir::new("ignore-twice");
        let history = unlocked(&dir);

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
        let history = unlocked(&dir);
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
        let history = unlocked(&dir);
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
    fn unlocking_removes_the_texts_that_hold_a_secret() {
        let dir = TempDir::new("secrets");
        let history = unlocked(&dir);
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

        // Locked, nothing can tell what the texts hold: the check runs once
        // they can be read.
        let history = open(&dir);
        assert_eq!(history.stats().unwrap().texts, 3);
        history.unlock(REASON).unwrap();

        assert_eq!(texts(&history), ["a normal copy"]);
        assert_eq!(history.list().unwrap().len(), 2);
        assert!(history.image(shot.id).unwrap().is_some());
        // Never on disk in clear, deleted or not.
        let disk = disk_content(&dir.0);
        assert!(!contains(&disk, &token));
        assert!(!contains(&disk, "hunter2"));
    }

    #[test]
    fn secrets_are_looked_for_on_every_unlock() {
        let dir = TempDir::new("secrets-every-unlock");
        let history = unlocked(&dir);
        history.record(text("fine")).unwrap();
        lock_again(&history);

        // A secret that slipped in while locked goes at the next unlock.
        history.record(text(&fake_token())).unwrap();
        assert_eq!(history.stats().unwrap().texts, 2);
        history.unlock(REASON).unwrap();

        assert_eq!(texts(&history), ["fine"]);
    }

    #[test]
    fn ignored_apps_serialize_for_the_frontend() {
        let dir = TempDir::new("ignored-json");
        let history = open(&dir);
        let json = serde_json::to_value(history.ignored_apps().unwrap()).unwrap();

        assert_eq!(json[0]["bundleId"], "com.1password.1password");
        assert_eq!(json[0]["name"], "1Password");
        assert!(json[0].get("bundle_id").is_none());
    }

    #[test]
    fn serializes_for_the_frontend() {
        let dir = TempDir::new("json");
        let history = unlocked(&dir);
        let entry = history.record(text("hello")).unwrap();
        let json = serde_json::to_value(&entry).unwrap();

        assert_eq!(json["kind"], "text");
        assert_eq!(json["text"], "hello");
        assert_eq!(json["sourceBundleId"], "com.apple.Notes");
        assert!(json.get("hash").is_none());

        // An image has no path: the picture is served from memory.
        let shot = history.record(image(b"png")).unwrap();
        let json = serde_json::to_value(&shot).unwrap();
        assert_eq!(json["kind"], "image");
        assert_eq!(json["width"], 2);
        assert_eq!(json["bytes"], 3);
        assert!(json.get("path").is_none());

        let stats = serde_json::to_value(history.stats().unwrap()).unwrap();
        assert_eq!(stats["texts"], 1);
        assert!(stats["diskBytes"].as_u64().unwrap() > 0);
    }

    // ----- Migrations -----

    #[test]
    fn a_new_database_gets_its_key_and_starts_locked() {
        let dir = TempDir::new("fresh");
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();

        assert_eq!(user_version(&history), 3);
        assert!(!history.keyring().is_open());
        assert!(matches!(history.list(), Err(Error::Locked)));
        // No Touch ID to make the key, and one to open the history.
        assert_eq!(soft.prompts(), 0);
        history.unlock(REASON).unwrap();
        assert_eq!(soft.batches(), [1]);
        assert!(history.list().unwrap().is_empty());
    }

    #[test]
    fn without_a_secure_enclave_nothing_is_kept_in_clear_instead() {
        let dir = TempDir::new("no-enclave");
        let soft = Arc::new(Soft::new());
        soft.break_creation();

        let opened = History::open(&dir.0, soft);

        assert!(matches!(
            opened.err(),
            Some(Error::Enclave(EnclaveError::Unavailable))
        ));
        // No key was stored, and the app does not start: no copy is kept.
        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'enclave'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }

    #[test]
    fn opening_a_version_1_database_adds_the_ignored_apps_and_keeps_the_history() {
        let dir = TempDir::new("ignored-v1");
        write_v1_database(&dir.0);

        let history = unlocked(&dir);

        assert_eq!(user_version(&history), 3);
        assert_eq!(
            history.ignored_apps().unwrap().len(),
            DEFAULT_IGNORED_APPS.len()
        );
        assert!(history.is_ignored("com.nordsec.nordpass").unwrap());
        // What the user had is still there.
        let entries = history.list().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(texts(&history), ["my old history"]);
        assert_eq!(png_of(&history, entries[1].id), b"old png");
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

        let history = unlocked(&dir);

        assert_eq!(texts(&history), ["my old history"]);
        assert_eq!(history.list().unwrap().len(), 2);
        assert_eq!(image_files(&dir).len(), 1);
        assert!(!contains(&disk_content(&dir.0), "secret screenshot"));
    }

    #[test]
    fn a_failed_migration_to_version_2_changes_nothing() {
        let dir = TempDir::new("ignored-atomic");
        write_v1_database(&dir.0);
        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        // In the way of version 2's table.
        conn.execute_batch("CREATE TABLE ignored_apps (oops TEXT)")
            .unwrap();

        let soft = Soft::new();
        assert!(migrate(&conn, &soft, &dir.0.join(IMAGES_DIR)).is_err());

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
    fn the_history_of_today_is_encrypted_without_losing_anything() {
        let dir = TempDir::new("v2-to-v3");
        write_v2_database(&dir.0);
        // The fixture is what it claims to be: readable by anyone.
        assert!(contains(&disk_content(&dir.0), "MARKER-TEXT-ONE"));
        assert!(contains(&disk_content(&dir.0), "MARKER-SHOT-ONE"));
        let soft = Arc::new(Soft::new());

        let history = History::open(&dir.0, soft.clone()).unwrap();
        assert_eq!(user_version(&history), 3);
        // Opening needs no Touch ID: only the public key wraps.
        assert_eq!(soft.prompts(), 0);
        assert!(!history.keyring().is_open());

        // Nothing readable is left anywhere in the folder, the log included.
        let disk = disk_content(&dir.0);
        for marker in [
            "MARKER-TEXT-ONE",
            "MARKER-TEXT-TWO",
            "MARKER-TOKEN",
            "MARKER-SHOT-ONE",
            "MARKER-SHOT-TWO",
            "MARKER-STRAY",
            "café",
            "Aperçu",
            "com.apple.Preview",
            "com.apple.Terminal",
            &fake_token(),
        ] {
            assert!(!contains(&disk, marker), "{marker} is still on disk");
        }
        assert!(
            image_files(&dir).iter().all(|name| name.ends_with(".enc")),
            "{:?}",
            image_files(&dir)
        );
        assert_eq!(image_files(&dir).len(), 2);
        // The log was emptied, and the marker of the clean-up is gone.
        assert_eq!(
            fs::metadata(dir.0.join(WAL_FILE)).map_or(0, |meta| meta.len()),
            0
        );
        let pending: Option<String> = history
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [SCRUB_PENDING_KEY],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert!(pending.is_none());

        // All of it comes back with one Touch ID: what was readable, in the
        // same order, with the same ids, apps and pictures.
        history.unlock(REASON).unwrap();
        assert_eq!(soft.batches(), [1]);
        let entries = history.list().unwrap();
        let summary: Vec<_> = entries
            .iter()
            .map(|e| match &e.content {
                EntryContent::Text { text } => text.clone(),
                EntryContent::Image {
                    width,
                    height,
                    bytes,
                } => {
                    format!("image {width}x{height} {bytes}")
                }
            })
            .collect();
        assert_eq!(
            summary,
            [
                "image 40x30 19".to_owned(),
                "image 40x30 19".to_owned(),
                "MARKER-TEXT-TWO".to_owned(),
                "MARKER-TEXT-ONE café ☕".to_owned(),
            ]
        );
        assert_eq!(
            entries.iter().map(|e| e.id).collect::<Vec<_>>(),
            [5, 4, 2, 1]
        );
        assert_eq!(entries[0].source_app.as_deref(), Some("Aperçu"));
        assert_eq!(
            entries[3].source_bundle_id.as_deref(),
            Some("com.apple.Notes")
        );
        assert_eq!(png_of(&history, 5), b"PNG MARKER-SHOT-TWO");
        assert_eq!(png_of(&history, 4), b"PNG MARKER-SHOT-ONE");
        // The secret and the entry whose picture was gone did not make it.
        assert!(!texts(&history).iter().any(|text| text.contains("TOKEN")));
        // The settings did.
        assert_eq!(history.retention_days().unwrap(), 3);
        assert!(history.is_ignored("com.example.vault").unwrap());
        // "Off" is not a choice any more: the default applies.
        assert_eq!(history.lock_after().unwrap(), LockAfter::DEFAULT);

        // An id that was used is not used again.
        let next = history.record(text("new")).unwrap();
        assert!(next.id > 6, "{}", next.id);
        // And a copy of what was there before is a duplicate, not a new entry.
        let again = history.record(text("MARKER-TEXT-TWO")).unwrap();
        assert_eq!(again.id, 2);
    }

    #[test]
    fn a_migration_that_fails_leaves_the_old_history_as_it_was() {
        let dir = TempDir::new("v2-atomic");
        write_v2_database(&dir.0);
        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        // In the way of version 3's table, which is only created once the
        // encrypted files are written.
        conn.execute_batch("CREATE TABLE enclave (oops TEXT)")
            .unwrap();
        let png_before = fs::read(dir.0.join(IMAGES_DIR).join("00000000000000aa.png")).unwrap();

        let opened = History::open(&dir.0, Arc::new(Soft::new()));

        assert!(opened.is_err());
        let (version, rows): (i32, i64) = (
            conn.query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap(),
            conn.query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
                .unwrap(),
        );
        assert_eq!((version, rows), (2, 6));
        let texts_left: i64 = conn
            .query_row(
                "SELECT count(*) FROM entries WHERE text LIKE 'MARKER-TEXT%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(texts_left, 2);
        // The pictures are where they were, and no encrypted file is left.
        assert_eq!(
            fs::read(dir.0.join(IMAGES_DIR).join("00000000000000aa.png")).unwrap(),
            png_before
        );
        assert!(image_files(&dir).iter().all(|name| name.ends_with(".png")));
    }

    #[test]
    fn a_migration_without_a_secure_enclave_changes_nothing_and_keeps_nothing_new() {
        let dir = TempDir::new("v2-no-enclave");
        write_v2_database(&dir.0);
        let soft = Arc::new(Soft::new());
        soft.break_creation();

        assert!(History::open(&dir.0, soft).is_err());

        let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 6);
        assert_eq!(image_files(&dir).len(), 3);
    }

    #[test]
    fn a_clean_up_interrupted_after_the_migration_is_finished_at_the_next_open() {
        let dir = TempDir::new("scrub-resume");
        let history = open(&dir);
        history
            .lock()
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, '1')",
                [SCRUB_PENDING_KEY],
            )
            .unwrap();
        // A plaintext file the migration did not get to delete.
        let leftover = dir.0.join(IMAGES_DIR).join("00000000000000ee.png");
        fs::write(&leftover, b"PNG MARKER-LEFTOVER").unwrap();
        drop(history);

        let history = open(&dir);

        assert!(!leftover.exists());
        let pending: Option<String> = history
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [SCRUB_PENDING_KEY],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert!(pending.is_none());
    }
}
