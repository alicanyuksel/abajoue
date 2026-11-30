//! In-memory clipboard history. Images are written as PNG files next to it.
//!
//! Nothing is persisted across launches yet, so the images folder is wiped
//! when the history is created.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::{Capture, Captured};

/// Oldest entries (and their image files) are dropped past this count.
pub const MAX_ENTRIES: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipEntry {
    pub id: u64,
    #[serde(flatten)]
    pub content: EntryContent,
    pub source_app: Option<String>,
    pub source_bundle_id: Option<String>,
    /// Milliseconds since the Unix epoch, updated when the same content is copied again.
    pub captured_at: u64,
    #[serde(skip)]
    hash: u64,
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
        bytes: usize,
    },
}

pub struct History {
    images_dir: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Newest first.
    entries: VecDeque<ClipEntry>,
    last_id: u64,
}

impl History {
    pub fn new(images_dir: PathBuf) -> io::Result<Self> {
        if images_dir.exists() {
            fs::remove_dir_all(&images_dir)?;
        }
        fs::create_dir_all(&images_dir)?;
        Ok(Self {
            images_dir,
            inner: Mutex::default(),
        })
    }

    /// Adds a capture on top of the history. Content already in the history is
    /// moved back on top instead of being duplicated.
    pub fn record(&self, capture: Capture) -> io::Result<ClipEntry> {
        let hash = content_hash(&capture.content);
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);

        if let Some(pos) = inner.entries.iter().position(|e| e.hash == hash) {
            let mut entry = inner.entries.remove(pos).expect("position comes from iter");
            entry.captured_at = now_ms();
            entry.source_app = capture.source_app;
            entry.source_bundle_id = capture.source_bundle_id;
            inner.entries.push_front(entry.clone());
            return Ok(entry);
        }

        let content = match capture.content {
            Captured::Text(text) => EntryContent::Text { text },
            Captured::Image { png, width, height } => {
                let path = self.images_dir.join(format!("{hash:016x}.png"));
                fs::write(&path, &png)?;
                EntryContent::Image {
                    path,
                    width,
                    height,
                    bytes: png.len(),
                }
            }
        };

        inner.last_id += 1;
        let entry = ClipEntry {
            id: inner.last_id,
            content,
            source_app: capture.source_app,
            source_bundle_id: capture.source_bundle_id,
            captured_at: now_ms(),
            hash,
        };
        inner.entries.push_front(entry.clone());

        while inner.entries.len() > MAX_ENTRIES {
            if let Some(EntryContent::Image { path, .. }) =
                inner.entries.pop_back().map(|e| e.content)
                && let Err(err) = fs::remove_file(&path)
            {
                log::warn!("could not delete {}: {err}", path.display());
            }
        }

        Ok(entry)
    }

    pub fn get(&self, id: u64) -> Option<ClipEntry> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.iter().find(|e| e.id == id).cloned()
    }

    /// Moves an entry back on top, as when it is copied again.
    pub fn touch(&self, id: u64) -> Option<ClipEntry> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let pos = inner.entries.iter().position(|e| e.id == id)?;
        let mut entry = inner.entries.remove(pos)?;
        entry.captured_at = now_ms();
        inner.entries.push_front(entry.clone());
        Some(entry)
    }

    /// Newest first.
    pub fn list(&self) -> Vec<ClipEntry> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.iter().cloned().collect()
    }
}

fn content_hash(content: &Captured) -> u64 {
    let mut hasher = DefaultHasher::new();
    match content {
        Captured::Text(text) => {
            0u8.hash(&mut hasher);
            text.hash(&mut hasher);
        }
        Captured::Image { png, .. } => {
            1u8.hash(&mut hasher);
            png.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_images_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("abajoue-test-{name}-{}", std::process::id()))
    }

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

    #[test]
    fn newest_entry_comes_first() {
        let history = History::new(temp_images_dir("order")).unwrap();
        history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();

        let texts: Vec<_> = history
            .list()
            .into_iter()
            .map(|e| match e.content {
                EntryContent::Text { text } => text,
                EntryContent::Image { .. } => unreachable!(),
            })
            .collect();
        assert_eq!(texts, ["b", "a"]);
    }

    #[test]
    fn copying_again_moves_entry_to_top_without_duplicate() {
        let history = History::new(temp_images_dir("dedupe")).unwrap();
        let first = history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();
        let again = history.record(text("a")).unwrap();

        assert_eq!(again.id, first.id);
        let ids: Vec<_> = history.list().iter().map(|e| e.id).collect();
        assert_eq!(ids, [first.id, first.id + 1]);
    }

    #[test]
    fn touch_moves_entry_to_top_and_keeps_its_source() {
        let history = History::new(temp_images_dir("touch")).unwrap();
        let first = history.record(text("a")).unwrap();
        history.record(text("b")).unwrap();

        let touched = history.touch(first.id).unwrap();

        assert_eq!(touched.source_bundle_id.as_deref(), Some("com.apple.Notes"));
        assert!(touched.captured_at >= first.captured_at);
        assert_eq!(history.list()[0].id, first.id);
        assert!(history.touch(999).is_none());
        assert_eq!(history.get(first.id).unwrap().id, first.id);
    }

    #[test]
    fn image_is_written_as_png_file() {
        let dir = temp_images_dir("image");
        let history = History::new(dir.clone()).unwrap();
        let entry = history.record(image(b"fake png")).unwrap();

        let EntryContent::Image { path, bytes, .. } = entry.content else {
            panic!("expected an image entry");
        };
        assert!(path.starts_with(&dir));
        assert_eq!(fs::read(&path).unwrap(), b"fake png");
        assert_eq!(bytes, 8);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn evicted_image_file_is_deleted() {
        let dir = temp_images_dir("evict");
        let history = History::new(dir.clone()).unwrap();
        let entry = history.record(image(b"oldest")).unwrap();
        let EntryContent::Image { path, .. } = entry.content else {
            panic!("expected an image entry");
        };

        for i in 0..MAX_ENTRIES {
            history.record(text(&i.to_string())).unwrap();
        }

        assert_eq!(history.list().len(), MAX_ENTRIES);
        assert!(!path.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn serializes_for_the_frontend() {
        let history = History::new(temp_images_dir("json")).unwrap();
        let entry = history.record(text("hello")).unwrap();
        let json = serde_json::to_value(&entry).unwrap();

        assert_eq!(json["kind"], "text");
        assert_eq!(json["text"], "hello");
        assert_eq!(json["sourceBundleId"], "com.apple.Notes");
        assert!(json.get("hash").is_none());
    }
}
