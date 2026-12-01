//! The cryptography behind the encrypted history. Only RustCrypto primitives,
//! glued by the few constructions below; the Secure Enclave (see
//! `crate::enclave`) only ever does the one thing it is needed for, an ECDH.
//!
//! Three kinds of key:
//! - the Secure Enclave key, a P-256 key that never leaves the chip: whatever
//!   is wrapped to its public key (ECIES, below) only opens with Touch ID;
//! - the history key (HK), 32 random bytes kept wrapped to that key, and in
//!   memory only while the history is unlocked;
//! - one content key (CK) per entry, 32 random bytes that encrypt the entry
//!   (AES-256-GCM). A CK is stored wrapped, either to the Secure Enclave (an
//!   entry captured while locked) or under a key derived from HK (an entry
//!   captured while unlocked, or already opened once).
//!
//! # Formats
//!
//! Everything below is stored, so none of it may change without a migration:
//! `pins_the_stored_formats` fixes the bytes.
//!
//! - **ECIES**: an ephemeral P-256 key E, `shared` = x coordinate of ECDH(E,
//!   recipient) (32 bytes, what CryptoKit's `SharedSecret` holds), key =
//!   HKDF-SHA256(ikm = shared, salt = E's public key in x9.63 form, info = a
//!   label naming the purpose, 32 bytes). Stored as
//!   `E_public(65) || nonce(12) || AES-256-GCM(key, nonce, plaintext)`.
//! - **Sealed** (content, CK under HK): `nonce(12) || ciphertext || tag(16)`,
//!   with the purpose label as associated data.
//! - **Derived keys** (from HK): HKDF-SHA256(ikm = HK, no salt, info = label).
//! - **Dedupe hash**: the first 8 bytes of HMAC-SHA256(dedupe key, kind byte
//!   || content), big-endian, as an `i64`.
//!
//! The purpose labels are all different, so a ciphertext made for one purpose
//! never opens as another.

use std::fmt;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::elliptic_curve::Generate;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use sha2::Sha256;
use zeroize::Zeroizing;

/// An uncompressed P-256 public key (x9.63): `04 || x || y`.
pub const PUBLIC_KEY_LEN: usize = 65;
/// Symmetric keys, and the ECDH shared secret.
pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// What an ECIES blob holds at the very least: the ephemeral key, a nonce and
/// a tag.
const ECIES_MIN_LEN: usize = PUBLIC_KEY_LEN + NONCE_LEN + TAG_LEN;

/// Purposes. Part of the stored formats (they are HKDF `info` or AES-GCM
/// associated data): never edit one, add a new one.
pub mod label {
    /// ECIES: the history key, wrapped to the Secure Enclave.
    pub const HISTORY_KEY: &[u8] = b"abajoue v1 history key";
    /// ECIES: an entry's content key, wrapped to the Secure Enclave.
    pub const ENTRY_KEY_ENCLAVE: &[u8] = b"abajoue v1 key wrap";
    /// Derived from HK: the key that wraps the entries' content keys.
    pub const ENTRY_KEY_HISTORY: &[u8] = b"abajoue v1 entry key wrap";
    /// Derived from HK: the key of the dedupe hashes.
    pub const DEDUPE: &[u8] = b"abajoue v1 dedupe";
    /// An entry's text, source app and size, sealed under its CK.
    pub const PAYLOAD: &[u8] = b"abajoue v1 payload";
    /// An entry's PNG file, sealed under its CK.
    pub const IMAGE: &[u8] = b"abajoue v1 image";
}

/// A 32-byte secret, wiped from memory when dropped.
pub type Secret = Zeroizing<[u8; KEY_LEN]>;

/// What went wrong, without ever saying anything about the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The system's random number generator failed.
    Random,
    /// Not a valid P-256 public key.
    PublicKey,
    /// A stored blob too short, or cut in the wrong place.
    Format,
    /// The ciphertext does not authenticate: wrong key, or altered data.
    Decrypt,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Random => "no randomness available",
            Self::PublicKey => "not a valid public key",
            Self::Format => "stored data in an unknown format",
            Self::Decrypt => "cannot decrypt: wrong key or altered data",
        })
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::Random)?;
    Ok(bytes)
}

pub fn random_secret() -> Result<Secret> {
    random().map(Zeroizing::new)
}

/// A new P-256 key, for the software stand-in of the Secure Enclave. Only
/// used by tests: the real key is made by the chip.
#[cfg(test)]
pub fn generate_secret_key() -> Result<SecretKey> {
    SecretKey::try_generate().map_err(|_| Error::Random)
}

