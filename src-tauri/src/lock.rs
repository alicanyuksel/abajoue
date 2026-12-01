//! Touch ID lock: the history only opens after the user authenticates with
//! Touch ID (or, as macOS offers when it fails, the Mac password or an Apple
//! Watch). Capture keeps running while locked.
//!
//! Rust is the source of truth: while locked, the commands that expose the
//! history or the settings fail with [`LOCKED_ERROR`], and the watcher does
//! not send captured content to the webview. The frontend only mirrors the
//! state, through [`CHANGED_EVENT`] and the `locked` flag of the popup's
//! `Shown` event.
//!
//! State machine (see [`Lock`]):
//! - at launch the history is locked (unless the lock is off);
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

use crate::clipboard::History;
use crate::popup;

/// Sent to the frontend whenever the history locks or unlocks. The payload is
/// a [`Status`].
pub const CHANGED_EVENT: &str = "lock:changed";

/// What the commands return while the history is locked. The frontend tells
/// it apart by this exact text (`LOCKED_ERROR` in src/lib/types.ts).
pub const LOCKED_ERROR: &str = "locked";

/// Shown by macOS after the app name: « Abajoue » essaie de déverrouiller
/// l'historique du presse-papier. Keep it a verb phrase starting with a consonant.
#[cfg(target_os = "macos")]
const REASON: &str = "déverrouiller l'historique du presse-papier";

/// A prompt that just closed can still be followed by the popup losing the
/// focus (the system window handing it back): that blur must not hide it.
const PROMPT_GRACE: Duration = Duration::from_millis(400);

/// How often the watchdog looks for an expired delay while the popup is hidden.
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(15);

/// When the history locks by itself, chosen in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockAfter {
    /// Never asks.
    Off,
    /// Asks every time the popup opens.
    Always,
    /// Stays open this many minutes after an authentication.
    Min5,
    Min10,
    Min15,
}

impl LockAfter {
    /// What the settings offer, in the order they are shown.
    pub const CHOICES: [Self; 5] = [
        Self::Off,
        Self::Always,
        Self::Min5,
        Self::Min10,
        Self::Min15,
    ];
    pub const DEFAULT: Self = Self::Min10;

    /// How the choice is stored in the database and sent to the frontend.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Always => "always",
            Self::Min5 => "5min",
            Self::Min10 => "10min",
            Self::Min15 => "15min",
        }
    }

    /// Only the offered choices parse.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::CHOICES.into_iter().find(|choice| choice.key() == key)
    }

    /// How long an authentication keeps the history open, for the timed choices.
    fn window(self) -> Option<Duration> {
        let minutes = match self {
            Self::Off | Self::Always => return None,
            Self::Min5 => 5,
            Self::Min10 => 10,
            Self::Min15 => 15,
        };
        Some(Duration::from_secs(minutes * 60))
    }

    /// Whether an authentication made `elapsed` ago still keeps the history open.
    fn still_open(self, elapsed: Duration) -> bool {
        match self {
            Self::Off => true,
            Self::Always => false,
            timed => timed.window().is_some_and(|window| elapsed < window),
        }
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
    /// The prompt may go ahead.
    Started,
    /// Another prompt is already on screen: do not stack a second one.
    Busy,
    /// The history is open already (or the lock is off).
    Unneeded,
}

struct Inner {
    policy: LockAfter,
    /// When the user last authenticated; `None` while locked.
    unlocked_at: Option<Stamp>,
    /// A prompt is on screen.
    authenticating: bool,
    /// When the last prompt closed.
    prompt_closed: Option<Instant>,
}

impl Inner {
    /// With the lock off, nothing is ever locked, whatever `unlocked_at` says.
    fn locked(&self) -> bool {
        self.policy != LockAfter::Off && self.unlocked_at.is_none()
    }
}

/// The lock, managed by Tauri. The methods that can change the state return
/// `Some(locked)` when it did, so the caller sends [`CHANGED_EVENT`].
pub struct Lock {
    inner: Mutex<Inner>,
}

