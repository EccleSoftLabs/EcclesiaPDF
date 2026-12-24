//! OS-backed secret protection, credential storage, and cryptographic random bytes.
//!
//! On Windows, [`protect_secret`] and [`unprotect_secret`] wrap Win32 DPAPI (`CryptProtectData` /
//! `CryptUnprotectData`) with per-domain entropy and an `"EXDPAPI1"` header, while
//! [`store_credential`], [`load_credential`], and [`delete_credential`] store per-user generic
//! secrets in Windows Credential Manager (`CredWriteW` / `CredReadW` / `CredDeleteW`).
//! [`fill_random`] draws cryptographic randomness directly from the operating system CSPRNG on
//! every supported platform.

/// Encrypts `plaintext` using the current OS user's protected secret store bound to
/// `domain_entropy`.
///
/// On Windows, uses Win32 DPAPI (`CryptProtectData` with `CRYPTPROTECT_UI_FORBIDDEN`) and prefixes
/// the output with the `"EXDPAPI1"` format header.
///
/// # Errors
///
/// Returns an error string if the input exceeds platform limits, the OS secret-protection API
/// fails, or secret protection is unavailable on this platform.
pub fn protect_secret(plaintext: &[u8], domain_entropy: &[u8]) -> Result<Vec<u8>, String> {
    imp::protect_secret(plaintext, domain_entropy)
}

/// Decrypts a blob previously returned by [`protect_secret`] with the matching `domain_entropy`.
///
/// On Windows, verifies the `"EXDPAPI1"` header, decrypts with Win32 DPAPI
/// (`CryptUnprotectData` with `CRYPTPROTECT_UI_FORBIDDEN`), and zeroizes temporary Win32
/// plaintext buffers before freeing them.
///
/// # Errors
///
/// Returns an error string if the header is invalid, `domain_entropy` does not match, the blob
/// was tampered with or created under another user profile, or secret protection is unavailable
/// on this platform.
pub fn unprotect_secret(blob: &[u8], domain_entropy: &[u8]) -> Result<Vec<u8>, String> {
    imp::unprotect_secret(blob, domain_entropy)
}

/// Persists `secret` under `target_name` in the OS per-user credential store.
///
/// On Windows, stores a `CRED_TYPE_GENERIC` entry with `CRED_PERSIST_LOCAL_MACHINE` via
/// `CredWriteW`, encoding `secret` as UTF-8 bytes.
///
/// # Errors
///
/// Returns an error string if `target_name` is empty or contains NUL characters, `secret` exceeds
/// platform limits, or the OS credential store rejects the write.
pub fn store_credential(target_name: &str, secret: &str) -> Result<(), String> {
    validate_target_name(target_name)?;
    imp::store_credential(target_name, secret)
}

/// Loads the UTF-8 secret stored under `target_name` from the OS per-user credential store.
///
/// Returns `Ok(None)` when no credential exists for `target_name`.
///
/// # Errors
///
/// Returns an error string if `target_name` is empty or contains NUL characters, the stored bytes
/// are not valid UTF-8, or the OS credential store returns an error other than not-found.
pub fn load_credential(target_name: &str) -> Result<Option<String>, String> {
    validate_target_name(target_name)?;
    imp::load_credential(target_name)
}

/// Deletes the credential stored under `target_name` from the OS per-user credential store.
///
/// Succeeds with `Ok(())` if the credential does not exist.
///
/// # Errors
///
/// Returns an error string if `target_name` is empty or contains NUL characters, or if the OS
/// credential store returns an error other than not-found.
pub fn delete_credential(target_name: &str) -> Result<(), String> {
    validate_target_name(target_name)?;
    imp::delete_credential(target_name)
}

/// Fills `dest` with cryptographically secure random bytes from the operating system CSPRNG.
///
/// # Errors
///
/// Returns an error string if the OS random number generator reports an error.
pub fn fill_random(dest: &mut [u8]) -> Result<(), String> {
    getrandom::fill(dest).map_err(|err| format!("OS CSPRNG failure: {err}"))
}

