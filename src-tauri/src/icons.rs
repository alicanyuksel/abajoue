//! Serves the icons of the apps the history was copied from, to the webview.
//!
//! macOS gives the icon of any installed app from its bundle id, with no
//! network and no permission. The webview asks for
//! `abajoue-icon://localhost/<bundle id>` (`iconSrc` in src/lib/clipboard.ts)
//! and gets a small PNG, or an empty 404 when the app is not installed: the
//! interface then keeps its tile with the app's initial.
//!
//! Icons are kept in memory only, for the life of the process. Writing them
//! to disk would leave the list of the apps someone copies from in clear,
//! next to the encrypted history. Locked, the answer is 403, like the
//! pictures: nothing about the history is served while locked.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use tauri::http::{Request, Response, StatusCode, header};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::lock::Lock;

/// The scheme, to register with Tauri (same name in src/lib/clipboard.ts).
pub const SCHEME: &str = "abajoue-icon";

/// A bundle id is a reverse domain name, which stays well under this.
const MAX_BUNDLE_ID_LEN: usize = 255;

/// How long the webview may keep an icon without asking again.
const CACHE_CONTROL: &str = "private, max-age=3600";

type Png = Arc<[u8]>;

/// One app's slot in the cache: filled once, with its icon or with `None`
/// when the app has none to give.
type Slot = Arc<OnceLock<Option<Png>>>;

/// What was drawn so far, by bundle id, "not found" included: asking macOS
/// again would not give another answer. Managed by Tauri. It only grows with
/// the apps the history was copied from (a few dozen), and a PNG of 64 px is
/// a few KB.
#[derive(Default)]
pub struct IconCache {
    slots: Mutex<HashMap<String, Slot>>,
}

impl IconCache {
    /// The icon of `bundle_id`, drawn by `render` the first time only.
    fn get(&self, bundle_id: &str, render: impl FnOnce() -> Option<Vec<u8>>) -> Option<Png> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            match slots.get(bundle_id) {
                Some(slot) => Arc::clone(slot),
                None => {
                    let slot = Slot::default();
                    slots.insert(bundle_id.to_owned(), Arc::clone(&slot));
                    slot
                }
            }
        };
        // Outside the lock of the map, so that a slow first drawing holds up
        // the other requests for this app only, and they wait for that one
        // drawing instead of each making their own (a list shows the same
        // app on many rows).
        slot.get_or_init(|| render().map(Png::from)).clone()
    }
}

/// Tauri's handler: the drawing goes to a thread of its own, so the main one
/// (which delivers the request) is not held up by it.
pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let path = request.uri().path().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        responder.respond(serve(
            &path,
            &app.state::<Lock>(),
            &app.state::<IconCache>(),
            appkit::render,
        ));
    });
}

/// What to answer for `path` (`/<bundle id>`). `render` draws the PNG of an
/// icon, or says there is none.
fn serve(
    path: &str,
    lock: &Lock,
    cache: &IconCache,
    render: impl FnOnce(&str) -> Option<Vec<u8>>,
) -> Response<Vec<u8>> {
    let respond = |status: StatusCode, body: Vec<u8>| {
        // Only an icon may be kept: a refusal or a missing app must not
        // stick in the webview (the history may be unlocked a moment later).
        let cache_control = if status == StatusCode::OK {
            CACHE_CONTROL
        } else {
            "no-store"
        };
        Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, cache_control)
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(body)
            .expect("a response made of constants is valid")
    };

    if lock.is_locked() {
        return respond(StatusCode::FORBIDDEN, Vec::new());
    }
    let Some(bundle_id) = bundle_id_of(path) else {
        return respond(StatusCode::BAD_REQUEST, Vec::new());
    };
    match cache.get(bundle_id, || render(bundle_id)) {
        Some(png) => respond(StatusCode::OK, png.to_vec()),
        None => respond(StatusCode::NOT_FOUND, Vec::new()),
    }
}

/// The bundle id in a request path (`/<bundle id>`), if it is one.
///
/// The path is taken as it comes: a valid id has nothing a browser would
/// percent-encode (`convertFileSrc` leaves letters, digits, `.`, `-` and `_`
/// alone), so there is nothing to decode, and a `%` is refused like any other
/// character an id cannot hold.
fn bundle_id_of(path: &str) -> Option<&str> {
    path.strip_prefix('/').filter(|id| is_bundle_id(id))
}

