use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::storage::{app_data_dir, write_atomic};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct CorpoToken {
    endpoint: String,
    token: String,
}

pub fn read_corpo_token(endpoint: &str) -> Result<Option<String>, String> {
    let path = token_file()?;
    let saved = load_corpo_token(&path)?;
    Ok(saved
        .filter(|entry| entry.endpoint == endpoint)
        .map(|entry| entry.token))
}

pub fn remember_corpo_token(endpoint: &str, token: &str) -> Result<(), String> {
    let path = token_file()?;
    let value = serde_json::to_string(&CorpoToken {
        endpoint: endpoint.to_owned(),
        token: token.to_owned(),
    })
    .map_err(|error| error.to_string())?;
    save_member_token(&path, &value).map_err(|error| error.to_string())
}

pub fn forget_corpo_token(endpoint: &str) -> Result<(), String> {
    forget_corpo_token_at(&token_file()?, endpoint, None)
}

pub fn forget_matching_token(endpoint: &str, token: &str) -> Result<(), String> {
    forget_corpo_token_at(&token_file()?, endpoint, Some(token))
}

// Keep the game passphrase separate from both the member token and plain JSON settings.
fn telemetry_file() -> io::Result<PathBuf> {
    Ok(app_data_dir()?.join("star-citizen-telemetry.dat"))
}

pub fn read_telemetry_key() -> io::Result<Option<String>> {
    load_member_token(&telemetry_file()?)
}

pub fn remember_telemetry_key(key: &str) -> io::Result<()> {
    save_member_token(&telemetry_file()?, key)
}

pub fn forget_telemetry_key() -> io::Result<()> {
    delete_member_token(&telemetry_file()?)
}

fn token_file() -> Result<PathBuf, String> {
    Ok(app_data_dir()
        .map_err(|error| error.to_string())?
        .join("corpo-member-token.dat"))
}

fn forget_corpo_token_at(path: &Path, endpoint: &str, token: Option<&str>) -> Result<(), String> {
    if load_corpo_token(path)?.is_some_and(|entry| {
        entry.endpoint == endpoint && token.is_none_or(|expected| entry.token == expected)
    }) {
        delete_member_token(path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn load_corpo_token(path: &Path) -> Result<Option<CorpoToken>, String> {
    load_member_token(path)
        .map_err(|error| error.to_string())?
        .map(|value| serde_json::from_str(&value).map_err(|error| error.to_string()))
        .transpose()
}

fn load_member_token(path: &Path) -> io::Result<Option<String>> {
    match fs::read(path) {
        Ok(encrypted) => {
            let decrypted = transform_token(&encrypted, false)?;
            String::from_utf8(decrypted)
                .map(Some)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save_member_token(path: &Path, token: &str) -> io::Result<()> {
    let encrypted = transform_token(token.as_bytes(), true)?;
    write_atomic(path, &encrypted)
}

fn delete_member_token(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn transform_token(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;

    #[repr(C)]
    struct DataBlob {
        len: u32,
        bytes: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    let len = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Jeton trop volumineux."))?;
    let input = DataBlob {
        len,
        bytes: data.as_ptr().cast_mut(),
    };
    let mut output = DataBlob {
        len: 0,
        bytes: null_mut(),
    };

    // DPAPI reads the input and allocates the output. These flags and the empty entropy
    // match the Python client's member-token.dat and scope it to the current Windows user.
    let succeeded = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.bytes.is_null() {
        return Ok(Vec::new());
    }
    // A successful call returned a buffer of output.len bytes, owned by this caller.
    let result = unsafe {
        let result = std::slice::from_raw_parts(output.bytes, output.len as usize).to_vec();
        LocalFree(output.bytes.cast());
        result
    };
    Ok(result)
}

#[cfg(not(windows))]
fn transform_token(_data: &[u8], _encrypt: bool) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Le stockage chiffré du jeton exige Windows.",
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn persists_encrypted_token_and_removes_it() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("member-token.dat");
        let token = "jeton-de-test-dpapi-sans-secret";
        assert_eq!(load_member_token(&path)?, None);
        save_member_token(&path, token)?;
        let stored = fs::read(&path)?;
        assert!(
            !stored
                .windows(token.len())
                .any(|bytes| bytes == token.as_bytes())
        );
        assert_eq!(load_member_token(&path)?.as_deref(), Some(token));
        delete_member_token(&path)?;
        assert_eq!(load_member_token(&path)?, None);
        Ok(())
    }

    #[test]
    fn matching_token_removal_checks_both_deployment_and_token() -> Result<(), String> {
        let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
        let path = directory.path().join("corpo-member-token.dat");
        let saved = CorpoToken {
            endpoint: "https://example.test/exec".into(),
            token: "token-from-another-session".into(),
        };
        let contents = serde_json::to_string(&saved).map_err(|error| error.to_string())?;
        save_member_token(&path, &contents).map_err(|error| error.to_string())?;
        forget_corpo_token_at(&path, "https://unrelated.test/exec", Some(&saved.token))?;
        forget_corpo_token_at(&path, &saved.endpoint, Some("previous-token"))?;
        assert!(load_corpo_token(&path)?.is_some());
        forget_corpo_token_at(&path, &saved.endpoint, Some(&saved.token))?;
        assert!(load_corpo_token(&path)?.is_none());
        Ok(())
    }
}