fn validate_target_name(target_name: &str) -> Result<(), String> {
    if target_name.trim().is_empty() {
        return Err("credential target_name must not be empty".to_owned());
    }
    if target_name.contains('\0') {
        return Err("credential target_name must not contain NUL characters".to_owned());
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    //! Windows DPAPI and Credential Manager backend.

    use std::ptr;

    use windows::Win32::Foundation::{ERROR_NOT_FOUND, HLOCAL, LocalFree};
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use zeroize::{Zeroize, Zeroizing};

    /// Format header prefixed to DPAPI blobs produced by [`protect_secret`].
    const DPAPI_MAGIC: &[u8; 8] = b"EXDPAPI1";

    /// Default Windows Credential Manager username label for stored generic secrets.
    const CRED_USER_LABEL: &str = "EcclesiaPDF";

    /// RAII guard for Win32 `LocalAlloc`-backed `CRYPT_INTEGER_BLOB` buffers returned by DPAPI.
    struct LocalCryptBlob {
        blob: CRYPT_INTEGER_BLOB,
        zeroize_on_drop: bool,
    }

    impl Drop for LocalCryptBlob {
        fn drop(&mut self) {
            if !self.blob.pbData.is_null() {
                if self.zeroize_on_drop
                    && self.blob.cbData > 0
                    && let Ok(len) = usize::try_from(self.blob.cbData)
                {
                    // SAFETY: `self.blob.pbData` points to `len` writable bytes allocated by
                    // Win32 DPAPI (`LocalAlloc`) and exclusively owned until `LocalFree` below.
                    let slice = unsafe { std::slice::from_raw_parts_mut(self.blob.pbData, len) };
                    slice.zeroize();
                }
                // SAFETY: `self.blob.pbData` is a non-null `LocalAlloc` allocation returned by
                // `CryptProtectData` or `CryptUnprotectData` and freed exactly once here.
                let _ = unsafe { LocalFree(Some(HLOCAL(self.blob.pbData.cast()))) };
                self.blob.pbData = ptr::null_mut();
                self.blob.cbData = 0;
            }
        }
    }

    /// RAII guard for `CREDENTIALW` buffers allocated by `CredReadW`.
    struct CredGuard(*mut CREDENTIALW);

    impl Drop for CredGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                let (blob_ptr, blob_size) = {
                    // SAFETY: `self.0` is a valid non-null pointer allocated by `CredReadW` and
                    // exclusively owned by this guard until `CredFree` runs below.
                    let cred = unsafe { &*self.0 };
                    (cred.CredentialBlob, cred.CredentialBlobSize)
                };
                if !blob_ptr.is_null()
                    && blob_size > 0
                    && let Ok(len) = usize::try_from(blob_size)
                {
                    // SAFETY: `blob_ptr` points to `len` writable bytes inside the Win32-allocated
                    // credential buffer exclusively owned by this guard.
                    let slice = unsafe { std::slice::from_raw_parts_mut(blob_ptr, len) };
                    slice.zeroize();
                }
                // SAFETY: `self.0` was allocated by `CredReadW` and is freed exactly once here.
                unsafe { CredFree(self.0.cast()) };
                self.0 = ptr::null_mut();
            }
        }
    }

    pub(super) fn protect_secret(
        plaintext: &[u8],
        domain_entropy: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut input_buf = Zeroizing::new(plaintext.to_vec());
        let input_len = u32::try_from(input_buf.len())
            .map_err(|_| "plaintext exceeds Win32 DPAPI maximum length".to_owned())?;
        let mut empty_sentinel = 0u8;
        let data_in = CRYPT_INTEGER_BLOB {
            cbData: input_len,
            pbData: if input_buf.is_empty() {
                &raw mut empty_sentinel
            } else {
                input_buf.as_mut_ptr()
            },
        };

        let mut entropy_buf = Zeroizing::new(domain_entropy.to_vec());
        let entropy_len = u32::try_from(entropy_buf.len())
            .map_err(|_| "domain entropy exceeds Win32 DPAPI maximum length".to_owned())?;
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy_len,
            pbData: if entropy_buf.is_empty() {
                ptr::null_mut()
            } else {
                entropy_buf.as_mut_ptr()
            },
        };
        let entropy_ptr = (!entropy_buf.is_empty()).then_some(&raw const entropy_blob);

        let mut out_guard = LocalCryptBlob {
            blob: CRYPT_INTEGER_BLOB::default(),
            zeroize_on_drop: false,
        };

        // SAFETY: `data_in`, optional `entropy_blob`, and `out_guard.blob` are valid stack
        // structs whose backing buffers stay alive for the full duration of `CryptProtectData`.
        unsafe {
            CryptProtectData(
                &raw const data_in,
                PCWSTR::null(),
                entropy_ptr,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_guard.blob,
            )
        }
        .map_err(|err| format!("DPAPI CryptProtectData failed: {err}"))?;

        let out_len = usize::try_from(out_guard.blob.cbData)
            .map_err(|_| "DPAPI ciphertext length exceeds addressable memory".to_owned())?;
        if out_len == 0 || out_guard.blob.pbData.is_null() {
            return Err("DPAPI CryptProtectData returned an empty buffer".to_owned());
        }

        // SAFETY: `CryptProtectData` succeeded with non-null `pbData` and `out_len` readable
        // bytes; `out_guard` keeps the allocation live until after copying.
        let cipher_slice = unsafe { std::slice::from_raw_parts(out_guard.blob.pbData, out_len) };
        let mut output = Vec::with_capacity(DPAPI_MAGIC.len() + out_len);
        output.extend_from_slice(DPAPI_MAGIC);
        output.extend_from_slice(cipher_slice);
        Ok(output)
    }

    pub(super) fn unprotect_secret(blob: &[u8], domain_entropy: &[u8]) -> Result<Vec<u8>, String> {
        let Some(ciphertext) = blob.strip_prefix(DPAPI_MAGIC) else {
            return Err("protected secret blob has invalid or unsupported header".to_owned());
        };
        if ciphertext.is_empty() {
            return Err("protected secret blob has empty payload".to_owned());
        }

        let mut cipher_buf = ciphertext.to_vec();
        let cipher_len = u32::try_from(cipher_buf.len())
            .map_err(|_| "protected secret blob exceeds Win32 DPAPI maximum length".to_owned())?;
        let data_in = CRYPT_INTEGER_BLOB {
            cbData: cipher_len,
            pbData: cipher_buf.as_mut_ptr(),
        };

        let mut entropy_buf = Zeroizing::new(domain_entropy.to_vec());
        let entropy_len = u32::try_from(entropy_buf.len())
            .map_err(|_| "domain entropy exceeds Win32 DPAPI maximum length".to_owned())?;
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy_len,
            pbData: if entropy_buf.is_empty() {
                ptr::null_mut()
            } else {
                entropy_buf.as_mut_ptr()
            },
        };
        let entropy_ptr = (!entropy_buf.is_empty()).then_some(&raw const entropy_blob);

        let mut out_guard = LocalCryptBlob {
            blob: CRYPT_INTEGER_BLOB::default(),
            zeroize_on_drop: true,
        };

        // SAFETY: `data_in`, optional `entropy_blob`, and `out_guard.blob` are valid stack
        // structs whose backing buffers stay alive for the full duration of `CryptUnprotectData`.
        unsafe {
            CryptUnprotectData(
                &raw const data_in,
                None,
                entropy_ptr,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_guard.blob,
            )
        }
        .map_err(|err| format!("DPAPI CryptUnprotectData failed: {err}"))?;

        let out_len = usize::try_from(out_guard.blob.cbData)
            .map_err(|_| "DPAPI plaintext length exceeds addressable memory".to_owned())?;
        if out_len == 0 {
            return Ok(Vec::new());
        }
        if out_guard.blob.pbData.is_null() {
            return Err(
                "DPAPI CryptUnprotectData returned null buffer for non-zero length".to_owned(),
            );
        }

        // SAFETY: `CryptUnprotectData` succeeded with non-null `pbData` and `out_len` readable
        // bytes; `out_guard` zeroizes and frees the Win32 allocation on drop.
        let plain_slice = unsafe { std::slice::from_raw_parts(out_guard.blob.pbData, out_len) };
        Ok(plain_slice.to_vec())
    }

    pub(super) fn store_credential(target_name: &str, secret: &str) -> Result<(), String> {
        let mut target_wide: Vec<u16> = target_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut user_wide: Vec<u16> = CRED_USER_LABEL
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut secret_bytes = Zeroizing::new(secret.as_bytes().to_vec());
        let blob_size = u32::try_from(secret_bytes.len())
            .map_err(|_| "credential secret exceeds Win32 maximum length".to_owned())?;

        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR::from_raw(target_wide.as_mut_ptr()),
            UserName: PWSTR::from_raw(user_wide.as_mut_ptr()),
            CredentialBlobSize: blob_size,
            CredentialBlob: if secret_bytes.is_empty() {
                ptr::null_mut()
            } else {
                secret_bytes.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };

        // SAFETY: `credential` points to NUL-terminated UTF-16 buffers (`target_wide`,
        // `user_wide`) and a byte buffer (`secret_bytes`) that stay alive across `CredWriteW`.
        unsafe { CredWriteW(&raw const credential, 0) }
            .map_err(|err| format!("CredWriteW failed for '{target_name}': {err}"))
    }

    pub(super) fn load_credential(target_name: &str) -> Result<Option<String>, String> {
        let target = HSTRING::from(target_name);
        let mut raw_cred: *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: `target` is a valid NUL-terminated wide string and `raw_cred` is a valid
        // out-pointer for `CredReadW`.
        match unsafe { CredReadW(&target, CRED_TYPE_GENERIC, None, &raw mut raw_cred) } {
            Ok(()) => {}
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
            Err(err) => return Err(format!("CredReadW failed for '{target_name}': {err}")),
        }

        if raw_cred.is_null() {
            return Ok(None);
        }
        let guard = CredGuard(raw_cred);

        // SAFETY: `guard.0` is a valid non-null `CREDENTIALW` allocated by `CredReadW` and kept
        // alive until `guard` drops.
        let (blob_ptr, blob_size) = unsafe {
            let cred = &*guard.0;
            (cred.CredentialBlob, cred.CredentialBlobSize)
        };
        let len = usize::try_from(blob_size)
            .map_err(|_| "stored credential size exceeds addressable memory".to_owned())?;
        if len == 0 {
            return Ok(Some(String::new()));
        }
        if blob_ptr.is_null() {
            return Err("CredReadW returned null blob for non-zero credential size".to_owned());
        }

        // SAFETY: `blob_ptr` points to `len` readable bytes inside the Win32-allocated
        // credential buffer owned by `guard`, which zeroizes and frees it on drop.
        let blob_slice = unsafe { std::slice::from_raw_parts(blob_ptr, len) };
        let secret = std::str::from_utf8(blob_slice)
            .map(str::to_owned)
            .map_err(|err| {
                format!("stored credential for '{target_name}' is not valid UTF-8: {err}")
            })?;
        Ok(Some(secret))
    }

    pub(super) fn delete_credential(target_name: &str) -> Result<(), String> {
        let target = HSTRING::from(target_name);

        // SAFETY: `target` is a valid NUL-terminated wide string that outlives `CredDeleteW`.
        match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(err) => Err(format!("CredDeleteW failed for '{target_name}': {err}")),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! Fallback stub for non-Windows platforms until Keychain and Secret Service backends land.

    pub(super) fn protect_secret(
        _plaintext: &[u8],
        _domain_entropy: &[u8],
    ) -> Result<Vec<u8>, String> {
        Err("OS secret protection is not yet implemented on this platform".to_owned())
    }

    pub(super) fn unprotect_secret(
        _blob: &[u8],
        _domain_entropy: &[u8],
    ) -> Result<Vec<u8>, String> {
        Err("OS secret unprotection is not yet implemented on this platform".to_owned())
    }

    pub(super) fn store_credential(target_name: &str, _secret: &str) -> Result<(), String> {
        Err(format!(
            "OS credential storage for '{target_name}' is not yet implemented on this platform"
        ))
    }

    pub(super) fn load_credential(target_name: &str) -> Result<Option<String>, String> {
        Err(format!(
            "OS credential retrieval for '{target_name}' is not yet implemented on this platform"
        ))
    }

    pub(super) fn delete_credential(target_name: &str) -> Result<(), String> {
        Err(format!(
            "OS credential deletion for '{target_name}' is not yet implemented on this platform"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_random_produces_non_zero_and_non_repeating_bytes() {
        let mut empty = [];
        fill_random(&mut empty).expect("empty fill_random must succeed");

        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        fill_random(&mut a).expect("first fill_random");
        fill_random(&mut b).expect("second fill_random");

        assert_ne!(a, [0u8; 32], "CSPRNG output must not be all zeroes");
        assert_ne!(b, [0u8; 32], "CSPRNG output must not be all zeroes");
        assert_ne!(a, b, "two 32-byte CSPRNG draws must not repeat");
    }

    #[test]
    fn credential_api_rejects_invalid_target_names() {
        assert!(store_credential("", "secret").is_err());
        assert!(store_credential("   ", "secret").is_err());
        assert!(store_credential("bad\0target", "secret").is_err());
        assert!(load_credential("").is_err());
        assert!(delete_credential("bad\0target").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_protect_and_unprotect_round_trip() {
        let secret = b"ecclesia-secret-payload-v1";
        let entropy = b"ecclesia.secret_store.unit_test";

        let protected = protect_secret(secret, entropy).expect("protect secret");
        assert!(
            protected.starts_with(b"EXDPAPI1"),
            "protected blob must start with EXDPAPI1 magic header"
        );
        assert_ne!(
            &protected[8..],
            secret,
            "ciphertext must differ from plaintext"
        );

        let recovered = unprotect_secret(&protected, entropy).expect("unprotect secret");
        assert_eq!(recovered, secret);

        // Empty plaintext round-trip must also succeed cleanly.
        let empty_blob = protect_secret(b"", entropy).expect("protect empty");
        assert!(empty_blob.starts_with(b"EXDPAPI1"));
        let empty_recovered = unprotect_secret(&empty_blob, entropy).expect("unprotect empty");
        assert!(empty_recovered.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_unprotect_fails_on_wrong_entropy_or_bad_header() {
        let secret = b"sensitive-key-material";
        let protected = protect_secret(secret, b"domain-alpha").expect("protect secret");

        assert!(
            unprotect_secret(&protected, b"domain-beta").is_err(),
            "wrong domain entropy must fail decryption"
        );
        assert!(
            unprotect_secret(&protected, b"").is_err(),
            "missing domain entropy must fail decryption"
        );
        assert!(
            unprotect_secret(b"BADMAGIC12345678", b"domain-alpha").is_err(),
            "wrong magic header must be rejected"
        );
        assert!(
            unprotect_secret(b"EXDPAPI1", b"domain-alpha").is_err(),
            "empty payload after magic header must be rejected"
        );
    }

    #[cfg(windows)]
    #[test]
    fn credential_manager_round_trip_and_cleanup() {
        struct CleanupGuard(String);
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                let _ = delete_credential(&self.0);
            }
        }

        let mut suffix = [0u8; 8];
        fill_random(&mut suffix).expect("random suffix");
        let suffix_hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        let target = format!("EcclesiaPDF:Test:{}:{suffix_hex}", std::process::id());
        let _cleanup = CleanupGuard(target.clone());

        assert_eq!(load_credential(&target).expect("load absent"), None);
        delete_credential(&target).expect("delete absent must succeed");

        store_credential(&target, "test-secret-value-42").expect("store credential");
        assert_eq!(
            load_credential(&target).expect("load stored").as_deref(),
            Some("test-secret-value-42")
        );

        delete_credential(&target).expect("delete stored");
        assert_eq!(load_credential(&target).expect("load deleted"), None);
    }
}
