//! Touch ID lock: the history only opens after the user authenticates with
//! Touch ID (or, as macOS offers when it fails, the Mac password). Capture
//! keeps running while locked.
//!
//! The lock is not a flag in front of readable data: what is on disk is
//! encrypted, and its key lives in the Secure Enclave, which only gives it up
//! after the authentication. Unlocking is that operation (see
//! `History::unlock`); locking is forgetting the key it returned, which
//! [`Lock`] does through the shared [`KeyRing`] each time it locks, whatever
//! the reason.
//!
//! Rust is the source of truth: while locked, the commands that expose the
//! history or the settings fail with [`LOCKED_ERROR`], and the watcher does
//! not send captured content to the webview. The frontend only mirrors the
//! state, through [`CHANGED_EVENT`] and the `locked` flag of the popup's
//! `Shown` event.
//!
//! State machine (see [`Lock`]):
//! - at launch the history is locked;
//! - a successful authentication opens it, and the clock starts then (it does
//!   not slide with use);
//! - it locks again when the popup opens after the delay ran out (a popup that
//!   is already open is never yanked), when the popup is hidden under
//!   "every opening", when a watchdog sees the delay ran out while the popup is
//!   hidden, and at once when the screen locks, the Mac or its screens sleep,
//!   or the session goes away.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::{Serialize, Serializer};
use tauri::{AppHandle, Emitter, Manager};

use crate::clipboard::{self, History, HistoryError, KeyRing};
use crate::enclave::{EnclaveError, la_error};
use crate::popup;

/// Sent to the frontend whenever the history locks or unlocks. The payload is
/// a [`Status`].
pub const CHANGED_EVENT: &str = "lock:changed";

/// What the commands return while the history is locked. The frontend tells
/// it apart by this exact text (`LOCKED_ERROR` in src/lib/types.ts).
pub const LOCKED_ERROR: &str = "locked";

/// What `unlock` returns when the Secure Enclave key cannot be used any more:
/// the frontend then offers to start over (`KEY_LOST_ERROR` in src/lib/types.ts).
pub const KEY_LOST_ERROR: &str = "key-lost";

/// Shown by macOS after the app name: « Abajoue » essaie de déverrouiller
/// l'historique du presse-papier. Keep it a verb phrase starting with a consonant.
const REASON: &str = "déverrouiller l'historique du presse-papier";

/// A prompt that just closed can still be followed by the popup losing the
/// focus (the system window handing it back): that blur must not hide it.
const PROMPT_GRACE: Duration = Duration::from_millis(400);

/// How often the watchdog looks for an expired delay while the popup is hidden.
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(15);

/// When the history locks by itself, chosen in the settings. There is no
/// "never": nothing on disk can be read without Touch ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockAfter {
    /// Asks every time the popup opens.
    Always,
    /// Stays open this many minutes after an authentication.
    Min5,
    Min10,
    Min15,
}

impl LockAfter {
    /// What the settings offer, in the order they are shown.
    pub const CHOICES: [Self; 4] = [Self::Always, Self::Min5, Self::Min10, Self::Min15];
    pub const DEFAULT: Self = Self::Min10;

    /// How the choice is stored in the database and sent to the frontend.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Min5 => "5min",
            Self::Min10 => "10min",
            Self::Min15 => "15min",
        }
    }

    /// Only the offered choices parse: the "off" of the versions that had one
    /// reads as the default.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::CHOICES.into_iter().find(|choice| choice.key() == key)
    }

    /// How long an authentication keeps the history open, for the timed choices.
    fn window(self) -> Option<Duration> {
        let minutes = match self {
            Self::Always => return None,
            Self::Min5 => 5,
            Self::Min10 => 10,
            Self::Min15 => 15,
        };
        Some(Duration::from_secs(minutes * 60))
    }

    /// Whether an authentication made `elapsed` ago still keeps the history open.
    fn still_open(self, elapsed: Duration) -> bool {
        self.window().is_some_and(|window| elapsed < window)
    }
}

impl Serialize for LockAfter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

/// A moment, read on two clocks. `Instant` is monotonic but stops during
/// sleep on macOS; the wall clock keeps going but can be set. The history
/// relocks on sleep anyway, so this only matters if that notification is
/// ever missed: then the longer of the two readings wins.
#[derive(Debug, Clone, Copy)]
pub struct Stamp {
    mono: Instant,
    wall: SystemTime,
}

impl Stamp {
    pub fn now() -> Self {
        Self {
            mono: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// Time elapsed since `earlier`. A wall clock set back reads as zero.
    fn since(self, earlier: Self) -> Duration {
        let mono = self.mono.saturating_duration_since(earlier.mono);
        let wall = self.wall.duration_since(earlier.wall).unwrap_or_default();
        mono.max(wall)
    }
}

/// What the frontend learns: the commands return it, and [`CHANGED_EVENT`]
/// carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Status {
    pub locked: bool,
}

/// Outcome of [`Lock::begin_auth`].
#[derive(Debug, PartialEq, Eq)]
enum Begin {
    /// The prompt may go ahead. Carries the lock generation it started in.
    Started(u64),
    /// Another prompt is already on screen: do not stack a second one.
    Busy,
    /// The history is open already.
    Unneeded,
}

struct Inner {
    policy: LockAfter,
    /// When the user last authenticated; `None` while locked.
    unlocked_at: Option<Stamp>,
    /// Where the history key is while unlocked: emptied at each lock.
    keys: KeyRing,
    /// A prompt is on screen.
    authenticating: bool,
    /// When the last prompt closed.
    prompt_closed: Option<Instant>,
    /// Bumped by every lock. An unlock only counts if no lock happened since
    /// its prompt went up: a Touch ID answer that arrives after the screen
    /// locked must not open the history again.
    generation: u64,
}

impl Inner {
    fn locked(&self) -> bool {
        self.unlocked_at.is_none()
    }