/// The x9.63 form of the public key of `secret` (software stand-in only).
#[cfg(test)]
pub fn public_key_of(secret: &SecretKey) -> Result<[u8; PUBLIC_KEY_LEN]> {
    encode_public(&secret.public_key())
}

fn encode_public(key: &PublicKey) -> Result<[u8; PUBLIC_KEY_LEN]> {
    key.to_sec1_point(false)
        .as_bytes()
        .try_into()
        .map_err(|_| Error::PublicKey)
}

fn decode_public(bytes: &[u8]) -> Result<PublicKey> {
    // Not on the curve (or the identity) is refused here, which is what keeps
    // an invalid-curve point away from the Secure Enclave.
    if bytes.len() != PUBLIC_KEY_LEN {
        return Err(Error::PublicKey);
    }
    PublicKey::from_sec1_bytes(bytes).map_err(|_| Error::PublicKey)
}

/// Whether `bytes` is a public key a P-256 ECDH can be done with.
pub fn is_public_key(bytes: &[u8]) -> bool {
    decode_public(bytes).is_ok()
}

fn cipher(key: &[u8; KEY_LEN]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

fn seal_with(key: &[u8; KEY_LEN], nonce: [u8; NONCE_LEN], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let sealed = cipher(key)
        .encrypt(&nonce.into(), Payload { msg: plain, aad })
        // AES-GCM only refuses inputs of 2^36 bytes and more.
        .expect("AES-GCM encryption of a short input cannot fail");
    [nonce.as_slice(), &sealed].concat()
}

/// Encrypts `plain` under `key`: `nonce || ciphertext || tag`. `aad` is the
/// purpose label.
pub fn seal(key: &[u8; KEY_LEN], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    Ok(seal_with(key, random()?, aad, plain))
}

/// The opposite of [`seal`]. Fails if the key or the label is not the one the
/// data was sealed with, or if the data was altered.
pub fn open(key: &[u8; KEY_LEN], aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::Format);
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| Error::Format)?;
    cipher(key)
        .decrypt(&nonce.into(), Payload { msg: body, aad })
        .map(Zeroizing::new)
        .map_err(|_| Error::Decrypt)
}

/// The key an ECIES blob is encrypted with.
fn ecies_key(shared: &[u8; KEY_LEN], ephemeral_public: &[u8], info: &[u8]) -> Secret {
    let mut key = Zeroizing::new([0; KEY_LEN]);
    Hkdf::<Sha256>::new(Some(ephemeral_public), shared)
        .expand(info, key.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    key
}

fn ecies_wrap_with(
    recipient: &PublicKey,
    ephemeral: &SecretKey,
    nonce: [u8; NONCE_LEN],
    info: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>> {
    let ephemeral_public = encode_public(&ephemeral.public_key())?;
    let shared = diffie_hellman(ephemeral, recipient)?;
    let key = ecies_key(&shared, &ephemeral_public, info);
    // The nonce is part of what `seal_with` writes after the ephemeral key.
    Ok([
        ephemeral_public.as_slice(),
        &seal_with(&key, nonce, &[], plain),
    ]
    .concat())
}

/// Encrypts `plain` so that only the holder of the private key of `recipient`
/// (x9.63, in the Secure Enclave) can open it. Needs no authentication.
pub fn ecies_wrap(recipient: &[u8], info: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let recipient = decode_public(recipient)?;
    let ephemeral = SecretKey::try_generate().map_err(|_| Error::Random)?;
    ecies_wrap_with(&recipient, &ephemeral, random()?, info, plain)
}

/// The ephemeral public key at the head of an ECIES blob: what the Secure
/// Enclave is asked to agree with.
pub fn ecies_ephemeral(blob: &[u8]) -> Result<&[u8; PUBLIC_KEY_LEN]> {
    if blob.len() < ECIES_MIN_LEN {
        return Err(Error::Format);
    }
    blob[..PUBLIC_KEY_LEN].try_into().map_err(|_| Error::Format)
}

/// Opens an ECIES blob, given the ECDH `shared` secret the Secure Enclave
/// computed with its ephemeral key.
pub fn ecies_unwrap(
    blob: &[u8],
    shared: &[u8; KEY_LEN],
    info: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let ephemeral = ecies_ephemeral(blob)?;
    let key = ecies_key(shared, ephemeral, info);
    open(&key, &[], &blob[PUBLIC_KEY_LEN..])
}

/// The ECDH shared secret: the x coordinate of the product, 32 bytes.
fn diffie_hellman(secret: &SecretKey, public: &PublicKey) -> Result<Secret> {
    let shared = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), public.as_affine());
    let bytes: [u8; KEY_LEN] = shared
        .raw_secret_bytes()
        .as_slice()
        .try_into()
        .map_err(|_| Error::Format)?;
    Ok(Zeroizing::new(bytes))
}

