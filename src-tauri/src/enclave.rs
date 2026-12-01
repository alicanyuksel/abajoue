//! The Secure Enclave, behind a trait so that everything above it (the history,
//! the lock) is tested with a software stand-in: CI has no Secure Enclave,
//! and a Touch ID prompt needs the user.
//!
//! The chip does two things only, both from `swift/`: make a key, and do ECDH
//! with it behind one Touch ID (or Mac password) for a whole batch of
//! operations. Which key wraps what is the business of `crate::crypto`.
//!
//! The private key never leaves the chip. What is stored (in the database) is
//! its handle, the `blob`: only this Mac's Secure Enclave can use it, and only
//! after the user authenticated.

use std::fmt;
use std::sync::Arc;

use crate::crypto::{PUBLIC_KEY_LEN, Secret};

/// A key just made: what to store, and what to wrap secrets to.
pub struct NewKey {
    /// The handle to keep. Useless to anyone but this Mac's Secure Enclave.
    pub blob: Vec<u8>,
    /// x9.63, 65 bytes.
    pub public_key: [u8; PUBLIC_KEY_LEN],
}

/// `LAError` codes, as the bridge reports them.
pub mod la_error {
    pub const AUTHENTICATION_FAILED: isize = -1;
    pub const USER_CANCEL: isize = -2;
    pub const SYSTEM_CANCEL: isize = -4;
    pub const PASSCODE_NOT_SET: isize = -5;
    pub const BIOMETRY_LOCKOUT: isize = -8;
    pub const APP_CANCEL: isize = -9;
}

/// Why the Secure Enclave did not do what it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnclaveError {
    /// The user was asked to authenticate and did not (or could not): `code`
    /// is the `LAError` code, cancel included (see [`la_error`]).
    Authentication { code: isize },
    /// The key handle opens nothing on this Mac any more: corrupted, made by
    /// another Mac, or the Mac was reset. Not a cancel, and it will not get
    /// better by asking again.
    KeyUnusable,
    /// No Secure Enclave here, or it refused to make a key.
    Unavailable,
    /// Anything else (the bridge was called with something it cannot use...).
    /// `code` is the underlying error code, if there was one.
    Other { code: isize },
}

impl fmt::Display for EnclaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication { code } => write!(f, "authentication refused (LAError {code})"),
            Self::KeyUnusable => f.write_str("the Secure Enclave key cannot be used"),
            Self::Unavailable => f.write_str("no Secure Enclave available"),
            Self::Other { code } => write!(f, "Secure Enclave error {code}"),
        }
    }
}

impl std::error::Error for EnclaveError {}

pub trait Enclave: Send + Sync {
    /// Makes a key that needs Touch ID (or the Mac password) to be used.
    /// Needs no authentication itself.
    fn create_key(&self) -> Result<NewKey, EnclaveError>;

    /// ECDH between the key `key_blob` and each of the `ephemerals` (public
    /// keys, x9.63): the shared secrets, in the same order. One authentication
    /// covers the whole batch, `reason` is what the system prompt says.
    ///
    /// Blocks until the user answered: call it from a blocking thread, never
    /// from the main one.
    fn agree(
        &self,
        key_blob: &[u8],
        ephemerals: &[[u8; PUBLIC_KEY_LEN]],
        reason: &str,
    ) -> Result<Vec<Secret>, EnclaveError>;
}

/// The Secure Enclave of this Mac.
pub struct Hardware;

/// What the app runs on.
pub fn system() -> Arc<dyn Enclave> {
    Arc::new(Hardware)
}

/// What the bridge answers, as an error (`None`: it worked).
#[cfg(any(target_os = "macos", test))]
fn error_from_status(status: i32, code: isize) -> Option<EnclaveError> {
    // Same numbers as `Status` in swift/Sources/AbajoueEnclave/Enclave.swift.
    match status {
        0 => None,
        1 => Some(EnclaveError::Authentication { code }),
        2 => Some(EnclaveError::KeyUnusable),
        3 => Some(EnclaveError::Unavailable),
        _ => Some(EnclaveError::Other { code }),
    }
}

#[cfg(target_os = "macos")]
mod bridge {
    //! The two functions of `swift/Sources/AbajoueEnclave/Enclave.swift`.

    use std::ffi::c_char;

