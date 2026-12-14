//! Encryption for secrets kept in the data folder.
//!
//! One random 256-bit key lives in the OS credential store (Credential Manager on
//! Windows). Files are sealed with ChaCha20-Poly1305 under that key.
//!
//! Only the key goes in the store, not the files: Windows caps a credential at
//! 2560 bytes and an account file (tokens plus an RSA key) is bigger than that.
//!
//! Copying the data folder to another computer or user does not copy the key, so
//! sealed files there can't be opened and those accounts have to sign in again.

use std::sync::Mutex;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};

const SERVICE: &str = "MVMCC";
const NONCE_LEN: usize = 12;

#[derive(Clone)]
pub struct Key([u8; 32]);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    pub fn generate() -> Self {
        Self(ChaCha20Poly1305::generate_key(&mut OsRng).into())
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(&self.0.into())
    }
}

/// The data folder's key, created on first use. Cached after the first success.
pub fn key() -> Result<Key, String> {
    // One lock around get-or-create, so two threads can't each create a key and
    // leave files sealed under the one that lost.
    static CACHE: Mutex<Option<Key>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(key) = cache.as_ref() {
        return Ok(key.clone());
    }
    let entry = keyring::Entry::new(SERVICE, &entry_user()).map_err(store_error)?;
    let key = load_or_create(&entry)?;
    *cache = Some(key.clone());
    Ok(key)
}

/// `MVMCC_HOME` folders (tests, screenshots, portable copies) get their own key, so
/// they never touch the real one.
fn entry_user() -> String {
    match std::env::var_os("MVMCC_HOME") {
        Some(_) => format!("account-key@{}", crate::store::data_dir().display()),
        None => "account-key".to_string(),
    }
}

fn load_or_create(entry: &keyring::Entry) -> Result<Key, String> {
    match entry.get_password() {
        Ok(text) => match parse_key(&text) {
            Ok(key) => Ok(key),
            // Nothing sealed under a damaged key can be opened anyway: start a new one, and
            // the accounts sign in again.
            Err(_) => {
                log::warn!("the stored account key is damaged; making a new one");
                create(entry)
            }
        },
        Err(keyring::Error::NoEntry) => create(entry),
        Err(err) => Err(store_error(err)),
    }
}

fn create(entry: &keyring::Entry) -> Result<Key, String> {
    let key = Key::generate();
    entry
        .set_password(&STANDARD.encode(key.0))
        .map_err(store_error)?;
    Ok(key)
}

fn parse_key(text: &str) -> Result<Key, String> {
    let damaged = || "the stored account key is damaged".to_string();
    let bytes = STANDARD.decode(text.trim()).map_err(|_| damaged())?;
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| damaged())?;
    Ok(Key(bytes))
}

fn store_error(err: keyring::Error) -> String {
    format!("the system credential store is unavailable ({err})")
}

/// Encrypts `plaintext`. `context` is authenticated but not stored: opening needs
/// the same value, so a sealed blob can't be moved to another account's file.
pub fn seal(key: &Key, plaintext: &[u8], context: &[u8]) -> Vec<u8> {
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let payload = Payload {
        msg: plaintext,
        aad: context,
    };
    let sealed = key
        .cipher()
        .encrypt(&nonce, payload)
        .expect("ChaCha20-Poly1305 encryption of an in-memory buffer cannot fail");
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

pub fn open(key: &Key, sealed: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() < NONCE_LEN {
        return Err("sealed data is too short".into());
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    key.cipher()
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: context,
            },
        )
        .map_err(|_| "sealed data could not be opened with this computer's key".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_stored_key_is_refused_and_a_good_one_is_read() {
        let key = Key::generate();
        assert_eq!(parse_key(&STANDARD.encode(key.0)).unwrap().0, key.0);
        assert!(parse_key("not base64 !").is_err());
        assert!(parse_key(&STANDARD.encode([1u8; 16])).is_err());
        assert!(parse_key("").is_err());
    }

    #[test]
    fn seal_round_trips() {
        let key = Key::generate();
        let sealed = seal(&key, b"refresh-token", b"abc");
        assert_eq!(open(&key, &sealed, b"abc").unwrap(), b"refresh-token");
    }

    #[test]
    fn sealed_bytes_hide_the_plaintext_and_differ_each_time() {
        let key = Key::generate();
        let a = seal(&key, b"refresh-token", b"");
        let b = seal(&key, b"refresh-token", b"");
        assert_ne!(a, b);
        assert!(!a.windows(13).any(|w| w == b"refresh-token"));
    }

    #[test]
    fn open_rejects_wrong_key_context_or_tampering() {
        let key = Key::generate();
        let sealed = seal(&key, b"secret", b"abc");
        assert!(open(&Key::generate(), &sealed, b"abc").is_err());
        assert!(open(&key, &sealed, b"other").is_err());
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(open(&key, &tampered, b"abc").is_err());
        assert!(open(&key, &sealed[..5], b"abc").is_err());
    }

    /// Uses the real OS credential store. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "touches the OS credential store"]
    fn credential_store_keeps_the_key() {
        let user = format!("test-{}", std::process::id());
        let entry = keyring::Entry::new(SERVICE, &user).unwrap();
        let _ = entry.delete_credential();
        let first = load_or_create(&entry).unwrap();
        let again = load_or_create(&keyring::Entry::new(SERVICE, &user).unwrap()).unwrap();
        entry.delete_credential().unwrap();
        assert_eq!(first.0, again.0);
    }
}
