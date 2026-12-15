//! DPAPI (`CryptProtectData`), which wraps secrets with a key tied to the
//! current Windows user. Used to protect the database key at rest.

use deskmate_core::crypto::KeyProtector;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;

/// Protects secrets for the current Windows user (DPAPI, current-user scope).
#[derive(Debug, Default, Clone, Copy)]
pub struct Dpapi;

impl KeyProtector for Dpapi {
    fn protect(&self, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
        let input = blob_for(secret)?;
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `input` points at `secret`, which outlives the call and is only
        // read. `output` is filled in by Windows and freed by `take_blob`.
        unsafe {
            CryptProtectData(
                &input,
                w!("Deskmate database key"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        Ok(take_blob(output))
    }

    fn unprotect(&self, wrapped: &[u8]) -> anyhow::Result<Vec<u8>> {
        let input = blob_for(wrapped)?;
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        Ok(take_blob(output))
    }
}

fn blob_for(data: &[u8]) -> anyhow::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len())?,
        // DPAPI never writes through the input pointer.
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Copies a DPAPI output blob into a Vec, wipes it, and frees it with `LocalFree`.
fn take_blob(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: on success DPAPI returns `cbData` valid bytes at `pbData`,
    // allocated with LocalAlloc; we copy and wipe them before freeing exactly once.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(blob.pbData, blob.cbData as usize);
        let copy = bytes.to_vec();
        bytes.fill(0);
        LocalFree(Some(HLOCAL(blob.pbData.cast())));
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let wrapped = Dpapi.protect(b"0123456789abcdef0123456789abcdef").unwrap();
        assert_ne!(wrapped.as_slice(), b"0123456789abcdef0123456789abcdef");
        assert_eq!(
            Dpapi.unprotect(&wrapped).unwrap(),
            b"0123456789abcdef0123456789abcdef"
        );
        assert!(Dpapi.unprotect(b"garbage").is_err());
    }
}