/// What the Secure Enclave returns for its key (the ECDH with `public`), here
/// for a software key (tests).
#[cfg(test)]
pub fn agree(secret: &SecretKey, public: &[u8]) -> Result<Secret> {
    diffie_hellman(secret, &decode_public(public)?)
}

/// A key derived from the history key, for one `label`.
pub fn derive(history_key: &[u8; KEY_LEN], info: &[u8]) -> Secret {
    let mut key = Zeroizing::new([0; KEY_LEN]);
    Hkdf::<Sha256>::new(None, history_key)
        .expand(info, key.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    key
}

/// Content key wrapped under the history key: `nonce || CK || tag`.
pub fn wrap_entry_key(history_key: &[u8; KEY_LEN], entry_key: &[u8; KEY_LEN]) -> Result<Vec<u8>> {
    let wrap_key = derive(history_key, label::ENTRY_KEY_HISTORY);
    seal(&wrap_key, label::ENTRY_KEY_HISTORY, entry_key)
}

pub fn unwrap_entry_key(history_key: &[u8; KEY_LEN], wrapped: &[u8]) -> Result<Secret> {
    let wrap_key = derive(history_key, label::ENTRY_KEY_HISTORY);
    let key = open(&wrap_key, label::ENTRY_KEY_HISTORY, wrapped)?;
    let key: [u8; KEY_LEN] = key.as_slice().try_into().map_err(|_| Error::Format)?;
    Ok(Zeroizing::new(key))
}

/// What identifies a content, without revealing it to anyone who does not
/// hold the history key (a plain hash of a short copy can be brute-forced).
/// `kind` keeps a text and an image of the same bytes apart.
pub fn dedupe_hash(history_key: &[u8; KEY_LEN], kind: u8, content: &[u8]) -> i64 {
    let key = derive(history_key, label::DEDUPE);
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_slice()).expect("HMAC takes keys of any length");
    mac.update(&[kind]);
    mac.update(content);
    let tag = mac.finalize().into_bytes();
    let mut head = [0; 8];
    head.copy_from_slice(&tag[..8]);
    i64::from_be_bytes(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Fixed keys, so the bytes below can be pinned. They protect nothing.
    fn recipient() -> SecretKey {
        SecretKey::from_slice(&[0x11; 32]).unwrap()
    }

    fn ephemeral() -> SecretKey {
        SecretKey::from_slice(&[0x22; 32]).unwrap()
    }

    #[test]
    fn pins_the_stored_formats() {
        // Every value below was computed independently, with CryptoKit (the
        // framework the Secure Enclave is used through), on software keys.
        // If this test breaks, a change would silently make the existing
        // histories unreadable: add a new format and a migration instead.
        let recipient = recipient();
        let public = public_key_of(&recipient).unwrap();
        assert_eq!(
            hex(&public),
            "040217e617f0b6443928278f96999e69a23a4f2c152bdf6d6cdf66e5b80282d4ed\
             194a7debcb97712d2dda3ca85aa8765a56f45fc758599652f2897c65306e5794"
        );

        // ECIES: ephemeral public key (65) || nonce (12) || ciphertext + tag.
        let wrapped = ecies_wrap_with(
            &decode_public(&public).unwrap(),
            &ephemeral(),
            [0x33; 12],
            label::ENTRY_KEY_ENCLAVE,
            &[0x44; 32],
        )
        .unwrap();
        assert_eq!(
            hex(&wrapped),
            "04d65a93977caa3d1b081852ff57a79e465f1660577304baead505dd3a48589cf3\
             50185e895372df6221ea3a137557e473fddb6755f05bd507c3c533fce9c91285\
             333333333333333333333333\
             9873a58a0b02763d368aba7e716eb4005e3ab5c09ca65b933214121fbc7f3160\
             b669695b7a078ec97e88da993eae1bd8"
        );
        assert_eq!(
            wrapped.len(),
            PUBLIC_KEY_LEN + NONCE_LEN + KEY_LEN + TAG_LEN
        );

        // What the Secure Enclave hands back for that blob: the x coordinate.
        let shared = agree(&recipient, ecies_ephemeral(&wrapped).unwrap()).unwrap();
        assert_eq!(
            hex(shared.as_slice()),
            "ccfc261f58193c98ca4ad4a53bbac6f0ee29bc4d48438090446908622ca79af6"
        );
        assert_eq!(
            ecies_unwrap(&wrapped, &shared, label::ENTRY_KEY_ENCLAVE)
                .unwrap()
                .as_slice(),
            [0x44; 32]
        );

        // Keys derived from the history key.
        let history_key = [0x55; 32];
        assert_eq!(
            hex(derive(&history_key, label::ENTRY_KEY_HISTORY).as_slice()),
            "c724234a12d02d816463d9b9334148359ac9d54a1364682735bcf4757f743620"
        );
        assert_eq!(
            hex(derive(&history_key, label::DEDUPE).as_slice()),
            "4dbe0946e5c15c7ac18a5329a308828634d6f6eac0405e0dc820d03467a9b1be"
        );
        // The dedupe hash: HMAC of the kind byte and the content, 8 bytes.
        assert_eq!(
            dedupe_hash(&history_key, 0, b"hello"),
            -4_829_118_188_983_629_105
        );
        assert_eq!(
            dedupe_hash(&history_key, 1, b"hello"),
            -6_831_005_001_191_728_230
        );

        // Sealed: nonce || ciphertext || tag, the label as associated data.
        assert_eq!(
            hex(&seal_with(
                &[0x66; 32],
                [0x77; 12],
                label::PAYLOAD,
                b"hello"
            )),
            "777777777777777777777777b56fc727a817ccd17b3f44d1ecd7b1b278b17342b7"
        );
        // A content key under the history key.
        let wrap_key = derive(&history_key, label::ENTRY_KEY_HISTORY);
        assert_eq!(
            hex(&seal_with(
                &wrap_key,
                [0x99; 12],
                label::ENTRY_KEY_HISTORY,
                &[0x88; 32]
            )),
            "99999999999999999999999955ff51fe4afd3c6e639da3730f86c75aa3e75b9b\
             2d0aa1f47c5b42a9df4dae38c49f5ec12c68dd9ebdb66ba411715991"
        );
        assert_eq!(
            unwrap_entry_key(
                &history_key,
                &seal_with(&wrap_key, [0x99; 12], label::ENTRY_KEY_HISTORY, &[0x88; 32])
            )
            .unwrap()
            .as_slice(),
            [0x88; 32]
        );
    }

    #[test]
    fn the_purposes_are_all_different() {
        let labels = [
            label::HISTORY_KEY,
            label::ENTRY_KEY_ENCLAVE,
            label::ENTRY_KEY_HISTORY,
            label::DEDUPE,
            label::PAYLOAD,
            label::IMAGE,
        ];
        let distinct: std::collections::HashSet<_> = labels.iter().collect();
        assert_eq!(distinct.len(), labels.len());
    }

    #[test]
    fn wrapping_to_a_public_key_opens_with_its_private_key_only() {
        let owner = generate_secret_key().unwrap();
        let stranger = generate_secret_key().unwrap();
        let public = public_key_of(&owner).unwrap();
        let wrapped = ecies_wrap(&public, label::HISTORY_KEY, b"the history key").unwrap();
        let ephemeral = *ecies_ephemeral(&wrapped).unwrap();

        let right = agree(&owner, &ephemeral).unwrap();
        assert_eq!(
            ecies_unwrap(&wrapped, &right, label::HISTORY_KEY)
                .unwrap()
                .as_slice(),
            b"the history key"
        );
        // Another private key, another purpose, another bit: nothing opens.
        let wrong = agree(&stranger, &ephemeral).unwrap();
        assert_eq!(
            ecies_unwrap(&wrapped, &wrong, label::HISTORY_KEY).err(),
            Some(Error::Decrypt)
        );
        assert_eq!(
            ecies_unwrap(&wrapped, &right, label::ENTRY_KEY_ENCLAVE).err(),
            Some(Error::Decrypt)
        );
        for index in [0, PUBLIC_KEY_LEN + 3, wrapped.len() - 1] {
            let mut altered = wrapped.clone();
            altered[index] ^= 1;
            let shared = agree(&owner, ecies_ephemeral(&altered).unwrap_or(&ephemeral))
                .unwrap_or_else(|_| right.clone());
            assert!(ecies_unwrap(&altered, &shared, label::HISTORY_KEY).is_err());
        }
    }

    #[test]
    fn every_wrap_is_different_even_for_the_same_input() {
        let public = public_key_of(&generate_secret_key().unwrap()).unwrap();
        let one = ecies_wrap(&public, label::HISTORY_KEY, b"same").unwrap();
        let two = ecies_wrap(&public, label::HISTORY_KEY, b"same").unwrap();
        assert_ne!(one, two);
        assert_ne!(
            ecies_ephemeral(&one).unwrap(),
            ecies_ephemeral(&two).unwrap()
        );
    }

    #[test]
    fn only_real_public_keys_are_wrapped_to() {
        let good = public_key_of(&recipient()).unwrap();
        assert!(is_public_key(&good));

        let mut off_curve = good;
        off_curve[64] ^= 1;
        let mut compressed = [0; PUBLIC_KEY_LEN];
        compressed[..33].copy_from_slice(&good[..33]);
        compressed[0] = 0x02 | (good[64] & 1);
        for bad in [
            &[][..],
            &good[..64],
            &[0; PUBLIC_KEY_LEN][..],
            &off_curve[..],
            &compressed[..],
        ] {
            assert!(!is_public_key(bad));
            assert_eq!(
                ecies_wrap(bad, label::HISTORY_KEY, b"x").err(),
                Some(Error::PublicKey)
            );
        }
    }

    #[test]
    fn a_blob_too_short_to_be_a_wrap_is_refused() {
        let too_short = [0_u8; PUBLIC_KEY_LEN + NONCE_LEN + TAG_LEN - 1];
        assert_eq!(ecies_ephemeral(&too_short).err(), Some(Error::Format));
        assert_eq!(
            ecies_unwrap(&too_short, &[0; KEY_LEN], label::HISTORY_KEY).err(),
            Some(Error::Format)
        );
        assert_eq!(
            open(&[1; KEY_LEN], b"", &[0; 27]).err(),
            Some(Error::Format)
        );
    }

    #[test]
    fn sealed_data_opens_with_its_key_and_its_label_only() {
        let key = [9; KEY_LEN];
        let sealed = seal(&key, label::PAYLOAD, b"some text").unwrap();
        assert_eq!(sealed.len(), NONCE_LEN + 9 + TAG_LEN);
        assert_eq!(
            open(&key, label::PAYLOAD, &sealed).unwrap().as_slice(),
            b"some text"
        );

        assert_eq!(
            open(&[8; KEY_LEN], label::PAYLOAD, &sealed).err(),
            Some(Error::Decrypt)
        );
        assert_eq!(
            open(&key, label::IMAGE, &sealed).err(),
            Some(Error::Decrypt)
        );
        for index in 0..sealed.len() {
            let mut altered = sealed.clone();
            altered[index] ^= 0x80;
            assert!(
                open(&key, label::PAYLOAD, &altered).is_err(),
                "byte {index}"
            );
        }
        // A new nonce each time.
        assert_ne!(sealed, seal(&key, label::PAYLOAD, b"some text").unwrap());
    }

    #[test]
    fn content_keys_wrapped_under_the_history_key_open_with_it_only() {
        let history_key = random_secret().unwrap();
        let entry_key = random_secret().unwrap();
        let wrapped = wrap_entry_key(&history_key, &entry_key).unwrap();

        assert_eq!(wrapped.len(), NONCE_LEN + KEY_LEN + TAG_LEN);
        assert_eq!(
            *unwrap_entry_key(&history_key, &wrapped).unwrap(),
            *entry_key
        );
        assert!(unwrap_entry_key(&random_secret().unwrap(), &wrapped).is_err());
        // Not a key wrapped to anything else.
        let other = seal(
            &derive(&history_key, label::DEDUPE),
            label::ENTRY_KEY_HISTORY,
            &*entry_key,
        )
        .unwrap();
        assert!(unwrap_entry_key(&history_key, &other).is_err());
    }

    #[test]
    fn the_dedupe_hash_depends_on_the_key_the_kind_and_the_content() {
        let one = [1; KEY_LEN];
        let two = [2; KEY_LEN];
        let hash = dedupe_hash(&one, 0, b"4815");
        assert_eq!(hash, dedupe_hash(&one, 0, b"4815"));
        assert_ne!(hash, dedupe_hash(&two, 0, b"4815"));
        assert_ne!(hash, dedupe_hash(&one, 1, b"4815"));
        assert_ne!(hash, dedupe_hash(&one, 0, b"4816"));
    }

    #[test]
    fn randomness_is_not_constant() {
        assert_ne!(random::<32>().unwrap(), random::<32>().unwrap());
        assert_ne!(*random_secret().unwrap(), *random_secret().unwrap());
    }
}
