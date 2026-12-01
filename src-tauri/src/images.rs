//! Serves the pictures of the history to the webview, from memory.
//!
//! The PNG files on disk are encrypted: the webview cannot read them, and
//! nothing is ever written back in clear. It asks for
//! `abajoue-image://localhost/<id>` (`imageSrc` in src/lib/clipboard.ts),
//! and each request decrypts the picture, for as long as the history is
//! unlocked. Locked, the answer is 403.

use tauri::http::{Request, Response, StatusCode, header};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::clipboard::{History, HistoryError};
use crate::lock::Lock;

/// The scheme, to register with Tauri (same name in src/lib/clipboard.ts).
pub const SCHEME: &str = "abajoue-image";

/// Tauri's handler: the decryption goes to a thread of its own, so the main
/// one (which delivers the request) is not held up by a big picture.
pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let path = request.uri().path().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        responder.respond(serve(&path, &app.state::<Lock>(), &app.state::<History>()));
    });
}

/// What to answer for `path` (`/<id>`). Never cached: a picture must not
/// outlive the unlock in the webview's cache.
fn serve(path: &str, lock: &Lock, history: &History) -> Response<Vec<u8>> {
    let respond = |status: StatusCode, body: Vec<u8>| {
        Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(body)
            .expect("a response made of constants is valid")
    };

    if lock.is_locked() {
        return respond(StatusCode::FORBIDDEN, Vec::new());
    }
    let Ok(id) = path.trim_start_matches('/').parse::<i64>() else {
        return respond(StatusCode::BAD_REQUEST, Vec::new());
    };
    match history.image(id) {
        Ok(Some(mut png)) => respond(StatusCode::OK, std::mem::take(&mut *png)),
        Ok(None) => respond(StatusCode::NOT_FOUND, Vec::new()),
        // Locked between the two checks.
        Err(HistoryError::Locked) => respond(StatusCode::FORBIDDEN, Vec::new()),
        Err(err) => {
            log::warn!("could not serve the picture of entry #{id}: {err}");
            respond(StatusCode::INTERNAL_SERVER_ERROR, Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::clipboard::{Capture, Captured};
    use crate::enclave::soft::Soft;
    use crate::lock::LockAfter;
    use crate::testing::TempDir;

    fn picture(png: &[u8]) -> Capture {
        Capture {
            content: Captured::Image {
                png: png.to_vec(),
                width: 1,
                height: 1,
            },
            source_app: None,
            source_bundle_id: None,
        }
    }

    /// A history with one picture in it (id 1), and its lock, unlocked unless
    /// the test locks it.
    fn open(name: &str) -> (TempDir, History, Lock) {
        let dir = TempDir::new(name);
        let history = History::open(&dir.0, Arc::new(Soft::new())).unwrap();
        history.unlock("test").unwrap();
        history.record(picture(b"\x89PNG the picture")).unwrap();
        let lock = Lock::new(LockAfter::Min10, history.keyring());
        lock.unlock(crate::lock::Stamp::now());
        (dir, history, lock)
    }

    fn never_cached(response: &Response<Vec<u8>>) -> bool {
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.as_bytes())
            == Some(b"no-store")
    }

    #[test]
    fn an_unlocked_history_serves_the_decrypted_picture_and_never_lets_it_be_cached() {
        let (_dir, history, lock) = open("images-ok");

        let response = serve("/1", &lock, &history);

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body(), b"\x89PNG the picture");
        assert!(never_cached(&response));
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
    }

    #[test]
    fn a_locked_history_serves_nothing() {
        let (_dir, history, lock) = open("images-locked");
        lock.lock_now();

        let response = serve("/1", &lock, &history);

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.body().is_empty());
        assert!(never_cached(&response));
    }

    #[test]
    fn a_history_that_locked_a_moment_ago_serves_nothing_either() {
        // The lock still says open, the key is gone (the two are cleared
        // together, but a request can land in between).
        let (_dir, history, lock) = open("images-race");
        history.keyring().clear();

        let response = serve("/1", &lock, &history);

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.body().is_empty());
    }

    #[test]
    fn what_is_not_a_picture_is_not_found_or_refused_and_never_cached() {
        let (_dir, history, lock) = open("images-missing");
        history
            .record(Capture {
                content: Captured::Text("words".into()),
                source_app: None,
                source_bundle_id: None,
            })
            .unwrap();

        for (path, status) in [
            ("/99", StatusCode::NOT_FOUND),
            // A text has no picture.
            ("/2", StatusCode::NOT_FOUND),
            ("/", StatusCode::BAD_REQUEST),
            ("/not-an-id", StatusCode::BAD_REQUEST),
            ("/1/../2", StatusCode::BAD_REQUEST),
            ("", StatusCode::BAD_REQUEST),
        ] {
            let response = serve(path, &lock, &history);
            assert_eq!(response.status(), status, "{path:?}");
            assert!(response.body().is_empty(), "{path:?}");
            assert!(never_cached(&response), "{path:?}");
        }
    }
}
