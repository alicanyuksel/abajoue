//! Reads the macOS general pasteboard.
//!
//! macOS has no "clipboard changed" event: like Maccy, we poll the
//! pasteboard's `changeCount` and only read it when the counter moves.

use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSWorkspace};
use objc2_foundation::{NSData, NSDictionary, NSString};

use super::classify::{self, Decision, IgnoreReason};
use super::history::EntryContent;
use super::{Capture, Captured};

/// Result of one poll.
pub enum Poll {
    Unchanged,
    Ignored(IgnoreReason),
    Captured(Capture),
}

pub struct PasteboardReader {
    last_change_count: isize,
}

impl PasteboardReader {
    /// Starts from the current state: what is already on the clipboard at
    /// launch is not captured.
    pub fn new() -> Self {
        let last_change_count =
            autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());
        Self { last_change_count }
    }

    pub fn poll(&mut self) -> Poll {
        // The watcher runs on its own thread, which has no autorelease pool:
        // without this one, every Objective-C object read here would leak.
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let change_count = pasteboard.changeCount();
            if change_count == self.last_change_count {
                return Poll::Unchanged;
            }
            self.last_change_count = change_count;

            let types: Vec<String> = pasteboard
                .types()
                .map(|types| types.iter().map(|t| t.to_string()).collect())
                .unwrap_or_default();

            let content = match classify::classify(&types) {
                Decision::Ignore(reason) => return Poll::Ignored(reason),
                Decision::Text => read_text(&pasteboard),
                Decision::Image { png } => read_image(&pasteboard, png),
            };
            let Some(content) = content else {
                return Poll::Ignored(IgnoreReason::Unsupported);
            };

            let (source_app, source_bundle_id) = frontmost_app();
            Poll::Captured(Capture {
                content,
                source_app,
                source_bundle_id,
            })
        })
    }
}

fn read_text(pasteboard: &NSPasteboard) -> Option<Captured> {
    let text = pasteboard
        .stringForType(&NSString::from_str(classify::TEXT))?
        .to_string();
    if text.trim().is_empty() {
        return None;
    }
    Some(Captured::Text(text))
}

fn read_image(pasteboard: &NSPasteboard, has_png: bool) -> Option<Captured> {
    let source_type = if has_png {
        classify::PNG
    } else {
        classify::TIFF
    };
    let data = pasteboard.dataForType(&NSString::from_str(source_type))?;
    let rep = NSBitmapImageRep::imageRepWithData(&data)?;
    let width = u32::try_from(rep.pixelsWide()).ok()?;
    let height = u32::try_from(rep.pixelsHigh()).ok()?;

    let png = if has_png {
        data.to_vec()
    } else {
        let properties = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: an empty dictionary is a valid `properties` argument.
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }?
            .to_vec()
    };

    Some(Captured::Image { png, width, height })
}

/// Puts an entry back on the general pasteboard, tagged with
/// [`classify::OWN_COPY`] so the watcher skips it.
pub fn write(content: &EntryContent) -> Result<(), String> {
    // Read the file before touching the pasteboard, so a missing image
    // leaves the current clipboard as it is.
    let png = match content {
        EntryContent::Text { .. } => None,
        EntryContent::Image { path, .. } => Some(
            std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?,
        ),
    };

    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();

        let written = match (content, png) {
            (EntryContent::Text { text }, _) => pasteboard.setString_forType(
                &NSString::from_str(text),
                &NSString::from_str(classify::TEXT),
            ),
            (EntryContent::Image { .. }, Some(png)) => {
                let png = NSData::from_vec(png);
                // TIFF as well: some apps only paste images in that format.
                let tiff = NSBitmapImageRep::imageRepWithData(&png)
                    .and_then(|rep| rep.TIFFRepresentation());
                if let Some(tiff) = tiff {
                    pasteboard.setData_forType(Some(&tiff), &NSString::from_str(classify::TIFF));
                }
                pasteboard.setData_forType(Some(&png), &NSString::from_str(classify::PNG))
            }
            (EntryContent::Image { .. }, None) => false,
        };

        pasteboard.setData_forType(
            Some(&NSData::new()),
            &NSString::from_str(classify::OWN_COPY),
        );

        if written {
            Ok(())
        } else {
            Err("the pasteboard refused the data".to_owned())
        }
    })
}

/// The app in front when the change is seen, most likely the one that copied.
fn frontmost_app() -> (Option<String>, Option<String>) {
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
        return (None, None);
    };
    (
        app.localizedName().map(|name| name.to_string()),
        app.bundleIdentifier().map(|id| id.to_string()),
    )
}

#[cfg(test)]
mod tests {
    //! These use the real system clipboard and overwrite it:
    //! run them with `cargo test -- --ignored`.

    use super::*;

    const TRICKY: &str = "Café crème, naïve « ok » ☕️ 🥕 👨‍👩‍👧 🇫🇷 日本語 — fin";

    fn set_text(text: &str) {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            pasteboard.setString_forType(
                &NSString::from_str(text),
                &NSString::from_str(classify::TEXT),
            );
        });
    }

    #[test]
    #[ignore = "overwrites the system clipboard"]
    fn reader_keeps_emoji_and_accents() {
        let mut reader = PasteboardReader::new();
        set_text(TRICKY);
        match reader.poll() {
            Poll::Captured(Capture {
                content: Captured::Text(text),
                ..
            }) => assert_eq!(text, TRICKY),
            _ => panic!("expected a text capture"),
        }
    }

    #[test]
    #[ignore = "overwrites the system clipboard"]
    fn write_keeps_emoji_and_accents_and_marks_own_copy() {
        write(&EntryContent::Text {
            text: TRICKY.to_owned(),
        })
        .unwrap();

        let (text, types) = autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let text = pasteboard
                .stringForType(&NSString::from_str(classify::TEXT))
                .map(|s| s.to_string());
            let types: Vec<String> = pasteboard
                .types()
                .map(|t| t.iter().map(|t| t.to_string()).collect())
                .unwrap_or_default();
            (text, types)
        });
        assert_eq!(text.as_deref(), Some(TRICKY));
        assert!(types.iter().any(|t| t == classify::OWN_COPY));
    }
}