    /// Every way of locking goes through here: the key is forgotten with it.
    fn relock(&mut self) {
        self.unlocked_at = None;
        self.keys.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

/// The lock, managed by Tauri. The methods that can change the state return
/// `Some(locked)` when it did, so the caller sends [`CHANGED_EVENT`].
pub struct Lock {
    inner: Mutex<Inner>,
}

impl Lock {
    /// Starts locked, as at launch. `keys` is where the history keeps its key
    /// (`History::keyring`).
    pub fn new(policy: LockAfter, keys: KeyRing) -> Self {
        Self {
            inner: Mutex::new(Inner {
                policy,
                unlocked_at: None,
                keys,
                authenticating: false,
                prompt_closed: None,
                generation: 0,
            }),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, update: impl FnOnce(&mut Inner)) -> Option<bool> {
        let mut inner = self.inner();
        let before = inner.locked();
        update(&mut inner);
        let after = inner.locked();
        (before != after).then_some(after)
    }

    pub fn is_locked(&self) -> bool {
        self.inner().locked()
    }

    /// For the commands that give access to the history or the settings.
    pub fn require_unlocked(&self) -> Result<(), String> {
        if self.is_locked() {
            Err(LOCKED_ERROR.to_owned())
        } else {
            Ok(())
        }
    }

    /// Applies a new choice from the settings, at the next check.
    pub fn set_policy(&self, policy: LockAfter) {
        self.inner().policy = policy;
    }

    /// Locks if the delay ran out. Checked when the popup opens (never while
    /// it is open) and by the watchdog while it is hidden.
    pub fn check_expiry(&self, now: Stamp) -> Option<bool> {
        self.change(|inner| {
            if let Some(at) = inner.unlocked_at
                && !inner.policy.still_open(now.since(at))
            {
                inner.relock();
            }
        })
    }

    pub fn lock_now(&self) -> Option<bool> {
        self.change(Inner::relock)
    }

    /// Under "every opening", closing the popup closes the history too.
    pub fn popup_hidden(&self) -> Option<bool> {
        self.change(|inner| {
            if inner.policy == LockAfter::Always {
                inner.relock();
            }
        })
    }

    /// A successful authentication: the delay counts from `now`. Only if the
    /// history key really is in memory (an unlocked state without the key
    /// would be a lie), and only if nothing locked the history since the
    /// prompt of `generation` went up: then the key that just arrived is
    /// dropped instead.
    fn unlock_from(&self, now: Stamp, generation: u64) -> Option<bool> {
        self.change(|inner| {
            if inner.generation != generation {
                inner.relock();
            } else if inner.keys.is_open() {
                inner.unlocked_at = Some(now);
            }
        })
    }

    /// The current lock generation, for tests (the guard is released before
    /// the value is used).
    #[cfg(test)]
    fn generation(&self) -> u64 {
        self.inner().generation
    }

    /// [`Self::unlock_from`] with no lock in between, for tests.
    #[cfg(test)]
    pub(crate) fn unlock(&self, now: Stamp) -> Option<bool> {
        self.unlock_from(now, self.generation())
    }

    fn begin_auth(&self) -> Begin {
        let mut inner = self.inner();
        if !inner.locked() {
            Begin::Unneeded
        } else if inner.authenticating {
            Begin::Busy
        } else {
            inner.authenticating = true;
            Begin::Started(inner.generation)
        }
    }

    fn end_auth(&self, now: Instant) {
        let mut inner = self.inner();
        inner.authenticating = false;
        inner.prompt_closed = Some(now);
    }

    /// Whether a blur must not hide the popup: the system prompt is on top of
    /// it (or just left).
    fn prompt_is_up(&self, now: Instant) -> bool {
        let inner = self.inner();
        inner.authenticating
            || inner
                .prompt_closed
                .is_some_and(|closed| now.saturating_duration_since(closed) < PROMPT_GRACE)
    }
}

/// Why an unlock did not go through.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Closed by the user, or by the system (screen locked, app quitting):
    /// nothing to report.
    Cancelled,
    /// The Secure Enclave key cannot be used any more: starting over is the
    /// only way out.
    KeyLost,
    /// Shown under the unlock button. `code` is the LocalAuthentication error
    /// code (0 when it did not come from there), for the log.
    Failed { code: isize, message: String },
}

/// What the lock screen says for an `LAError` code the bridge returned.
fn authentication_failure(code: isize) -> Failure {
    let message = match code {
        la_error::USER_CANCEL | la_error::SYSTEM_CANCEL | la_error::APP_CANCEL => {
            return Failure::Cancelled;
        }
        la_error::AUTHENTICATION_FAILED => "L'authentification a échoué.",
        la_error::PASSCODE_NOT_SET => "Aucun mot de passe n'est défini sur ce Mac.",
        la_error::BIOMETRY_LOCKOUT => "Touch ID est verrouillé : utilise le mot de passe du Mac.",
        _ => "Impossible de vérifier ton identité pour l'instant.",
    };
    Failure::Failed {
        code,
        message: message.to_owned(),
    }
}

/// Why `History::unlock` failed, for the lock screen.
fn failure(err: &HistoryError) -> Failure {
    use HistoryError as Error;
    match err {
        Error::Enclave(EnclaveError::Authentication { code }) => authentication_failure(*code),
        Error::KeyLost | Error::Enclave(EnclaveError::KeyUnusable) => Failure::KeyLost,
        // Another unlock is already waiting for the user.
        Error::Busy => Failure::Cancelled,
        Error::Enclave(EnclaveError::Unavailable) => Failure::Failed {
            code: 0,
            message: "Ce Mac n'a pas de Secure Enclave : l'historique ne peut pas être protégé."
                .to_owned(),
        },
        // Nothing about the history in what is shown or logged: only the kind
        // of failure (a database, a disk, the encryption).
        _ => Failure::Failed {
            code: 0,
            message: "L'historique n'a pas pu être ouvert.".to_owned(),
        },
    }
}

/// Asks the Secure Enclave for the history (the Touch ID prompt), and marks
/// the lock open once the history key is in memory. Blocks until the user
/// answered. Returns the change of state, if there was one.
/// `generation` is the lock generation the prompt started in (see
/// [`Lock::begin_auth`]).
fn open_history(
    lock: &Lock,
    history: &History,
    now: Stamp,
    generation: u64,
) -> Result<Option<bool>, Failure> {
    history.unlock(REASON).map_err(|err| failure(&err))?;
    Ok(lock.unlock_from(now, generation))
}

/// Starts the history over with a new key, once the old one is known to be
/// unusable: everything in it is lost, so this is only for that case. Returns
/// how many entries went.
fn start_over(lock: &Lock, history: &History) -> Result<usize, String> {
    if !lock.is_locked() || !history.key_lost() {
        return Err("L'historique n'a pas besoin d'être réinitialisé.".to_owned());
    }
    history
        .reset()
        .map_err(|err| format!("Impossible de repartir de zéro : {err}"))
}

/// Loads the setting, manages the [`Lock`] (locked) and starts watching the
/// system. Call once from `setup`, after `History` is managed and before the
/// watcher starts.
pub fn setup(app: &AppHandle) -> std::io::Result<()> {
    let history = app.state::<History>();
    let policy = history.lock_after().unwrap_or_else(|err| {
        // Fail closed: an unreadable setting must not make the lock lax.
        log::error!("could not read the lock setting: {err}");
        LockAfter::DEFAULT
    });
    app.manage(Lock::new(policy, history.keyring()));
    log::info!("history lock: {}, locked at launch", policy.key());

    #[cfg(target_os = "macos")]
    {
        let handle = app.clone();
        system::observe(move |reason| relock(&handle, reason));
    }
    spawn_watchdog(app.clone())
}

fn announce(app: &AppHandle, change: Option<bool>) {
    if let Some(locked) = change
        && let Err(err) = app.emit(CHANGED_EVENT, Status { locked })
    {
        log::error!("could not send {CHANGED_EVENT}: {err}");
    }
}

/// Locks now (and forgets the history key). The popup is left as it is.
pub fn lock_now(app: &AppHandle, reason: &str) -> Status {
    let lock = app.state::<Lock>();
    let change = lock.lock_now();
    if change.is_some() {
        log::info!("locked ({reason})");
    }
    announce(app, change);
    Status {
        locked: lock.is_locked(),
    }
}

/// Locks and hides the popup: the screen locked, the Mac went to sleep...
fn relock(app: &AppHandle, reason: &str) {
    lock_now(app, reason);
    popup::dismiss(app);
}

pub fn status(app: &AppHandle) -> Status {
    Status {
        locked: app.state::<Lock>().is_locked(),
    }
}

/// The popup is opening: locks first if the delay ran out. Returns whether
/// the history is locked.
pub fn on_open(app: &AppHandle) -> bool {
    let lock = app.state::<Lock>();
    let change = lock.check_expiry(Stamp::now());
    if change.is_some() {
        log::info!("locked (delay ran out)");
    }
    announce(app, change);
    lock.is_locked()
}

/// The popup was hidden.
pub fn on_popup_hidden(app: &AppHandle) {
    let change = app.state::<Lock>().popup_hidden();
    if change.is_some() {
        log::info!("locked (popup closed)");
    }
    announce(app, change);
}

/// Whether losing the focus must keep the popup open: the Touch ID prompt is
/// a system window, and it takes the focus when it appears.
pub fn prompt_is_up(app: &AppHandle) -> bool {
    app.state::<Lock>().prompt_is_up(Instant::now())
}

/// Applies a lock choice saved from the settings.
pub fn apply_policy(app: &AppHandle, policy: LockAfter) {
    app.state::<Lock>().set_policy(policy);
}

/// Relocks a history left open in a hidden popup once its delay ran out, so
/// that no entry stays in the webview. A popup that is open is left alone.
fn spawn_watchdog(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("lock-watchdog".into())
        .spawn(move || {
            loop {
                std::thread::sleep(WATCHDOG_INTERVAL);
                if popup::is_visible(&app) {
                    continue;
                }
                let change = app.state::<Lock>().check_expiry(Stamp::now());
                if change.is_some() {
                    log::info!("locked (delay ran out while hidden)");
                }
                announce(&app, change);
            }
        })?;
    Ok(())
}

/// Closes the prompt's books however the authentication ends (also if the
/// future is dropped), then gives the keyboard back to the popup.
struct Prompt(AppHandle);

impl Drop for Prompt {
    fn drop(&mut self) {
        self.0.state::<Lock>().end_auth(Instant::now());
        popup::refocus(&self.0);
    }
}

/// Asks for Touch ID (or the password) and opens the history. Returns the
/// state afterwards: still locked if the user cancelled, or if a prompt was
/// already up. `Err` carries a message for the lock screen, or
/// [`KEY_LOST_ERROR`].
pub async fn unlock(app: &AppHandle) -> Result<Status, String> {
    let lock = app.state::<Lock>();
    let generation = match lock.begin_auth() {
        Begin::Unneeded => return Ok(Status { locked: false }),
        Begin::Busy => return Ok(Status { locked: true }),
        Begin::Started(generation) => generation,
    };
    let _prompt = Prompt(app.clone());

    // The prompt blocks until the user answers: a thread of its own, never
    // the main one (the system prompt needs it free).
    let handle = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        open_history(
            &handle.state::<Lock>(),
            &handle.state::<History>(),
            Stamp::now(),
            generation,
        )
    })
    .await;

