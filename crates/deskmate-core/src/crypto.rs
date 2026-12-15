//! The database key and how it is protected at rest.
//!
//! Deskmate's database is encrypted as a whole (SQLCipher). Its key is 32 random
//! bytes, stored in `deskmate.key` only after being wrapped by a [`KeyProtector`]:
//! on Windows that is DPAPI (current-user scope), implemented in `deskmate-platform`.
//!
//! What this protects against: other Windows users on the same PC, someone copying
//! the files to another machine, and backups. It does **not** protect against
//! malware running as the same user, which can unwrap the key just like Deskmate.

use std::fmt;
use std::path::Path;

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::fsutil::write_atomic;

/// Wraps and unwraps secrets so they can be stored on disk.
pub trait KeyProtector: Send + Sync {
    fn protect(&self, secret: &[u8]) -> anyhow::Result<Vec<u8>>;
    fn unprotect(&self, wrapped: &[u8]) -> anyhow::Result<Vec<u8>>;
}

/// File header for `deskmate.key`: magic + format version.
const KEY_FILE_MAGIC: &[u8; 4] = b"DMK1";

/// A 256-bit database key. Wiped from memory when dropped; never printed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct DbKey([u8; 32]);

impl DbKey {
    pub fn generate() -> anyhow::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
        Ok(Self(bytes))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Loads the key from `path`, or creates and saves a new one if the file doesn't exist.
    ///
    /// Returns `(key, created)`.
    pub fn load_or_create(
        path: &Path,
        protector: &dyn KeyProtector,
    ) -> anyhow::Result<(Self, bool)> {
        match std::fs::read(path) {
            Ok(bytes) => Ok((Self::decode(&bytes, protector)?, false)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                let mut file = KEY_FILE_MAGIC.to_vec();
                file.extend(protector.protect(key.as_bytes())?);
                write_atomic(path, &file)?;
                Ok((key, true))
            }
            Err(e) => Err(e.into()),
        }
    }

    fn decode(bytes: &[u8], protector: &dyn KeyProtector) -> anyhow::Result<Self> {
        let wrapped = bytes
            .strip_prefix(KEY_FILE_MAGIC.as_slice())
            .ok_or_else(|| anyhow::anyhow!("key file has an unknown format"))?;
        let mut secret = protector.unprotect(wrapped)?;
        let result = <[u8; 32]>::try_from(secret.as_slice())
            .map(Self)
            .map_err(|_| anyhow::anyhow!("key file holds a key of the wrong length"));
        secret.zeroize();
        result
    }

    /// The key in SQLCipher's raw-key form (64 hex digits), wiped on drop.
    pub(crate) fn to_hex(&self) -> zeroize::Zeroizing<String> {
        let mut s = zeroize::Zeroizing::new(String::with_capacity(64));
        for b in self.0 {
            use std::fmt::Write;
            let _ = write!(s, "{b:02x}");
        }
        s
    }
}

impl fmt::Debug for DbKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DbKey(<redacted>)")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// XOR "protection" for tests only.
    pub struct TestProtector(pub u8);

    impl KeyProtector for TestProtector {
        fn protect(&self, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
            Ok(secret.iter().map(|b| b ^ self.0).collect())
        }
        fn unprotect(&self, wrapped: &[u8]) -> anyhow::Result<Vec<u8>> {
            self.protect(wrapped)
        }
    }

    #[test]
    fn creates_then_reloads_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deskmate.key");
        let (k1, created) = DbKey::load_or_create(&path, &TestProtector(0x5A)).unwrap();
        assert!(created);
        let on_disk = std::fs::read(&path).unwrap();
        assert!(on_disk.starts_with(b"DMK1"));
        assert_ne!(
            &on_disk[4..],
            k1.as_bytes(),
            "key must not be stored in the clear"
        );
        let (k2, created) = DbKey::load_or_create(&path, &TestProtector(0x5A)).unwrap();
        assert!(!created);
        assert_eq!(k1, k2);
    }

    #[test]
    fn rejects_bad_key_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deskmate.key");
        std::fs::write(&path, b"XXXX1234").unwrap();
        assert!(DbKey::load_or_create(&path, &TestProtector(1)).is_err());
        std::fs::write(&path, b"DMK1short").unwrap();
        assert!(DbKey::load_or_create(&path, &TestProtector(1)).is_err());
    }

    #[test]
    fn debug_does_not_leak() {
        let k = DbKey::from_bytes([7; 32]);
        assert_eq!(format!("{k:?}"), "DbKey(<redacted>)");
        assert_eq!(k.to_hex().len(), 64);
    }
}