/// Letters, digits, `.`, `-` and `_`, 255 bytes at most. Stricter than the
/// apps need on purpose: the id goes to AppKit, and a path-like or odd value
/// has no business there.
fn is_bundle_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_BUNDLE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(target_os = "macos")]
mod appkit {
    //! Draws the icon of an app into a PNG.
    //!
    //! `NSWorkspace` is thread-safe, and the drawing goes to a bitmap this
    //! code owns, through the graphics context of the calling thread (each
    //! thread has its own): nothing here needs the main thread, which is why
    //! a thread of the pool may do it (so does the test, which runs on a
    //! thread of the harness).

    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSColorSpace,
        NSCompositingOperation, NSGraphicsContext, NSImage, NSImageInterpolation,
        NSRectFillUsingOperation, NSWorkspace,
    };
    use objc2_foundation::{NSDictionary, NSInteger, NSPoint, NSRect, NSSize, NSString};

    /// Side of the PNG, in pixels. The tile is 29 pt, which is 58 px on a
    /// Retina screen: the browser scales this down, never up.
    const SIDE: NSInteger = 64;

    /// The icon of the app with this bundle id, as a PNG with its alpha
    /// channel, or `None` if no app has it (not installed, or uninstalled
    /// since) or the drawing failed.
    pub fn render(bundle_id: &str) -> Option<Vec<u8>> {
        // The threads of the pool have no autorelease pool of their own, and
        // they live as long as the app.
        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let url =
                workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
            let path = url.path()?;
            let icon = workspace.iconForFile(&path);
            draw_png(&icon)
        })
    }

    /// `icon` scaled to `SIDE` x `SIDE` pixels, on a transparent background.
    /// An icon holds several sizes: drawing it this small makes AppKit pick
    /// the closest one rather than shrink the biggest.
    fn draw_png(icon: &NSImage) -> Option<Vec<u8>> {
        // SAFETY: null `planes` asks AppKit to allocate the pixels itself; 8
        // bits, 4 samples and an alpha channel in one plane is a layout a
        // bitmap graphics context accepts; and a `bytesPerRow` and
        // `bitsPerPixel` of 0 mean "work it out".
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                SIDE,
                SIDE,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                0,
                0,
            )
        }?;
        // Blank still, so nothing is converted: the icon is drawn in sRGB
        // from here, which is what a web page assumes of a picture.
        let bitmap =
            bitmap.bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace())?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;

        let target = NSRect::new(NSPoint::ZERO, NSSize::new(SIDE as f64, SIDE as f64));
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        context.setImageInterpolation(NSImageInterpolation::High);
        // Transparent to begin with, whatever AppKit leaves in a new buffer:
        // the corners of an icon are the background.
        NSRectFillUsingOperation(target, NSCompositingOperation::Clear);
        icon.drawInRect_fromRect_operation_fraction(
            target,
            // The whole image.
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
        );
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();

        let properties = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: an empty dictionary is a valid `properties` argument.
        let png = unsafe {
            bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        }?;
        Some(png.to_vec())
    }
}

#[cfg(not(target_os = "macos"))]
mod appkit {
    /// Only macOS can draw an app's icon: the interface keeps its tiles.
    pub fn render(_bundle_id: &str) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use zeroize::Zeroizing;

    use super::*;
    use crate::clipboard::KeyRing;
    use crate::lock::{LockAfter, Stamp};

    fn lock(unlocked: bool) -> Lock {
        let keys = KeyRing::default();
        let lock = Lock::new(LockAfter::Min10, keys.clone());
        if unlocked {
            keys.set(Zeroizing::new([7; 32]));
            lock.unlock(Stamp::now());
        }
        lock
    }

    fn header_of(response: &Response<Vec<u8>>, name: header::HeaderName) -> &str {
        response.headers().get(name).unwrap().to_str().unwrap()
    }

    #[test]
    fn a_bundle_id_is_ascii_letters_digits_dots_dashes_and_underscores() {
        for id in [
            "com.apple.finder",
            "company.thebrowser.Browser",
            "com.todesktop.230313mzl4w4u92",
            "org.my-app_2.Beta",
            "x",
            &"a".repeat(MAX_BUNDLE_ID_LEN),
        ] {
            assert!(is_bundle_id(id), "{id:?}");
        }
        for id in [
            "",
            "com apple",
            "com.apple/finder",
            "../finder",
            "com.apple.finder\n",
            "com.apple.\u{e9}",
            "com.apple.\u{fb}",
            "%2e%2e",
            "a:b",
            "a\0b",
            &"a".repeat(MAX_BUNDLE_ID_LEN + 1),
        ] {
            assert!(!is_bundle_id(id), "{id:?}");
        }
    }

    #[test]
    fn the_bundle_id_is_what_follows_the_one_slash_of_the_path() {
        assert_eq!(bundle_id_of("/com.apple.finder"), Some("com.apple.finder"));
        for path in [
            "",
            "/",
            "com.apple.finder",
            "//com.apple.finder",
            "/com.apple.finder/",
            "/com.apple/finder",
            "/com.apple.%66inder",
            "/ com.apple.finder",
        ] {
            assert_eq!(bundle_id_of(path), None, "{path:?}");
        }
    }