    unsafe extern "C" {
        /// `blob` has room for `capacity` bytes, `public_key` for 65.
        pub fn abajoue_enclave_create(
            blob: *mut u8,
            capacity: usize,
            blob_length: *mut usize,
            public_key: *mut u8,
            code: *mut isize,
        ) -> i32;

        /// `blob` holds `blob_length` bytes, `reason` is a NUL-terminated UTF-8
        /// string, `ephemerals` holds `count` keys of 65 bytes and `shared` has
        /// room for `count` secrets of 32 bytes.
        pub fn abajoue_enclave_agree(
            blob: *const u8,
            blob_length: usize,
            reason: *const c_char,
            ephemerals: *const u8,
            count: usize,
            shared: *mut u8,
            code: *mut isize,
        ) -> i32;
    }
}

#[cfg(target_os = "macos")]
impl Enclave for Hardware {
    fn create_key(&self) -> Result<NewKey, EnclaveError> {
        // A handle is a few hundred bytes (427 today).
        let mut blob = vec![0_u8; 4096];
        let mut blob_length = 0_usize;
        let mut public_key = [0_u8; PUBLIC_KEY_LEN];
        let mut code = 0_isize;
        // SAFETY: the buffers are as large as the bridge is told, and live
        // through the call, which does not keep any pointer.
        let status = unsafe {
            bridge::abajoue_enclave_create(
                blob.as_mut_ptr(),
                blob.len(),
                &mut blob_length,
                public_key.as_mut_ptr(),
                &mut code,
            )
        };
        if let Some(error) = error_from_status(status, code) {
            return Err(error);
        }
        if blob_length == 0
            || blob_length > blob.len()
            || !crate::crypto::is_public_key(&public_key)
        {
            return Err(EnclaveError::Other { code: 0 });
        }
        blob.truncate(blob_length);
        Ok(NewKey { blob, public_key })
    }

    fn agree(
        &self,
        key_blob: &[u8],
        ephemerals: &[[u8; PUBLIC_KEY_LEN]],
        reason: &str,
    ) -> Result<Vec<Secret>, EnclaveError> {
        use zeroize::Zeroizing;

        use crate::crypto::KEY_LEN;

        if ephemerals.is_empty() {
            return Ok(Vec::new());
        }
        let reason = std::ffi::CString::new(reason).map_err(|_| EnclaveError::Other { code: 0 })?;
        let mut shared = Zeroizing::new(vec![0_u8; ephemerals.len() * KEY_LEN]);
        let mut code = 0_isize;
        // SAFETY: every pointer is valid for the length the bridge is told,
        // `reason` is NUL-terminated, and nothing is kept after the call.
        let status = unsafe {
            bridge::abajoue_enclave_agree(
                key_blob.as_ptr(),
                key_blob.len(),
                reason.as_ptr(),
                ephemerals.as_flattened().as_ptr(),
                ephemerals.len(),
                shared.as_mut_ptr(),
                &mut code,
            )
        };
        if let Some(error) = error_from_status(status, code) {
            return Err(error);
        }
        let (secrets, _) = shared.as_chunks::<KEY_LEN>();
        Ok(secrets
            .iter()
            .map(|secret| Zeroizing::new(*secret))
            .collect())
    }
}

#[cfg(not(target_os = "macos"))]
impl Enclave for Hardware {
    fn create_key(&self) -> Result<NewKey, EnclaveError> {
        Err(EnclaveError::Unavailable)
    }

    fn agree(
        &self,
        _key_blob: &[u8],
        _ephemerals: &[[u8; PUBLIC_KEY_LEN]],
        _reason: &str,
    ) -> Result<Vec<Secret>, EnclaveError> {
        Err(EnclaveError::Unavailable)
    }
}

#[cfg(test)]
pub mod soft {
    //! A Secure Enclave made of a plain P-256 key, for tests: its handle is
    //! the key itself. What the user does at the prompt is chosen by the test.

    use std::sync::Mutex;

    use p256::SecretKey;

    use super::*;
    use crate::crypto;

