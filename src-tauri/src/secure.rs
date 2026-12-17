use crate::i18n::{Message as M, Text as T};
use zeroize::Zeroize;
// Saved logins are sealed with Windows DPAPI (current-user scope): only this Windows
// account on this PC can open them, and copying the files elsewhere is useless.

const ENTROPY: &[u8] = b"kr.argos.tokenusage/accounts/v1";

pub fn wipe_bytes(buf: &mut [u8]) {
    buf.zeroize();
}

pub fn wipe_string(s: &mut String) {
    s.zeroize();
}

/// Recursively wipe all string values inside a `serde_json::Value` tree.
pub fn wipe_value(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) => wipe_string(s),
        serde_json::Value::Array(items) => {
            for item in items {
                wipe_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for value in map.values_mut() {
                wipe_value(value);
            }
        }
        _ => {}
    }
}

/// Encrypt sensitive bytes in process memory (e.g., short-lived decrypted credential caches).
#[cfg(windows)]
pub fn protect_memory(plaintext: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectMemory, CRYPTPROTECTMEMORY_BLOCK_SIZE, CRYPTPROTECTMEMORY_SAME_PROCESS,
    };
    let len = u32::try_from(plaintext.len()).ok()?;
    let block = CRYPTPROTECTMEMORY_BLOCK_SIZE as usize;
    let raw_len = 4usize.checked_add(plaintext.len())?;
    let padded_len = raw_len.div_ceil(block).checked_mul(block)?;
    let padded_u32 = u32::try_from(padded_len).ok()?;
    let mut buf = vec![0u8; padded_len];
    buf[..4].copy_from_slice(&len.to_le_bytes());
    buf[4..4 + plaintext.len()].copy_from_slice(plaintext);
    let ok = unsafe {
        CryptProtectMemory(
            buf.as_mut_ptr().cast(),
            padded_u32,
            CRYPTPROTECTMEMORY_SAME_PROCESS,
        )
    };
    if ok != 0 {
        Some(buf)
    } else {
        wipe_bytes(&mut buf);
        None
    }
}

#[cfg(windows)]
pub fn unprotect_memory(protected: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectMemory, CRYPTPROTECTMEMORY_BLOCK_SIZE, CRYPTPROTECTMEMORY_SAME_PROCESS,
    };
    let block = CRYPTPROTECTMEMORY_BLOCK_SIZE as usize;
    if protected.is_empty() || !protected.len().is_multiple_of(block) {
        return None;
    }
    let len_u32 = u32::try_from(protected.len()).ok()?;
    let mut buf = protected.to_vec();
    let ok =
        unsafe { CryptUnprotectMemory(buf.as_mut_ptr().cast(), len_u32, CRYPTPROTECTMEMORY_SAME_PROCESS) };
    if ok == 0 {
        wipe_bytes(&mut buf);
        return None;
    }
    let orig_len = u32::from_le_bytes(buf[..4].try_into().ok()?) as usize;
    if 4usize.checked_add(orig_len).is_none_or(|end| end > buf.len()) {
        wipe_bytes(&mut buf);
        return None;
    }
    let out = buf[4..4 + orig_len].to_vec();
    wipe_bytes(&mut buf);
    Some(out)
}

#[cfg(not(windows))]
pub fn protect_memory(plaintext: &[u8]) -> Option<Vec<u8>> {
    Some(plaintext.to_vec())
}

#[cfg(not(windows))]
pub fn unprotect_memory(protected: &[u8]) -> Option<Vec<u8>> {
    Some(protected.to_vec())
}

/// True when Windows reports that the target filesystem (e.g., FAT32/exFAT/some SMB shares)
/// does not support NTFS ACLs.
#[cfg(windows)]
pub(crate) fn is_acl_unsupported(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(1 | 50 | 87))
}

#[cfg(not(windows))]
pub(crate) fn is_acl_unsupported(_err: &std::io::Error) -> bool {
    false
}