    match outcome {
        Ok(Ok(change)) => {
            announce(app, change);
            if lock.is_locked() {
                // The history locked again before the answer came back.
                log::info!("unlock cancelled: locked again meanwhile");
                return Ok(Status { locked: true });
            }
            log::info!("unlocked");
            Ok(Status { locked: false })
        }
        Ok(Err(Failure::Cancelled)) => {
            log::info!("authentication cancelled");
            Ok(Status { locked: true })
        }
        Ok(Err(Failure::KeyLost)) => {
            log::error!("the Secure Enclave key of the history cannot be used any more");
            Err(KEY_LOST_ERROR.to_owned())
        }
        Ok(Err(Failure::Failed { code, message })) => {
            // Only the error code: nothing about the history goes to the logs.
            log::warn!("unlock failed (code {code})");
            Err(message)
        }
        Err(err) => {
            log::error!("the unlock did not run: {err}");
            Err("Impossible de vérifier ton identité pour l'instant.".to_owned())
        }
    }
}

/// Starts the history over with a new Secure Enclave key (the old one cannot
/// be used any more, so its content is gone). Only possible once an unlock
/// found the key unusable.
pub fn reset(app: &AppHandle) -> Result<Status, String> {
    let removed = start_over(&app.state::<Lock>(), &app.state::<History>())?;
    log::warn!("history started over with a new key, {removed} entries removed");
    clipboard::notify_changed(app);
    Ok(status(app))
}

#[cfg(target_os = "macos")]
mod system {
    //! The moments the history locks at once: the screen locks, the Mac or
    //! its screens go to sleep, the user session goes away.
    //!
    //! One Objective-C observer receives all four. It is built on selectors,
    //! not on blocks, because the screen lock arrives on the distributed
    //! center, and AppKit holds that center's delivery back while the app is
    //! inactive, which a menu bar app nearly always is. Only the selector
    //! variant can ask for `DeliverImmediately`.