    /// What happens when the user is asked to authenticate.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Outcome {
        /// Touch ID accepted.
        Accept,
        /// The prompt was closed.
        Cancel,
        /// Touch ID did not match, or any other refusal.
        Refuse,
        /// The key is gone (another Mac, a reset).
        KeyLost,
    }

    struct State {
        outcome: Outcome,
        /// How many times the user was asked, and the size of each batch.
        prompts: Vec<usize>,
        reasons: Vec<String>,
        creation_works: bool,
    }

    pub struct Soft {
        state: Mutex<State>,
        /// Runs after the answer of the user and before `agree` returns: the
        /// moment a capture can come in while the prompt is on screen.
        during_prompt: Mutex<Option<Box<dyn FnMut() + Send>>>,
    }

    impl Soft {
        pub fn new() -> Self {
            Self {
                state: Mutex::new(State {
                    outcome: Outcome::Accept,
                    prompts: Vec::new(),
                    reasons: Vec::new(),
                    creation_works: true,
                }),
                during_prompt: Mutex::new(None),
            }
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap()
        }

        pub fn answer(&self, outcome: Outcome) {
            self.state().outcome = outcome;
        }

        /// An Intel Mac without a T2 chip, a virtual machine...
        pub fn break_creation(&self) {
            self.state().creation_works = false;
        }

        /// How many times the user was asked for Touch ID.
        pub fn prompts(&self) -> usize {
            self.state().prompts.len()
        }

        /// How many ECDH each prompt covered.
        pub fn batches(&self) -> Vec<usize> {
            self.state().prompts.clone()
        }

        pub fn last_reason(&self) -> Option<String> {
            self.state().reasons.last().cloned()
        }

        /// Runs `action` while the prompt is up, once.
        pub fn on_prompt(&self, action: impl FnMut() + Send + 'static) {
            *self.during_prompt.lock().unwrap() = Some(Box::new(action));
        }
    }

    impl Enclave for Soft {
        fn create_key(&self) -> Result<NewKey, EnclaveError> {
            if !self.state().creation_works {
                return Err(EnclaveError::Unavailable);
            }
            let secret = crypto::generate_secret_key().map_err(|_| EnclaveError::Unavailable)?;
            Ok(NewKey {
                blob: secret.to_bytes().to_vec(),
                public_key: crypto::public_key_of(&secret)
                    .map_err(|_| EnclaveError::Unavailable)?,
            })
        }

        fn agree(
            &self,
            key_blob: &[u8],
            ephemerals: &[[u8; PUBLIC_KEY_LEN]],
            reason: &str,
        ) -> Result<Vec<Secret>, EnclaveError> {
            // Like the real one, a handle that is no key is refused before
            // anyone is asked anything.
            let secret = SecretKey::from_slice(key_blob).map_err(|_| EnclaveError::KeyUnusable)?;
            let outcome = {
                let mut state = self.state();
                state.prompts.push(ephemerals.len());
                state.reasons.push(reason.to_owned());
                state.outcome
            };
            let action = self.during_prompt.lock().unwrap().take();
            if let Some(mut action) = action {
                action();
            }
            match outcome {
                Outcome::Accept => ephemerals
                    .iter()
                    .map(|peer| {
                        crypto::agree(&secret, peer).map_err(|_| EnclaveError::Other { code: 0 })
                    })
                    .collect(),
                Outcome::Cancel => Err(EnclaveError::Authentication {
                    code: la_error::USER_CANCEL,
                }),
                Outcome::Refuse => Err(EnclaveError::Authentication {
                    code: la_error::AUTHENTICATION_FAILED,
                }),
                Outcome::KeyLost => Err(EnclaveError::KeyUnusable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::soft::{Outcome, Soft};
    use super::*;
    use crate::crypto::{self, label};

    #[test]
    fn the_bridge_statuses_map_to_errors() {
        assert_eq!(error_from_status(0, 0), None);
        assert_eq!(
            error_from_status(1, la_error::USER_CANCEL),
            Some(EnclaveError::Authentication {
                code: la_error::USER_CANCEL
            })
        );
        assert_eq!(error_from_status(2, -3), Some(EnclaveError::KeyUnusable));
        assert_eq!(error_from_status(3, 0), Some(EnclaveError::Unavailable));
        assert_eq!(
            error_from_status(4, 12),
            Some(EnclaveError::Other { code: 12 })
        );
        // A status the bridge never sends is a failure, not a success.
        assert_eq!(
            error_from_status(99, 0),
            Some(EnclaveError::Other { code: 0 })
        );
    }

    #[test]
    fn the_software_enclave_opens_what_is_wrapped_to_its_public_key() {
        let soft = Soft::new();
        let key = soft.create_key().unwrap();
        let wrapped =
            crypto::ecies_wrap(&key.public_key, label::ENTRY_KEY_ENCLAVE, b"secret").unwrap();

        let shared = soft
            .agree(
                &key.blob,
                &[*crypto::ecies_ephemeral(&wrapped).unwrap()],
                "why",
            )
            .unwrap();

        let plain = crypto::ecies_unwrap(&wrapped, &shared[0], label::ENTRY_KEY_ENCLAVE).unwrap();
        assert_eq!(plain.as_slice(), b"secret");
        assert_eq!(soft.batches(), [1]);
        assert_eq!(soft.last_reason().as_deref(), Some("why"));
    }

    #[test]
    fn the_software_enclave_says_no_like_the_real_one() {
        let soft = Soft::new();
        let key = soft.create_key().unwrap();
        let peer = crypto::public_key_of(&crypto::generate_secret_key().unwrap()).unwrap();

        soft.answer(Outcome::Cancel);
        assert_eq!(
            soft.agree(&key.blob, &[peer], "").err(),
            Some(EnclaveError::Authentication {
                code: la_error::USER_CANCEL
            })
        );
        soft.answer(Outcome::KeyLost);
        assert_eq!(
            soft.agree(&key.blob, &[peer], "").err(),
            Some(EnclaveError::KeyUnusable)
        );
        // No prompt for a handle that is no key.
        let prompts = soft.prompts();
        assert_eq!(
            soft.agree(b"garbage", &[peer], "").err(),
            Some(EnclaveError::KeyUnusable)
        );
        assert_eq!(soft.prompts(), prompts);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod hardware_tests {
    //! These use this Mac's real Secure Enclave, and some ask for Touch ID:
    //! run them at the keyboard with `cargo test -- --ignored`. CI has no
    //! Secure Enclave, and nobody to touch the sensor.

    use super::*;
    use crate::crypto::{self, label};

    #[test]
    #[ignore = "needs a Secure Enclave"]
    fn a_key_is_made_without_any_authentication() {
        let key = Hardware.create_key().unwrap();

        assert_eq!(key.public_key[0], 0x04);
        assert!(crypto::is_public_key(&key.public_key));
        assert!(!key.blob.is_empty());
    }

    #[test]
    #[ignore = "needs a Secure Enclave"]
    fn a_handle_that_is_no_key_is_refused_before_any_prompt() {
        let key = Hardware.create_key().unwrap();
        let wrapped =
            crypto::ecies_wrap(&key.public_key, label::ENTRY_KEY_ENCLAVE, &[1; 32]).unwrap();

        let outcome = Hardware.agree(
            &[7; 427],
            &[*crypto::ecies_ephemeral(&wrapped).unwrap()],
            "tester l'historique",
        );

        assert_eq!(outcome.err(), Some(EnclaveError::KeyUnusable));
    }

    #[test]
    #[ignore = "asks for Touch ID: touch the sensor"]
    fn one_touch_id_opens_everything_wrapped_to_the_key() {
        let key = Hardware.create_key().unwrap();
        let wrapped: Vec<_> = (0..3_u8)
            .map(|i| {
                crypto::ecies_wrap(&key.public_key, label::ENTRY_KEY_ENCLAVE, &[i; 32]).unwrap()
            })
            .collect();
        let ephemerals: Vec<_> = wrapped
            .iter()
            .map(|blob| *crypto::ecies_ephemeral(blob).unwrap())
            .collect();

        // One prompt for the three.
        let shared = Hardware
            .agree(&key.blob, &ephemerals, "tester l'historique")
            .unwrap();

        assert_eq!(shared.len(), 3);
        for (i, (blob, secret)) in wrapped.iter().zip(&shared).enumerate() {
            let plain = crypto::ecies_unwrap(blob, secret, label::ENTRY_KEY_ENCLAVE).unwrap();
            assert_eq!(plain.as_slice(), [i as u8; 32]);
        }
    }

    #[test]
    #[ignore = "asks for Touch ID: close the prompt"]
    fn closing_the_prompt_is_reported_as_a_cancel() {
        let key = Hardware.create_key().unwrap();
        let wrapped =
            crypto::ecies_wrap(&key.public_key, label::ENTRY_KEY_ENCLAVE, &[1; 32]).unwrap();

        let outcome = Hardware.agree(
            &key.blob,
            &[*crypto::ecies_ephemeral(&wrapped).unwrap()],
            "tester l'historique",
        );

        assert_eq!(
            outcome.err(),
            Some(EnclaveError::Authentication {
                code: la_error::USER_CANCEL
            })
        );
    }
}