#[cfg(windows)]
mod imp {
    use super::ENTROPY;
    use super::{M, T};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{LocalFree, HLOCAL},
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };

    fn blob(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB, M> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len()).map_err(|_| T::EncryptionTooLarge)?,
            pbData: data.as_ptr().cast_mut(),
        })
    }
    unsafe fn take(out: CRYPT_INTEGER_BLOB, wipe: bool) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let v = slice.to_vec();
        if wipe {
            super::wipe_bytes(slice);
        }
        LocalFree(out.pbData as HLOCAL);
        v
    }

    pub fn seal(data: &[u8]) -> Result<Vec<u8>, M> {
        let (input, entropy) = (blob(data)?, blob(ENTROPY)?);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(M::encryption_failed(std::io::Error::last_os_error()));
        }
        Ok(unsafe { take(out, false) })
    }

    pub fn unseal(data: &[u8]) -> Result<Vec<u8>, M> {
        let (input, entropy) = (blob(data)?, blob(ENTROPY)?);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(T::CannotUnseal.into());
        }
        Ok(unsafe { take(out, true) })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{M, T};
    pub fn seal(_data: &[u8]) -> Result<Vec<u8>, M> {
        Err(T::WindowsSavingOnly.into())
    }
    pub fn unseal(_data: &[u8]) -> Result<Vec<u8>, M> {
        Err(T::WindowsSavingOnly.into())
    }
}

pub use imp::{seal, unseal};