    use objc2::rc::Retained;
    use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceScreensDidSleepNotification,
        NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
        NSNotificationSuspensionBehavior, NSObject, NSObjectProtocol, NSString,
    };

    /// Receives the reason the history must lock.
    type Handler = Box<dyn Fn(&'static str) + Send + Sync>;

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class does
        // not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "AbajoueSystemObserver"]
        #[ivars = Handler]
        struct SystemObserver;

        unsafe impl NSObjectProtocol for SystemObserver {}

        impl SystemObserver {
            #[unsafe(method(screenIsLocked:))]
            fn screen_is_locked(&self, _notification: &NSNotification) {
                (self.ivars())("screen locked");
            }

            #[unsafe(method(macWillSleep:))]
            fn mac_will_sleep(&self, _notification: &NSNotification) {
                (self.ivars())("Mac sleeping");
            }

            #[unsafe(method(screensDidSleep:))]
            fn screens_did_sleep(&self, _notification: &NSNotification) {
                (self.ivars())("screens sleeping");
            }

            #[unsafe(method(sessionDidResignActive:))]
            fn session_did_resign_active(&self, _notification: &NSNotification) {
                (self.ivars())("session inactive");
            }
        }
    );

    impl SystemObserver {
        fn new(handler: Handler) -> Retained<Self> {
            let this = Self::alloc().set_ivars(handler);
            // SAFETY: `init` of NSObject, on an object whose ivars are set.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Calls `on_event` with the reason, on the thread that posts (the main
    /// one, in practice). The observer lives as long as the app.
    pub fn observe(on_event: impl Fn(&'static str) + Send + Sync + 'static) {
        let observer = SystemObserver::new(Box::new(on_event));
        watch_workspace(
            &NSWorkspace::sharedWorkspace().notificationCenter(),
            &observer,
        );
        watch_screen_lock(&NSDistributedNotificationCenter::defaultCenter(), &observer);
        // The centers do not retain selector-based observers.
        std::mem::forget(observer);
    }

    /// Sleep and session notifications, posted on the workspace's own center.
    fn watch_workspace(center: &NSNotificationCenter, observer: &SystemObserver) {
        // SAFETY: the selectors exist on the observer, with the one
        // `NSNotification` argument the center passes; the names are the
        // framework's constants.
        unsafe {
            center.addObserver_selector_name_object(
                observer,
                sel!(macWillSleep:),
                Some(NSWorkspaceWillSleepNotification),
                None,
            );
            center.addObserver_selector_name_object(
                observer,
                sel!(screensDidSleep:),
                Some(NSWorkspaceScreensDidSleepNotification),
                None,
            );
            center.addObserver_selector_name_object(
                observer,
                sel!(sessionDidResignActive:),
                Some(NSWorkspaceSessionDidResignActiveNotification),
                None,
            );
        }
    }

    /// `com.apple.screenIsLocked`, posted by the login window process.
    fn watch_screen_lock(center: &NSDistributedNotificationCenter, observer: &SystemObserver) {
        // SAFETY: as above.
        unsafe {
            center.addObserver_selector_name_object_suspensionBehavior(
                observer,
                sel!(screenIsLocked:),
                Some(&NSString::from_str("com.apple.screenIsLocked")),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::{Arc, Mutex};

        use super::*;

        /// A private center, so nothing reaches the real system.
        #[test]
        fn workspace_notifications_reach_the_handler_with_their_reason() {
            let reasons = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&reasons);
            let observer = SystemObserver::new(Box::new(move |reason| {
                seen.lock().unwrap().push(reason);
            }));
            let center = NSNotificationCenter::new();
            watch_workspace(&center, &observer);

            // SAFETY: framework constants as names, no object.
            unsafe {
                center.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
                center.postNotificationName_object(NSWorkspaceScreensDidSleepNotification, None);
                center.postNotificationName_object(
                    NSWorkspaceSessionDidResignActiveNotification,
                    None,
                );
            }
            assert_eq!(
                *reasons.lock().unwrap(),
                ["Mac sleeping", "screens sleeping", "session inactive"]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use zeroize::Zeroizing;

    use super::*;
    use crate::clipboard::{Capture, Captured};
    use crate::enclave::soft::{Outcome, Soft};
    use crate::testing::TempDir;

    const MINUTE: Duration = Duration::from_secs(60);

    impl Stamp {
        /// Both clocks moved on by `elapsed`.
        fn plus(self, elapsed: Duration) -> Self {
            Self {
                mono: self.mono + elapsed,
                wall: self.wall + elapsed,
            }
        }

        /// The Mac slept for `elapsed`: only the wall clock moved.
        fn slept(self, elapsed: Duration) -> Self {
            Self {
                mono: self.mono,
                wall: self.wall + elapsed,
            }
        }
    }

    /// A lock that starts locked, and the place of its key.
    fn locked(policy: LockAfter) -> (Lock, KeyRing) {
        let keys = KeyRing::default();
        (Lock::new(policy, keys.clone()), keys)
    }

    /// Unlocked by an authentication at the returned moment, with a history
    /// key in memory as `History::unlock` would leave it.
    fn unlocked(policy: LockAfter) -> (Lock, KeyRing, Stamp) {
        let (lock, keys) = locked(policy);
        keys.set(Zeroizing::new([7; 32]));
        let at = Stamp::now();
        lock.unlock(at);
        (lock, keys, at)
    }

    #[test]
    fn choices_are_always_and_three_delays_with_ten_minutes_by_default() {
        let keys: Vec<_> = LockAfter::CHOICES.iter().map(|c| c.key()).collect();
        assert_eq!(keys, ["always", "5min", "10min", "15min"]);
        assert_eq!(LockAfter::DEFAULT, LockAfter::Min10);
        assert!(LockAfter::CHOICES.contains(&LockAfter::DEFAULT));
    }

    #[test]
    fn only_the_offered_choices_parse() {
        for choice in LockAfter::CHOICES {
            assert_eq!(LockAfter::from_key(choice.key()), Some(choice));
        }
        // "off" is not a choice any more: a stored one reads as the default.
        for key in [
            "", "OFF", "off", "1min", "20min", "10", "10 min", "never", "0",
        ] {
            assert_eq!(LockAfter::from_key(key), None, "{key:?}");
        }
    }

    #[test]
    fn serializes_as_its_key() {
        assert_eq!(serde_json::to_string(&LockAfter::Min5).unwrap(), "\"5min\"");
        assert_eq!(
            serde_json::to_string(&LockAfter::CHOICES).unwrap(),
            "[\"always\",\"5min\",\"10min\",\"15min\"]"
        );
    }

    #[test]
    fn a_delay_keeps_the_history_open_until_it_is_up() {
        assert!(LockAfter::Min10.still_open(Duration::ZERO));
        assert!(LockAfter::Min10.still_open(10 * MINUTE - Duration::from_millis(1)));
        assert!(!LockAfter::Min10.still_open(10 * MINUTE));
        assert!(LockAfter::Min5.still_open(4 * MINUTE));
        assert!(!LockAfter::Min5.still_open(5 * MINUTE));
        assert!(LockAfter::Min15.still_open(14 * MINUTE));
        assert!(!LockAfter::Min15.still_open(15 * MINUTE));
    }

    #[test]
    fn always_expires_at_once() {
        assert!(!LockAfter::Always.still_open(Duration::ZERO));
    }

    #[test]
    fn starts_locked_whatever_the_choice() {
        for policy in LockAfter::CHOICES {
            assert!(locked(policy).0.is_locked(), "{policy:?}");
        }
    }

    #[test]
    fn locked_commands_fail_with_the_locked_error() {
        let (lock, keys) = locked(LockAfter::Min10);
        assert_eq!(lock.require_unlocked(), Err(LOCKED_ERROR.to_owned()));
        keys.set(Zeroizing::new([7; 32]));
        lock.unlock(Stamp::now());
        assert_eq!(lock.require_unlocked(), Ok(()));
    }

    #[test]
    fn unlocking_reports_a_change_once() {
        let (lock, keys) = locked(LockAfter::Min10);
        keys.set(Zeroizing::new([7; 32]));
        assert_eq!(lock.unlock(Stamp::now()), Some(false));
        assert_eq!(lock.unlock(Stamp::now()), None);
        assert_eq!(lock.lock_now(), Some(true));
        assert_eq!(lock.lock_now(), None);
    }

    #[test]
    fn there_is_no_unlocked_state_without_the_key() {
        let (lock, keys) = locked(LockAfter::Min10);
        assert_eq!(lock.unlock(Stamp::now()), None);
        assert!(lock.is_locked());
        assert_eq!(lock.require_unlocked(), Err(LOCKED_ERROR.to_owned()));

        // The key is there, then goes (a lock that raced the unlock).
        keys.set(Zeroizing::new([7; 32]));
        keys.clear();
        assert_eq!(lock.unlock(Stamp::now()), None);
        assert!(lock.is_locked());
    }

    #[test]
    fn every_way_of_locking_forgets_the_key() {
        let key_is_gone = |keys: &KeyRing| !keys.is_open();

        let (lock, keys, _) = unlocked(LockAfter::Min10);
        assert!(keys.is_open());
        assert_eq!(lock.lock_now(), Some(true));
        assert!(key_is_gone(&keys));

        let (lock, keys, at) = unlocked(LockAfter::Min10);
        assert_eq!(lock.check_expiry(at.plus(10 * MINUTE)), Some(true));
        assert!(key_is_gone(&keys));

        let (lock, keys, _) = unlocked(LockAfter::Always);
        assert_eq!(lock.popup_hidden(), Some(true));
        assert!(key_is_gone(&keys));

        // Locking when already locked wipes too: nothing is ever left behind.
        let (lock, keys) = locked(LockAfter::Min10);
        keys.set(Zeroizing::new([7; 32]));
        assert_eq!(lock.lock_now(), None);
        assert!(key_is_gone(&keys));

        // While a delay is open, closing the popup keeps the key.
        let (lock, keys, _) = unlocked(LockAfter::Min10);
        assert_eq!(lock.popup_hidden(), None);
        assert!(keys.is_open());
    }

    #[test]
    fn the_delay_counts_from_the_authentication_not_from_use() {
        let (lock, _, at) = unlocked(LockAfter::Min10);
        // Opening the popup again and again does not restart the clock.
        assert_eq!(lock.check_expiry(at.plus(4 * MINUTE)), None);
        assert_eq!(lock.check_expiry(at.plus(9 * MINUTE)), None);
        assert!(!lock.is_locked());
        assert_eq!(lock.check_expiry(at.plus(10 * MINUTE)), Some(true));
        assert!(lock.is_locked());
    }

    #[test]
    fn a_new_authentication_restarts_the_clock() {
        let (lock, _, at) = unlocked(LockAfter::Min5);
        let again = at.plus(4 * MINUTE);
        lock.unlock(again);
        assert_eq!(lock.check_expiry(again.plus(4 * MINUTE)), None);
        assert_eq!(lock.check_expiry(again.plus(5 * MINUTE)), Some(true));
    }

    #[test]
    fn a_delay_that_ran_out_is_only_noticed_when_checked() {
        // An open popup is not yanked: nothing locks until a check happens.
        let (lock, _, _) = unlocked(LockAfter::Min5);
        assert!(!lock.is_locked());
        assert_eq!(lock.require_unlocked(), Ok(()));
    }

    #[test]
    fn sleep_time_counts_even_though_the_monotonic_clock_stops() {
        let (lock, _, at) = unlocked(LockAfter::Min10);
        assert_eq!(lock.check_expiry(at.slept(11 * MINUTE)), Some(true));
    }

    #[test]
    fn a_wall_clock_set_back_does_not_extend_the_delay() {
        let (lock, _, at) = unlocked(LockAfter::Min10);
        let back = Stamp {
            mono: at.mono + 11 * MINUTE,
            wall: at.wall - 3600 * MINUTE,
        };
        assert_eq!(lock.check_expiry(back), Some(true));
    }

    #[test]
    fn every_opening_locks_when_the_popup_opens_and_when_it_closes() {
        let (lock, keys, at) = unlocked(LockAfter::Always);
        assert_eq!(lock.popup_hidden(), Some(true));

        keys.set(Zeroizing::new([7; 32]));
        lock.unlock(at);
        assert_eq!(lock.check_expiry(at), Some(true));
    }

    #[test]
    fn closing_the_popup_keeps_a_delay_open() {
        let (lock, _, _) = unlocked(LockAfter::Min10);
        assert_eq!(lock.popup_hidden(), None);
        assert!(!lock.is_locked());
    }

    #[test]
    fn locking_now_beats_the_delay() {
        let (lock, _, _) = unlocked(LockAfter::Min15);
        assert_eq!(lock.lock_now(), Some(true));
        assert!(lock.is_locked());
    }

    #[test]
    fn changing_the_delay_applies_at_the_next_check() {
        let (lock, _, at) = unlocked(LockAfter::Min15);
        lock.set_policy(LockAfter::Min5);
        assert!(!lock.is_locked());
        assert_eq!(lock.check_expiry(at.plus(6 * MINUTE)), Some(true));
    }

    #[test]
    fn one_prompt_at_a_time() {
        let (lock, _) = locked(LockAfter::Min10);
        assert!(matches!(lock.begin_auth(), Begin::Started(_)));
        assert_eq!(lock.begin_auth(), Begin::Busy);
        lock.end_auth(Instant::now());
        assert!(matches!(lock.begin_auth(), Begin::Started(_)));
    }

    #[test]
    fn no_prompt_when_there_is_nothing_to_unlock() {
        let (lock, _, _) = unlocked(LockAfter::Min10);
        assert_eq!(lock.begin_auth(), Begin::Unneeded);
    }

    #[test]
    fn the_popup_survives_blur_while_the_prompt_is_up_and_a_moment_after() {
        let (lock, _) = locked(LockAfter::Min10);
        let now = Instant::now();
        assert!(!lock.prompt_is_up(now));

        assert!(matches!(lock.begin_auth(), Begin::Started(_)));
        assert!(lock.prompt_is_up(now + 10 * MINUTE));

        lock.end_auth(now);
        assert!(lock.prompt_is_up(now + PROMPT_GRACE / 2));
        assert!(!lock.prompt_is_up(now + PROMPT_GRACE));
    }

    // ----- Authentication, with a software Secure Enclave -----

    struct Fixture {
        _dir: TempDir,
        soft: Arc<Soft>,
        history: History,
        lock: Lock,
    }

    fn fixture(name: &str) -> Fixture {
        let dir = TempDir::new(name);
        let soft = Arc::new(Soft::new());
        let history = History::open(&dir.0, soft.clone()).unwrap();
        let lock = Lock::new(LockAfter::Min10, history.keyring());
        Fixture {
            _dir: dir,
            soft,
            history,
            lock,
        }
    }

    fn text(s: &str) -> Capture {
        Capture {
            content: Captured::Text(s.to_owned()),
            source_app: None,
            source_bundle_id: None,
        }
    }

    #[test]
    fn unlocking_opens_the_history_with_one_touch_id_and_says_why() {
        let f = fixture("unlock");
        f.history.record(text("captured while locked")).unwrap();
        assert!(f.lock.is_locked());
        assert!(f.history.list().is_err());

        let change = open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).unwrap();

        assert_eq!(change, Some(false));
        assert!(!f.lock.is_locked());
        assert_eq!(f.lock.require_unlocked(), Ok(()));
        assert_eq!(f.history.list().unwrap().len(), 1);
        assert_eq!(f.soft.prompts(), 1);
        assert_eq!(f.soft.last_reason().as_deref(), Some(REASON));
        assert_eq!(REASON, "déverrouiller l'historique du presse-papier");
    }

    #[test]
    fn a_lock_during_the_prompt_wins_over_a_late_touch_id() {
        let f = fixture("lock-during-prompt");
        f.history.record(text("a")).unwrap();
        let Begin::Started(generation) = f.lock.begin_auth() else {
            panic!("the prompt should start");
        };
        // The screen locks while the prompt is up; then the finger lands.
        f.lock.lock_now();

        let change = open_history(&f.lock, &f.history, Stamp::now(), generation).unwrap();

        assert_eq!(change, None);
        assert!(f.lock.is_locked());
        assert!(!f.history.keyring().is_open());
        assert!(f.history.list().is_err());
    }

    #[test]
    fn a_cancelled_prompt_leaves_everything_locked() {
        let f = fixture("cancel");
        f.history.record(text("a")).unwrap();
        f.soft.answer(Outcome::Cancel);

        let outcome = open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation());

        assert_eq!(outcome, Err(Failure::Cancelled));
        assert!(f.lock.is_locked());
        assert!(!f.history.keyring().is_open());
        assert!(f.history.list().is_err());
        // Capture was never interrupted.
        f.history.record(text("b")).unwrap();
        // And the user can try again.
        f.soft.answer(Outcome::Accept);
        assert!(open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).is_ok());
        assert_eq!(f.history.list().unwrap().len(), 2);
    }

    #[test]
    fn a_refused_prompt_says_why_and_stays_locked() {
        let f = fixture("refuse");
        f.soft.answer(Outcome::Refuse);

        let outcome = open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation());

        assert_eq!(
            outcome,
            Err(Failure::Failed {
                code: la_error::AUTHENTICATION_FAILED,
                message: "L'authentification a échoué.".to_owned()
            })
        );
        assert!(f.lock.is_locked());
    }

    #[test]
    fn locking_forgets_the_key_and_the_history_stops_answering() {
        let f = fixture("relock");
        open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).unwrap();
        f.history.record(text("while open")).unwrap();
        assert!(f.history.list().is_ok());

        assert_eq!(f.lock.lock_now(), Some(true));

        assert!(!f.history.keyring().is_open());
        assert!(matches!(f.history.list(), Err(HistoryError::Locked)));
        // Captured locked, then opened again by the next unlock.
        f.history.record(text("while locked")).unwrap();
        open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).unwrap();
        assert_eq!(f.history.list().unwrap().len(), 2);
        assert_eq!(f.soft.prompts(), 2);
    }