    #[test]
    fn an_icon_is_served_as_a_png_that_may_be_kept_for_a_while() {
        let response = serve(
            "/com.apple.finder",
            &lock(true),
            &IconCache::default(),
            |id| {
                assert_eq!(id, "com.apple.finder");
                Some(b"\x89PNG the icon".to_vec())
            },
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body(), b"\x89PNG the icon");
        assert_eq!(header_of(&response, header::CONTENT_TYPE), "image/png");
        assert_eq!(
            header_of(&response, header::X_CONTENT_TYPE_OPTIONS),
            "nosniff"
        );
        assert_eq!(
            header_of(&response, header::CACHE_CONTROL),
            "private, max-age=3600"
        );
    }

    #[test]
    fn a_locked_history_serves_nothing_and_draws_nothing() {
        let response = serve(
            "/com.apple.finder",
            &lock(false),
            &IconCache::default(),
            |_| panic!("nothing is drawn while locked"),
        );

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.body().is_empty());
        assert_eq!(header_of(&response, header::CACHE_CONTROL), "no-store");
    }

    #[test]
    fn what_is_not_a_bundle_id_is_refused_without_drawing_anything() {
        let lock = lock(true);
        let cache = IconCache::default();
        for path in ["", "/", "/a/b", "/a b", "/%2e%2e", "/com.apple.\u{e9}"] {
            let response = serve(path, &lock, &cache, |_| panic!("{path:?} reached AppKit"));
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path:?}");
            assert!(response.body().is_empty(), "{path:?}");
            assert_eq!(header_of(&response, header::CACHE_CONTROL), "no-store");
        }
    }

    #[test]
    fn an_app_without_an_icon_is_not_found_and_never_cached_by_the_webview() {
        let response = serve(
            "/com.example.gone",
            &lock(true),
            &IconCache::default(),
            |_| None,
        );

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(response.body().is_empty());
        assert_eq!(header_of(&response, header::CACHE_CONTROL), "no-store");
    }

    #[test]
    fn each_app_is_drawn_once_and_so_is_its_absence() {
        let lock = lock(true);
        let cache = IconCache::default();
        let drawn = AtomicUsize::new(0);
        let render = |id: &str| {
            drawn.fetch_add(1, Ordering::SeqCst);
            (id == "com.apple.finder").then(|| b"png".to_vec())
        };

        for _ in 0..3 {
            let found = serve("/com.apple.finder", &lock, &cache, render);
            assert_eq!(found.status(), StatusCode::OK);
            let missing = serve("/com.example.gone", &lock, &cache, render);
            assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        }

        assert_eq!(drawn.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn requests_for_one_app_that_arrive_together_share_one_drawing() {
        let cache = IconCache::default();
        let drawn = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let png = cache.get("com.apple.finder", || {
                        drawn.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        Some(b"png".to_vec())
                    });
                    assert_eq!(png.as_deref(), Some(&b"png"[..]));
                });
            }
        });

        assert_eq!(drawn.load(Ordering::SeqCst), 1);
    }

    /// These need AppKit to draw, which wants the session of a logged-in
    /// user: run them with `cargo test -- --ignored`. They read icons only,
    /// and leave the clipboard alone.
    #[cfg(target_os = "macos")]
    mod appkit {
        use objc2_app_kit::NSBitmapImageRep;
        use objc2_foundation::NSData;

        use super::super::appkit::render;

        #[test]
        #[ignore = "needs a logged-in macOS session: cargo test -- --ignored"]
        fn the_icon_of_an_installed_app_is_a_64_pixel_png_with_transparent_corners() {
            // A thread of the test harness, not the main one, like the pool's.
            let png = render("com.apple.finder").expect("Finder is always installed");

            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png))
                .expect("AppKit reads its own PNG back");
            assert_eq!((rep.pixelsWide(), rep.pixelsHigh()), (64, 64));
            assert!(rep.hasAlpha());
            // The icon has rounded corners: the one at the top left shows nothing.
            let corner = rep.colorAtX_y(0, 0).expect("the pixel is in the picture");
            assert_eq!(corner.alphaComponent(), 0.0);
            // ... and the middle of it, something.
            let middle = rep.colorAtX_y(32, 32).expect("the pixel is in the picture");
            assert_eq!(middle.alphaComponent(), 1.0);
        }

        #[test]
        #[ignore = "needs a logged-in macOS session: cargo test -- --ignored"]
        fn several_icons_can_be_drawn_at_the_same_time() {
            // A list of rows asks for the icons of its apps all at once, each
            // request on its own thread of the pool.
            let ids = [
                "com.apple.finder",
                "com.apple.Safari",
                "com.apple.Notes",
                "com.apple.Terminal",
                "com.apple.systempreferences",
            ];
            std::thread::scope(|scope| {
                for id in ids.into_iter().cycle().take(15) {
                    scope.spawn(move || {
                        let png = render(id).unwrap_or_else(|| panic!("{id} has an icon"));
                        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{id}");
                    });
                }
            });
        }

        #[test]
        #[ignore = "needs a logged-in macOS session: cargo test -- --ignored"]
        fn an_app_nobody_installed_has_no_icon() {
            assert_eq!(render("com.example.abajoue-not-installed"), None);
        }
    }
}