#[cfg(windows)]
fn wide_path(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Keep the self-relative, DWORD-aligned descriptor (ordered ACEs and DACL control bits).
#[cfg(windows)]
pub(crate) fn login_dacl(path: &std::path::Path) -> std::io::Result<Option<Vec<u32>>> {
    use std::{io, ptr};
    use windows_sys::Win32::{Foundation::ERROR_INSUFFICIENT_BUFFER, Security::*};
    let source = wide_path(path);
    let mut needed = 0;
    unsafe {
        GetFileSecurityW(
            source.as_ptr(),
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            0,
            &mut needed,
        );
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::NotFound {
            return Ok(None);
        }
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        // Security descriptors require DWORD alignment.
        let mut descriptor = vec![0u32; (needed as usize).div_ceil(4)];
        let sd = descriptor.as_mut_ptr().cast();
        if GetFileSecurityW(
            source.as_ptr(),
            DACL_SECURITY_INFORMATION,
            sd,
            needed,
            &mut needed,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(descriptor))
    }
}

#[cfg(windows)]
pub(crate) fn apply_login_dacl(descriptor: &[u32], staging: &std::path::Path) -> std::io::Result<()> {
    use std::io;
    use windows_sys::Win32::Security::*;
    let sd = descriptor.as_ptr().cast_mut().cast();
    unsafe {
        let (mut control, mut revision) = (0, 0);
        if GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0 {
            return Err(io::Error::last_os_error());
        }
        let protection = if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        if SetFileSecurityW(
            wide_path(staging).as_ptr(),
            DACL_SECURITY_INFORMATION | protection,
            sd,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Apply a protected current-user-only DACL when creating a credential file from scratch
/// (e.g. restore after logout where no existing file DACL can be copied).
#[cfg(windows)]
pub(crate) fn apply_default_login_dacl(staging: &std::path::Path) -> std::io::Result<()> {
    use std::{io, mem::size_of, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE},
        Security::{
            AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, IsValidSid, SetFileSecurityW, SetSecurityDescriptorControl,
            SetSecurityDescriptorDacl, TokenUser, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION,
            DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_DESCRIPTOR,
            SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::FILE_ALL_ACCESS,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    // Win32 `SECURITY_DESCRIPTOR_REVISION` (winnt.h).
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    struct TokenHandle(HANDLE);
    impl Drop for TokenHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let mut raw_token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = TokenHandle(raw_token);

        let mut needed = 0u32;
        GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut needed);
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || needed == 0 {
            return Err(err);
        }

        // QWORD-aligned buffer for TOKEN_USER and trailing SID bytes.
        let mut token_buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
        if GetTokenInformation(
            token.0,
            TokenUser,
            token_buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user_sid = (*token_buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if user_sid.is_null() || IsValidSid(user_sid) == 0 {
            return Err(io::Error::other(M::from(T::UserSidUnavailable)));
        }

        let sid_len = GetLengthSid(user_sid) as usize;
        let acl_size = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid_len;
        let acl_dwords = acl_size.div_ceil(size_of::<u32>());
        let acl_bytes = u32::try_from(acl_dwords * size_of::<u32>())
            .map_err(|_| io::Error::other(M::from(T::InvalidAclSize)))?;
        let mut acl_buf = vec![0u32; acl_dwords];
        let acl_ptr = acl_buf.as_mut_ptr().cast();

        if InitializeAcl(acl_ptr, acl_bytes, ACL_REVISION) == 0 {
            return Err(io::Error::last_os_error());
        }
        if AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, user_sid) == 0 {
            return Err(io::Error::last_os_error());
        }

        let mut sd: SECURITY_DESCRIPTOR = std::mem::zeroed();
        let sd_ptr = (&mut sd as *mut SECURITY_DESCRIPTOR).cast();
        if InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) == 0 {
            return Err(io::Error::last_os_error());
        }
        if SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        if SetSecurityDescriptorControl(sd_ptr, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0 {
            return Err(io::Error::last_os_error());
        }
        if SetFileSecurityW(
            wide_path(staging).as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd_ptr,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Serialize Windows Credential Manager writes/deletes against concurrent reads in this
/// process. Windows LSASS can lose or serve stale `CRED_PERSIST_LOCAL_MACHINE` updates when
/// a cache-missing `CredReadW` overlaps with `CredWriteW`/`CredDeleteW`.
#[cfg(windows)]
pub(crate) fn wincred_lock() -> &'static std::sync::RwLock<()> {
    static LOCK: std::sync::OnceLock<std::sync::RwLock<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::RwLock::new(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe_helpers_zero_bytes_and_strings() {
        let mut buf = b"secret-bytes".to_vec();
        wipe_bytes(&mut buf);
        assert!(buf.iter().all(|&b| b == 0));

        let mut text = String::from("secret-token");
        let len = text.len();
        wipe_string(&mut text);
        assert!(text.is_empty());
        assert!(text.capacity() >= len);
        // Derive the pointer after `wipe_string` so Stacked Borrows provenance stays valid.
        let remaining = unsafe { std::slice::from_raw_parts(text.as_ptr(), len) };
        assert!(remaining.iter().all(|&b| b == 0));
    }

    #[cfg(windows)]
    #[test]
    fn default_login_dacl_protects_newly_created_file_for_current_user() {
        use windows_sys::Win32::Security::{
            AclSizeInformation, GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
            ACL, ACL_SIZE_INFORMATION, SE_DACL_PROTECTED,
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("restored-auth.json");
        std::fs::write(&file, b"initial").unwrap();
        apply_default_login_dacl(&file).unwrap();
        let sd = login_dacl(&file).unwrap().expect("DACL must exist");
        let sd_ptr = sd.as_ptr().cast_mut().cast();
        let (mut control, mut revision) = (0u16, 0u32);
        let ok = unsafe { GetSecurityDescriptorControl(sd_ptr, &mut control, &mut revision) };
        assert_ne!(ok, 0);
        assert_ne!(
            control & SE_DACL_PROTECTED,
            0,
            "default login DACL must be protected"
        );

        let (mut dacl_present, mut dacl_defaulted) = (0i32, 0i32);
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let got_dacl = unsafe {
            GetSecurityDescriptorDacl(sd_ptr, &mut dacl_present, &mut dacl_ptr, &mut dacl_defaulted)
        };
        assert_ne!(got_dacl, 0);
        assert_ne!(dacl_present, 0, "default login DACL must be present");
        assert!(!dacl_ptr.is_null(), "default login DACL must not be NULL");
        let mut size_info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        let got_info = unsafe {
            GetAclInformation(
                dacl_ptr.cast(),
                (&mut size_info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        assert_ne!(got_info, 0);
        assert_eq!(
            size_info.AceCount, 1,
            "default login DACL must contain only a single current-user ACE"
        );

        // Current user retains read/write/delete access.
        std::fs::write(&file, b"updated").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"updated");
        std::fs::remove_file(&file).unwrap();
    }
}