    #[test]
    fn a_key_that_cannot_be_used_any_more_offers_starting_over_and_only_then() {
        let f = fixture("key-lost");
        f.history.record(text("doomed")).unwrap();
        // Nothing to start over from while the key works.
        assert!(start_over(&f.lock, &f.history).is_err());
        assert_eq!(f.history.stats().unwrap().texts, 1);

        f.soft.answer(Outcome::KeyLost);
        let outcome = open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation());
        assert_eq!(outcome, Err(Failure::KeyLost));
        assert!(f.lock.is_locked());

        assert_eq!(start_over(&f.lock, &f.history), Ok(1));
        assert_eq!(f.history.stats().unwrap().texts, 0);
        // A new key: unlocking works, and there is nothing to start over from.
        f.soft.answer(Outcome::Accept);
        assert!(open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).is_ok());
        assert!(start_over(&f.lock, &f.history).is_err());
    }

    #[test]
    fn starting_over_is_refused_while_unlocked() {
        let f = fixture("start-over-unlocked");
        f.soft.answer(Outcome::KeyLost);
        let _ = open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation());
        assert!(f.history.key_lost());

        // The history is somehow open (a later unlock worked): no wipe.
        f.soft.answer(Outcome::Accept);
        open_history(&f.lock, &f.history, Stamp::now(), f.lock.generation()).unwrap();
        assert!(start_over(&f.lock, &f.history).is_err());
        assert!(!f.history.key_lost());
    }

    #[test]
    fn failures_are_shown_in_french_without_details_from_the_history() {
        let message = |err: HistoryError| match failure(&err) {
            Failure::Failed { message, .. } => message,
            other => panic!("expected a message, got {other:?}"),
        };
        assert_eq!(
            message(HistoryError::Io(std::io::Error::other("/secret/path"))),
            "L'historique n'a pas pu être ouvert."
        );
        assert!(
            message(HistoryError::Enclave(EnclaveError::Unavailable)).contains("Secure Enclave")
        );
        assert_eq!(
            failure(&HistoryError::Enclave(EnclaveError::Authentication {
                code: la_error::USER_CANCEL
            })),
            Failure::Cancelled
        );
        assert_eq!(failure(&HistoryError::Busy), Failure::Cancelled);
        assert_eq!(failure(&HistoryError::KeyLost), Failure::KeyLost);
        assert_eq!(
            failure(&HistoryError::Enclave(EnclaveError::KeyUnusable)),
            Failure::KeyLost
        );
    }

    #[test]
    fn cancelling_is_not_a_failure() {
        for code in [
            la_error::USER_CANCEL,
            la_error::SYSTEM_CANCEL,
            la_error::APP_CANCEL,
        ] {
            assert_eq!(authentication_failure(code), Failure::Cancelled);
        }
    }

    #[test]
    fn failures_keep_their_code_for_the_log() {
        for code in [
            la_error::AUTHENTICATION_FAILED,
            la_error::PASSCODE_NOT_SET,
            la_error::BIOMETRY_LOCKOUT,
            -1004, // LAError.notInteractive
            12345,
        ] {
            match authentication_failure(code) {
                Failure::Failed {
                    code: kept,
                    message,
                } => {
                    assert_eq!(kept, code);
                    assert!(!message.is_empty());
                }
                other => panic!("{code} should be a failure, got {other:?}"),
            }
        }
    }
}
