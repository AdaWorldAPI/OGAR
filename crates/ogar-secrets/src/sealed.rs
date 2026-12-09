//! A [`CredentialProvider`] that keeps every secret sealed with
//! XChaCha20-Poly1305 (`ogar-encryption`) under one key-encryption key.
//!
//! For deployments without an external vault. Each stored blob is
//!
//! ```text
//! offset  len  field
//!  0       4   magic   = b"OGSS"
//!  4       1   version = 1
//!  5      24   nonce   (fresh from the OS CSPRNG per seal)
//! 29       …   ciphertext ‖ 16-byte Poly1305 tag
//! ```
//!
//! The associated data is `"ogar-secrets sealed v1\0" ‖ path ‖ "\0" ‖ version`,
//! so a blob opens only at the path and version it was sealed for: moving a
//! tenant's blob under another tenant's path, or relabelling v1 as v2, fails
//! the tag and the fetch answers [`ProviderError::Integrity`].
//!
//! The blobs may be stored anywhere (a file, a database column, a Lance row);
//! [`SealedProvider::blobs`] and [`SealedProvider::with_blob`] move them in and
//! out. The key-encryption key is the one secret the deployment must protect;
//! it is held in a zeroizing buffer and never printed.

use std::collections::BTreeMap;
use std::fmt;

use ogar_encryption::aead::{NONCE_LEN, open_with_key, seal_with_key};
use zeroize::Zeroizing;

use crate::{CredentialMaterial, CredentialProvider, ProviderError, Redacted, SecretPath};

const MAGIC: &[u8; 4] = b"OGSS";
const VERSION: u8 = 1;
const HEADER: usize = 4 + 1 + NONCE_LEN;

/// Sealing failed (no randomness, or the cipher refused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealError;

fn aad(path: &str, version: u32) -> Vec<u8> {
    let mut a = Vec::with_capacity(32 + path.len());
    a.extend_from_slice(b"ogar-secrets sealed v1\0");
    a.extend_from_slice(path.as_bytes());
    a.push(0);
    a.extend_from_slice(&version.to_le_bytes());
    a
}

/// Seal `plaintext` for `path` at `version` under `kek`.
///
/// # Errors
///
/// [`SealError`] when the OS CSPRNG or the cipher fails.
pub fn seal(
    kek: &[u8; 32],
    path: &str,
    version: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>, SealError> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce).map_err(|_| SealError)?;
    let ct = seal_with_key(kek, &nonce, &aad(path, version), plaintext).map_err(|_| SealError)?;
    let mut blob = Vec::with_capacity(HEADER + ct.len());
    blob.extend_from_slice(MAGIC);
    blob.push(VERSION);
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    Ok(blob)
}

fn open(kek: &[u8; 32], path: &str, version: u32, blob: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if blob.len() < HEADER || &blob[..4] != MAGIC || blob[4] != VERSION {
        return None;
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&blob[5..HEADER]);
    open_with_key(kek, &nonce, &aad(path, version), &blob[HEADER..])
        .ok()
        .map(Zeroizing::new)
}

/// Secrets sealed at rest; opened only on fetch.
pub struct SealedProvider {
    kek: Zeroizing<[u8; 32]>,
    blobs: BTreeMap<(String, u32), Vec<u8>>,
}

impl fmt::Debug for SealedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedProvider")
            .field("kek", &"[redacted]")
            .field("blobs", &self.blobs.len())
            .finish()
    }
}

impl SealedProvider {
    /// An empty store under `kek`.
    #[must_use]
    pub fn new(kek: [u8; 32]) -> Self {
        Self {
            kek: Zeroizing::new(kek),
            blobs: BTreeMap::new(),
        }
    }

    /// Seal and store `secret` at `path`, `version`.
    ///
    /// # Errors
    ///
    /// [`SealError`] when sealing fails.
    pub fn put(&mut self, path: &str, version: u32, secret: &str) -> Result<(), SealError> {
        let blob = seal(&self.kek, path, version, secret.as_bytes())?;
        self.blobs.insert((path.to_string(), version), blob);
        Ok(())
    }

    /// Load a blob sealed earlier (from a file or a database).
    #[must_use]
    pub fn with_blob(mut self, path: &str, version: u32, blob: Vec<u8>) -> Self {
        self.blobs.insert((path.to_string(), version), blob);
        self
    }

    /// The stored blobs, for persisting. They are ciphertext only.
    pub fn blobs(&self) -> impl Iterator<Item = (&str, u32, &[u8])> {
        self.blobs
            .iter()
            .map(|((p, v), b)| (p.as_str(), *v, b.as_slice()))
    }
}

impl CredentialProvider for SealedProvider {
    fn fetch(
        &self,
        path: &SecretPath,
        version: Option<u32>,
    ) -> Result<CredentialMaterial, ProviderError> {
        let p = path.as_str();
        let mut versions = self
            .blobs
            .range((p.to_string(), 0)..=(p.to_string(), u32::MAX))
            .peekable();
        if versions.peek().is_none() {
            return Err(ProviderError::NotFound);
        }
        let (v, blob) = match version {
            Some(v) => (
                v,
                self.blobs
                    .get(&(p.to_string(), v))
                    .ok_or(ProviderError::VersionNotFound)?,
            ),
            None => versions
                .last()
                .map(|((_, v), b)| (*v, b))
                .ok_or(ProviderError::NotFound)?,
        };
        let mut plain = open(&self.kek, p, v, blob).ok_or(ProviderError::Integrity)?;
        // Move the buffer out instead of copying it, so there is never a
        // second plaintext copy. From here until the material is dropped the
        // bytes sit under a zeroizing owner: the `String` reuses the same
        // allocation, and a buffer rejected as UTF-8 is handed back and wiped.
        let secret = match String::from_utf8(std::mem::take(&mut *plain)) {
            Ok(s) => Zeroizing::new(s),
            Err(e) => {
                drop(Zeroizing::new(e.into_bytes()));
                return Err(ProviderError::Integrity);
            }
        };
        Ok(CredentialMaterial {
            version: v,
            secret: Redacted::new(secret),
        })
    }
}
