//! What an executable says about itself: version information, its digital
//! signature, and whether it asks for administrator rights.

use deskmate_core::startup::{FileFacts, SignatureStatus};
use windows::Win32::Foundation::{FreeLibrary, HWND};
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW,
    LoadResource, LockResource, SizeofResource,
};
use windows::core::{HSTRING, PCWSTR};

/// `TRUST_E_NOSIGNATURE`: the file has no embedded signature.
const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;
/// `RT_MANIFEST`, and the resource id of an executable's own manifest.
const RT_MANIFEST: usize = 24;
const MANIFEST_ID: usize = 1;

/// Facts about the executable at `path`. Slow-ish (it checks the signature),
/// so callers should cache the result.
pub fn file_facts(path: &str) -> FileFacts {
    if !std::path::Path::new(path).is_file() {
        return FileFacts::default();
    }
    let (signature, signer) = signature(path);
    FileFacts {
        exists: true,
        description: version_string(path, "FileDescription"),
        company: version_string(path, "CompanyName"),
        signer,
        signature,
        requires_admin: requires_admin(path),
    }
}

/// One string from an executable's version information.
pub fn version_string(path: &str, name: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: the buffer is sized by GetFileVersionInfoSizeW and outlives every
    // pointer VerQueryValueW returns into it; lengths come from Windows.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs = vec!["040904B0".to_string(), "040904E4".to_string()];
        if VerQueryValueW(
            data.as_ptr().cast(),
            &HSTRING::from(r"\VarFileInfo\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && len >= 4
        {
            let pair = std::slice::from_raw_parts(ptr.cast::<u16>(), 2);
            langs.insert(0, format!("{:04X}{:04X}", pair[0], pair[1]));
        }
        for lang in langs {
            let key = HSTRING::from(format!(r"\StringFileInfo\{lang}\{name}"));
            if VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() && len > 0 {
                let text = std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize);
                let end = text.iter().position(|u| *u == 0).unwrap_or(text.len());
                let s = String::from_utf16_lossy(&text[..end]).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }
}

/// Checks the file's embedded signature (offline: no revocation lookups) and
/// reads the signer's name.
fn signature(path: &str) -> (SignatureStatus, Option<String>) {
    let wide = HSTRING::from(path);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `file` are valid for both calls; the state data
    // Windows keeps between VERIFY and CLOSE is released by CLOSE. The signer
    // and certificate pointers are only read before CLOSE.
    unsafe {
        let result = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
        let mut signer = None;
        if !data.hWVTStateData.is_invalid() {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !provider.is_null() {
                let sgnr = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
                if !sgnr.is_null() && (*sgnr).csCertChain > 0 && !(*sgnr).pasCertChain.is_null() {
                    let cert = (*(*sgnr).pasCertChain).pCert;
                    if !cert.is_null() {
                        let mut buf = [0u16; 256];
                        let len = CertGetNameStringW(
                            cert,
                            CERT_NAME_SIMPLE_DISPLAY_TYPE,
                            0,
                            None,
                            Some(&mut buf),
                        );
                        if len > 1 {
                            signer = Some(String::from_utf16_lossy(&buf[..len as usize - 1]));
                        }
                    }
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
        let status = match result {
            0 => SignatureStatus::Valid,
            TRUST_E_NOSIGNATURE => SignatureStatus::Unsigned,
            _ if signer.is_some() => SignatureStatus::Invalid,
            _ => SignatureStatus::Unsigned,
        };
        (status, signer)
    }
}

/// Whether the executable's manifest asks to run as administrator. Windows
/// won't start such programs from a Run key, and Deskmate can't delay them.
fn requires_admin(path: &str) -> bool {
    // SAFETY: the file is loaded as data only (no code runs); the resource
    // pointer is read within its reported size before the module is freed.
    unsafe {
        let Ok(module) = LoadLibraryExW(
            &HSTRING::from(path),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        ) else {
            return false;
        };
        let mut found = false;
        let res = FindResourceW(
            Some(module),
            PCWSTR(MANIFEST_ID as *const u16),
            PCWSTR(RT_MANIFEST as *const u16),
        );
        if !res.is_invalid()
            && let Ok(handle) = LoadResource(Some(module), res)
        {
            let size = SizeofResource(Some(module), res) as usize;
            let ptr = LockResource(handle).cast::<u8>();
            if !ptr.is_null() && size > 0 {
                let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, size));
                found = text.contains("requireAdministrator");
            }
        }
        let _ = FreeLibrary(module);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_about_files() {
        let missing = file_facts(r"C:\no\such\file.exe");
        assert!(!missing.exists);
        let exe = std::env::current_exe().unwrap().display().to_string();
        let ours = file_facts(&exe);
        assert!(ours.exists);
        assert!(!ours.requires_admin);
        // Test builds aren't signed.
        assert_ne!(ours.signature, SignatureStatus::Valid);
        let notepad = deskmate_core::startup::split_command(&crate::startup::expand_env(
            r"%SystemRoot%\system32\notepad.exe",
        ))
        .0;
        assert!(file_facts(&notepad).exists);
    }
}
