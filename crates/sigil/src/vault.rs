//! A device's saved state, sealed under a password.
//!
//! ```text
//! key   = PBKDF2-HMAC-SHA256(password, salt, 600 000 rounds) → 32 bytes
//! vault = u8 version · [16] salt · [12] nonce · AES-256-GCM(key, nonce, aad = version ‖ salt, state)
//! ```
//!
//! For keeping [`Device::save`](crate::Device::save) and
//! [`Group::save`](crate::Group::save) where the platform offers no secret
//! store (a browser's local storage). The password never leaves the device;
//! someone holding the vault and not the password has only an offline
//! guessing attack, slowed by the rounds.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use sha2::Sha256;

use crate::{Error, Result};

pub const VERSION: u8 = 1;
pub const ROUNDS: u32 = 600_000;

fn key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, ROUNDS, &mut out);
    out
}

/// Seal `state` under `password`. `random` is 28 fresh random bytes: the
/// salt, then the nonce.
pub fn seal(password: &str, state: &[u8], random: [u8; 28]) -> Vec<u8> {
    let (salt, nonce) = random.split_at(16);
    let cipher = Aes256Gcm::new_from_slice(&key(password, salt)).expect("32-byte key");
    let aad = [&[VERSION][..], salt].concat();
    let sealed = cipher.encrypt(Nonce::from_slice(nonce), Payload { msg: state, aad: &aad }).expect("state fits");
    [&[VERSION][..], salt, nonce, &sealed].concat()
}

/// Open a vault. A wrong password and a damaged vault look the same.
pub fn open(password: &str, vault: &[u8]) -> Result<Vec<u8>> {
    if vault.len() < 1 + 16 + 12 + 16 || vault[0] != VERSION {
        return Err(Error::Malformed("vault"));
    }
    let (salt, rest) = vault[1..].split_at(16);
    let (nonce, sealed) = rest.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(&key(password, salt)).expect("32-byte key");
    let aad = [&[VERSION][..], salt].concat();
    cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: sealed, aad: &aad }).map_err(|_| Error::Unauthentic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_with_the_password_only() {
        let v = seal("correct horse", b"device state", [7; 28]);
        assert_eq!(open("correct horse", &v).unwrap(), b"device state");
        assert_eq!(open("wrong horse", &v), Err(Error::Unauthentic));
        let mut bad = v.clone();
        bad[20] ^= 1;
        assert!(open("correct horse", &bad).is_err());
        assert_ne!(seal("correct horse", b"device state", [8; 28]), v, "fresh salt and nonce each time");
    }
}
