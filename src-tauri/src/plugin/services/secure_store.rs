//! User-bound secure storage for module credentials.
//!
//! The Yandex Music token is encrypted with Windows DPAPI before it is written
//! to the application data directory. The key is derived by Windows from the
//! current user profile, so another account on the same machine cannot read
//! the token. No secret is ever written in plain text or sent to the log.

use std::path::Path;

use crate::core::error::{AppError, AppResult};

/// Reads and decrypts a blob. Missing or unreadable data means "no token".
pub fn read(path: &Path) -> Option<Vec<u8>> {
    let encrypted = std::fs::read(path).ok()?;
    match unprotect(&encrypted) {
        Ok(data) => Some(data),
        Err(_) => {
            // A token from another user or a damaged file is useless here.
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

/// Encrypts and atomically replaces a blob.
pub fn write(path: &Path, data: &[u8]) -> AppResult<()> {
    let encrypted = protect(data)
        .map_err(|err| AppError::Config(format!("cannot protect the module credential: {err}")))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, encrypted)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Removes the stored blob.
pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(windows)]
fn protect(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let description: Vec<u16> = "EWO HUB module credential\0".encode_utf16().collect();
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &input,
            description.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(bytes)
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(bytes)
}

#[cfg(not(windows))]
fn protect(_data: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "DPAPI is available on Windows only",
    ))
}

#[cfg(not(windows))]
fn unprotect(_data: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "DPAPI is available on Windows only",
    ))
}
