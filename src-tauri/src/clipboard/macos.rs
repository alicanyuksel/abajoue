//! Reads the macOS general pasteboard.
//!
//! macOS has no "clipboard changed" event: like Maccy, we poll the
//! pasteboard's `changeCount` and only read it when the counter moves.

use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSWorkspace};
use objc2_foundation::{NSDictionary, NSString};

use super::classify::{self, Decision, IgnoreReason};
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