impl Lock {
    /// Starts locked, as at launch.
    pub fn new(policy: LockAfter) -> Self {
        Self {
            inner: Mutex::new(Inner {
                policy,
                unlocked_at: None,
                authenticating: false,
                prompt_closed: None,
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

    pub fn policy(&self) -> LockAfter {
        self.inner().policy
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

    /// Applies a new choice from the settings. Turning the lock on from "off"
    /// counts as an authentication: the history was open, and nothing was
    /// asked until now.
    pub fn set_policy(&self, policy: LockAfter, now: Stamp) -> Option<bool> {
        self.change(|inner| {
            if inner.policy == LockAfter::Off && policy != LockAfter::Off {
                inner.unlocked_at = Some(now);
            }
            inner.policy = policy;
        })
    }

    /// Locks if the delay ran out. Checked when the popup opens (never while
    /// it is open) and by the watchdog while it is hidden.
    pub fn check_expiry(&self, now: Stamp) -> Option<bool> {
        self.change(|inner| {
            if let Some(at) = inner.unlocked_at
                && !inner.policy.still_open(now.since(at))
            {
                inner.unlocked_at = None;
            }
        })
    }

    pub fn lock_now(&self) -> Option<bool> {
        self.change(|inner| inner.unlocked_at = None)
    }

    /// Under "every opening", closing the popup closes the history too.
    pub fn popup_hidden(&self) -> Option<bool> {
        self.change(|inner| {
            if inner.policy == LockAfter::Always {
                inner.unlocked_at = None;
            }
        })
    }

    /// A successful authentication: the delay counts from `now`.
    fn unlock(&self, now: Stamp) -> Option<bool> {
        self.change(|inner| inner.unlocked_at = Some(now))
    }

    fn begin_auth(&self) -> Begin {
        let mut inner = self.inner();
        if !inner.locked() {
            Begin::Unneeded
        } else if inner.authenticating {
            Begin::Busy
        } else {
            inner.authenticating = true;
            Begin::Started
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

/// Why an authentication did not go through.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Closed by the user, or by the system (screen locked, app quitting):
    /// nothing to report.
    Cancelled,
    /// Shown under the unlock button. `code` is the LocalAuthentication error
    /// code, for the log.
    Failed { code: isize, message: String },
}

/// Loads the setting, manages the [`Lock`] (locked) and starts watching the
/// system. Call once from `setup`, after `History` is managed and before the
/// watcher starts.
pub fn setup(app: &AppHandle) -> std::io::Result<()> {
    let policy = app.state::<History>().lock_after().unwrap_or_else(|err| {
        // Fail closed: an unreadable setting must not turn the lock off.
        log::error!("could not read the lock setting: {err}");
        LockAfter::DEFAULT
    });
    app.manage(Lock::new(policy));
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

/// Locks now. The popup is left as it is.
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
    let change = app.state::<Lock>().set_policy(policy, Stamp::now());
    announce(app, change);
    #[cfg(desktop)]
    crate::tray::sync_lock_item(app, policy != LockAfter::Off);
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
/// already up. `Err` carries a message for the lock screen.
pub async fn unlock(app: &AppHandle) -> Result<Status, String> {
    let lock = app.state::<Lock>();
    match lock.begin_auth() {
        Begin::Unneeded => return Ok(Status { locked: false }),
        Begin::Busy => return Ok(Status { locked: true }),
        Begin::Started => {}
    }
    let _prompt = Prompt(app.clone());

    match auth::authenticate().await {
        Ok(()) => {
            let change = lock.unlock(Stamp::now());
            log::info!("unlocked");
            announce(app, change);
            Ok(Status { locked: false })
        }
        Err(Failure::Cancelled) => {
            log::info!("authentication cancelled");
            Ok(Status { locked: true })
        }
        Err(Failure::Failed { code, message }) => {
            // Only the error code: nothing about the history goes to the logs.
            log::warn!("authentication failed: LAError {code}");
            Err(message)
        }
    }
}

#[cfg(target_os = "macos")]
mod auth {
    //! LocalAuthentication, kept thin: the policy is
    //! `DeviceOwnerAuthentication`, so Touch ID falls back to the password
    //! or an Apple Watch.

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAError, LAPolicy};
    use tauri::async_runtime::{Sender, channel};

    use super::{Failure, REASON};

    const POLICY: LAPolicy = LAPolicy::DeviceOwnerAuthentication;

    /// Shows the system prompt and waits for the user.
    pub async fn authenticate() -> Result<(), Failure> {
        let (tx, mut rx) = channel(1);
        start(tx)?;
        match rx.recv().await {
            Some(Ok(())) => Ok(()),
            Some(Err(code)) => Err(failure(code)),
            // The block went away without a reply: the context was torn down.
            None => Err(Failure::Cancelled),
        }
    }

    /// Calls LocalAuthentication, which answers later on a background queue,
    /// through `tx`. Synchronous on purpose: the Objective-C objects must not
    /// live across an `.await`.
    fn start(tx: Sender<Result<(), isize>>) -> Result<(), Failure> {
        // SAFETY: `new` of NSObject, on a class that supports it.
        let context = unsafe { LAContext::new() };
        // Not in the reply block (it could deadlock there).
        // SAFETY: plain call on a context we own.
        unsafe { context.canEvaluatePolicy_error(POLICY) }
            .map_err(|error| failure(error.code()))?;

        let reason = NSString::from_str(REASON);
        // An evaluation ends when its context is released: the block keeps
        // the context alive until LocalAuthentication has answered.
        let keep_alive = context.clone();
        let reply = RcBlock::new(move |success: Bool, error: *mut NSError| {
            let _context = &keep_alive;
            let result = if success.as_bool() {
                Ok(())
            } else {
                // SAFETY: LocalAuthentication passes an NSError that is valid
                // for the duration of this call, or null.
                let code = unsafe { error.as_ref() }
                    .map_or(LAError::AuthenticationFailed.0, NSError::code);
                Err(code)
            };
            // The receiver is gone only if nobody waits for the answer.
            let _ = tx.try_send(result);
        });
        // SAFETY: the block only touches a channel sender and a retained
        // context, both fine on any thread, and LocalAuthentication copies it.
        unsafe { context.evaluatePolicy_localizedReason_reply(POLICY, &reason, &reply) };
        Ok(())
    }

    /// Maps a LocalAuthentication error code to what the lock screen says.
    pub(super) fn failure(code: isize) -> Failure {
        let message = match LAError(code) {
            LAError::UserCancel | LAError::SystemCancel | LAError::AppCancel => {
                return Failure::Cancelled;
            }
            LAError::AuthenticationFailed => "L'authentification a échoué.",
            LAError::PasscodeNotSet => "Aucun mot de passe n'est défini sur ce Mac.",
            LAError::BiometryLockout => "Touch ID est verrouillé : utilise le mot de passe du Mac.",
            _ => "Impossible de vérifier ton identité pour l'instant.",
        };
        Failure::Failed {
            code,
            message: message.to_owned(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cancelling_is_not_a_failure() {
            for error in [
                LAError::UserCancel,
                LAError::SystemCancel,
                LAError::AppCancel,
            ] {
                assert_eq!(failure(error.0), Failure::Cancelled);
            }
        }

        #[test]
        fn failures_keep_their_code_for_the_log() {
            for code in [
                LAError::AuthenticationFailed.0,
                LAError::PasscodeNotSet.0,
                LAError::BiometryLockout.0,
                LAError::NotInteractive.0,
                12345,
            ] {
                match failure(code) {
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
}

#[cfg(not(target_os = "macos"))]
mod auth {
    use super::Failure;

    pub async fn authenticate() -> Result<(), Failure> {
        Err(Failure::Failed {
            code: 0,
            message: "Touch ID n'existe que sur macOS.".to_owned(),
        })
    }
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
    use super::*;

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

    /// Unlocked by an authentication at the returned moment.
    fn unlocked(policy: LockAfter) -> (Lock, Stamp) {
        let lock = Lock::new(policy);
        let at = Stamp::now();
        lock.unlock(at);
        (lock, at)
    }

    #[test]
    fn choices_are_off_always_and_three_delays_with_ten_minutes_by_default() {
        let keys: Vec<_> = LockAfter::CHOICES.iter().map(|c| c.key()).collect();
        assert_eq!(keys, ["off", "always", "5min", "10min", "15min"]);
        assert_eq!(LockAfter::DEFAULT, LockAfter::Min10);
        assert!(LockAfter::CHOICES.contains(&LockAfter::DEFAULT));
    }

    #[test]
    fn only_the_offered_choices_parse() {
        for choice in LockAfter::CHOICES {
            assert_eq!(LockAfter::from_key(choice.key()), Some(choice));
        }
        for key in ["", "OFF", "1min", "20min", "10", "10 min", "never", "0"] {
            assert_eq!(LockAfter::from_key(key), None, "{key:?}");
        }
    }

    #[test]
    fn serializes_as_its_key() {
        assert_eq!(serde_json::to_string(&LockAfter::Min5).unwrap(), "\"5min\"");
        assert_eq!(
            serde_json::to_string(&LockAfter::CHOICES).unwrap(),
            "[\"off\",\"always\",\"5min\",\"10min\",\"15min\"]"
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
    fn off_never_expires_and_always_expires_at_once() {
        assert!(LockAfter::Off.still_open(Duration::MAX));
        assert!(!LockAfter::Always.still_open(Duration::ZERO));
    }

    #[test]
    fn starts_locked_unless_the_lock_is_off() {
        for policy in [
            LockAfter::Always,
            LockAfter::Min5,
            LockAfter::Min10,
            LockAfter::Min15,
        ] {
            assert!(Lock::new(policy).is_locked(), "{policy:?}");
        }
        assert!(!Lock::new(LockAfter::Off).is_locked());
    }

    #[test]
    fn locked_commands_fail_with_the_locked_error() {
        let lock = Lock::new(LockAfter::Min10);
        assert_eq!(lock.require_unlocked(), Err(LOCKED_ERROR.to_owned()));
        lock.unlock(Stamp::now());
        assert_eq!(lock.require_unlocked(), Ok(()));
    }

    #[test]
    fn unlocking_reports_a_change_once() {
        let lock = Lock::new(LockAfter::Min10);
        assert_eq!(lock.unlock(Stamp::now()), Some(false));
        assert_eq!(lock.unlock(Stamp::now()), None);
        assert_eq!(lock.lock_now(), Some(true));
        assert_eq!(lock.lock_now(), None);
    }

    #[test]
    fn the_delay_counts_from_the_authentication_not_from_use() {
        let (lock, at) = unlocked(LockAfter::Min10);
        // Opening the popup again and again does not restart the clock.
        assert_eq!(lock.check_expiry(at.plus(4 * MINUTE)), None);
        assert_eq!(lock.check_expiry(at.plus(9 * MINUTE)), None);
        assert!(!lock.is_locked());
        assert_eq!(lock.check_expiry(at.plus(10 * MINUTE)), Some(true));
        assert!(lock.is_locked());
    }

    #[test]
    fn a_new_authentication_restarts_the_clock() {
        let (lock, at) = unlocked(LockAfter::Min5);
        let again = at.plus(4 * MINUTE);
        lock.unlock(again);
        assert_eq!(lock.check_expiry(again.plus(4 * MINUTE)), None);
        assert_eq!(lock.check_expiry(again.plus(5 * MINUTE)), Some(true));
    }

    #[test]
    fn a_delay_that_ran_out_is_only_noticed_when_checked() {
        // An open popup is not yanked: nothing locks until a check happens.
        let (lock, _) = unlocked(LockAfter::Min5);
        assert!(!lock.is_locked());
        assert_eq!(lock.require_unlocked(), Ok(()));
    }

    #[test]
    fn sleep_time_counts_even_though_the_monotonic_clock_stops() {
        let (lock, at) = unlocked(LockAfter::Min10);
        assert_eq!(lock.check_expiry(at.slept(11 * MINUTE)), Some(true));
    }

    #[test]
    fn a_wall_clock_set_back_does_not_extend_the_delay() {
        let (lock, at) = unlocked(LockAfter::Min10);
        let back = Stamp {
            mono: at.mono + 11 * MINUTE,
            wall: at.wall - 3600 * MINUTE,
        };
        assert_eq!(lock.check_expiry(back), Some(true));
    }

    #[test]
    fn every_opening_locks_when_the_popup_opens_and_when_it_closes() {
        let (lock, at) = unlocked(LockAfter::Always);
        assert_eq!(lock.popup_hidden(), Some(true));

        lock.unlock(at);
        assert_eq!(lock.check_expiry(at), Some(true));
    }

    #[test]
    fn closing_the_popup_keeps_a_delay_open() {
        let (lock, _) = unlocked(LockAfter::Min10);
        assert_eq!(lock.popup_hidden(), None);
        assert!(!lock.is_locked());
    }

    #[test]
    fn locking_now_beats_the_delay() {
        let (lock, _) = unlocked(LockAfter::Min15);
        assert_eq!(lock.lock_now(), Some(true));
        assert!(lock.is_locked());
    }

    #[test]
    fn with_the_lock_off_nothing_locks() {
        let lock = Lock::new(LockAfter::Off);
        assert_eq!(lock.lock_now(), None);
        assert_eq!(lock.popup_hidden(), None);
        assert_eq!(lock.check_expiry(Stamp::now().plus(1000 * MINUTE)), None);
        assert_eq!(lock.require_unlocked(), Ok(()));
    }

    #[test]
    fn turning_the_lock_on_from_off_keeps_the_history_open() {
        let lock = Lock::new(LockAfter::Off);
        // The screen locked while the lock was off: nothing to relock.
        lock.lock_now();
        let at = Stamp::now();
        assert_eq!(lock.set_policy(LockAfter::Min10, at), None);
        assert!(!lock.is_locked());
        // From then on the delay counts.
        assert_eq!(lock.check_expiry(at.plus(10 * MINUTE)), Some(true));
    }

    #[test]
    fn changing_the_delay_applies_at_the_next_check() {
        let (lock, at) = unlocked(LockAfter::Min15);
        assert_eq!(lock.set_policy(LockAfter::Min5, at), None);
        assert_eq!(lock.check_expiry(at.plus(6 * MINUTE)), Some(true));
    }

    #[test]
    fn turning_the_lock_off_opens_a_locked_history() {
        let lock = Lock::new(LockAfter::Min10);
        assert_eq!(lock.set_policy(LockAfter::Off, Stamp::now()), Some(false));
        assert_eq!(lock.policy(), LockAfter::Off);
    }

    #[test]
    fn one_prompt_at_a_time() {
        let lock = Lock::new(LockAfter::Min10);
        assert_eq!(lock.begin_auth(), Begin::Started);
        assert_eq!(lock.begin_auth(), Begin::Busy);
        lock.end_auth(Instant::now());
        assert_eq!(lock.begin_auth(), Begin::Started);
    }

    #[test]
    fn no_prompt_when_there_is_nothing_to_unlock() {
        let (lock, _) = unlocked(LockAfter::Min10);
        assert_eq!(lock.begin_auth(), Begin::Unneeded);
        assert_eq!(Lock::new(LockAfter::Off).begin_auth(), Begin::Unneeded);
    }

    #[test]
    fn the_popup_survives_blur_while_the_prompt_is_up_and_a_moment_after() {
        let lock = Lock::new(LockAfter::Min10);
        let now = Instant::now();
        assert!(!lock.prompt_is_up(now));

        assert_eq!(lock.begin_auth(), Begin::Started);
        assert!(lock.prompt_is_up(now + 10 * MINUTE));

        lock.end_auth(now);
        assert!(lock.prompt_is_up(now + PROMPT_GRACE / 2));
        assert!(!lock.prompt_is_up(now + PROMPT_GRACE));
    }
}
