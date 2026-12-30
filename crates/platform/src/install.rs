//! Installer preference and installation scope detection.

use std::path::Path;

/// Scope under which Ecclesia PDF is installed on the host computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallScope {
    /// Installed for the current user account only (for example under `%LOCALAPPDATA%\Programs` or `$HOME`).
    CurrentUser,
    /// Installed machine-wide for all users (for example under `%ProgramFiles%`, `/usr`, `/opt`, or `/Applications`).
    AllUsers,
}

/// Reads the opt-in automatic update check preference saved during Windows MSI installation
/// (`Software\EcclesiaPDF\Installer\AutoCheckUpdates`, checking `HKEY_CURRENT_USER` then `HKEY_LOCAL_MACHINE`).
///
/// Handles both `REG_DWORD` (non-zero is `true`) and `REG_SZ` (`"1"` / `"true"` vs `"0"` / `"false"`).
/// Returns `None` when the registry value is absent or on non-Windows platforms.
#[must_use]
pub fn installer_auto_check_updates_preference() -> Option<bool> {
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

        win::read_auto_check_updates(HKEY_CURRENT_USER)
            .or_else(|| win::read_auto_check_updates(HKEY_LOCAL_MACHINE))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Classifies whether `current_exe` belongs to a per-user or per-machine installation.
///
/// On Windows, checks `HKEY_CURRENT_USER` and `HKEY_LOCAL_MACHINE` `Software\EcclesiaPDF\Installer\InstallDir`
/// (64-bit registry view) using case-insensitive normalized path comparison, then falls back to standard user
/// (`LOCALAPPDATA`, `APPDATA`, `USERPROFILE`) and machine (`ProgramFiles`, `ProgramFiles(x86)`) folders.
///
/// On non-Windows platforms, checks `/usr`, `/opt`, and `/Applications` (`AllUsers`) against `$HOME` (`CurrentUser`).
#[must_use]
pub fn detected_install_scope(current_exe: &Path) -> Option<InstallScope> {
    let exe_str = current_exe.to_string_lossy();
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

        let hkcu_dir = win::read_install_dir(HKEY_CURRENT_USER);
        let hklm_dir = win::read_install_dir(HKEY_LOCAL_MACHINE);
        let user_env: Vec<String> = ["LOCALAPPDATA", "APPDATA", "USERPROFILE"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .collect();
        let machine_env: Vec<String> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .collect();
        let user_refs: Vec<&str> = user_env.iter().map(String::as_str).collect();
        let machine_refs: Vec<&str> = machine_env.iter().map(String::as_str).collect();
        classify_windows_install_scope(
            &exe_str,
            hkcu_dir.as_deref(),
            hklm_dir.as_deref(),
            &user_refs,
            &machine_refs,
        )
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME").ok();
        classify_unix_install_scope(&exe_str, home.as_deref())
    }
}

/// Converts a `REG_DWORD` value into an automatic-update preference flag.
#[cfg(any(windows, test))]
fn parse_auto_check_updates_dword(value: u32) -> bool {
    value != 0
}

/// Parses a `REG_SZ` automatic-update preference value (`"1"`/`"true"` or `"0"`/`"false"`).
#[cfg(any(windows, test))]
fn parse_auto_check_updates_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

/// Decodes little-endian UTF-16 registry bytes up to the first NUL code unit.
#[cfg(any(windows, test))]
fn parse_utf16_le_bytes(bytes: &[u8]) -> Option<String> {
    let words: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&chunk| u16::from_le_bytes(chunk))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&words).ok()
}

/// Normalizes a Windows path for case-insensitive directory prefix comparisons.
#[cfg(any(windows, test))]
fn normalize_windows_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut normalized = trimmed.replace('/', "\\");
    if let Some(rest) = normalized
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| normalized.strip_prefix(r"\\?\unc\"))
    {
        normalized = format!(r"\\{rest}");
    } else if let Some(rest) = normalized
        .strip_prefix(r"\\?\")
        .or_else(|| normalized.strip_prefix(r"\\.\"))
    {
        normalized = rest.to_owned();
    }

    let is_unc = normalized.starts_with(r"\\");
    let body = if is_unc {
        normalized.trim_start_matches('\\')
    } else {
        normalized.as_str()
    };

    let mut collapsed = String::with_capacity(normalized.len());
    if is_unc {
        collapsed.push_str(r"\\");
    }
    let mut prev_sep = false;
    for ch in body.chars() {
        if ch == '\\' {
            if !prev_sep {
                collapsed.push('\\');
                prev_sep = true;
            }
        } else {
            collapsed.push(ch);
            prev_sep = false;
        }
    }

    while collapsed.ends_with('\\') {
        collapsed.pop();
    }
    collapsed.to_lowercase()
}

/// Returns `true` when `child` is equal to or strictly inside `dir` under Windows path rules.
#[cfg(any(windows, test))]
fn windows_path_within(child: &str, dir: &str) -> bool {
    let child_norm = normalize_windows_path(child);
    let dir_norm = normalize_windows_path(dir);
    if child_norm.is_empty() || dir_norm.is_empty() {
        return false;
    }
    if child_norm == dir_norm {
        return true;
    }
    child_norm
        .strip_prefix(&dir_norm)
        .is_some_and(|rest| rest.starts_with('\\'))
}

/// Pure-Rust Windows installation scope classifier backed by registry `InstallDir` values and env roots.
#[cfg(any(windows, test))]
fn classify_windows_install_scope(
    current_exe: &str,
    hkcu_install_dir: Option<&str>,
    hklm_install_dir: Option<&str>,
    user_dirs: &[&str],
    machine_dirs: &[&str],
) -> Option<InstallScope> {
    let hkcu_len = hkcu_install_dir
        .filter(|dir| windows_path_within(current_exe, dir))
        .map(|dir| normalize_windows_path(dir).len());
    let hklm_len = hklm_install_dir
        .filter(|dir| windows_path_within(current_exe, dir))
        .map(|dir| normalize_windows_path(dir).len());

    match (hkcu_len, hklm_len) {
        (Some(u), Some(m)) => {
            if m > u {
                return Some(InstallScope::AllUsers);
            }
            return Some(InstallScope::CurrentUser);
        }
        (Some(_), None) => return Some(InstallScope::CurrentUser),
        (None, Some(_)) => return Some(InstallScope::AllUsers),
        (None, None) => {}
    }

    if user_dirs
        .iter()
        .any(|dir| windows_path_within(current_exe, dir))
    {
        return Some(InstallScope::CurrentUser);
    }
    if machine_dirs
        .iter()
        .any(|dir| windows_path_within(current_exe, dir))
    {
        return Some(InstallScope::AllUsers);
    }
    None
}

/// Returns `true` when `child` is equal to or strictly inside `dir` under POSIX path rules.
#[cfg(any(not(windows), test))]
fn unix_path_within(child: &str, dir: &str) -> bool {
    let child_norm = child.trim().trim_end_matches('/');
    let dir_norm = dir.trim().trim_end_matches('/');
    if child_norm.is_empty() || dir_norm.is_empty() {
        return false;
    }
    if child_norm == dir_norm {
        return true;
    }
    child_norm
        .strip_prefix(dir_norm)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Pure-Rust POSIX installation scope classifier (`/usr`, `/opt`, `/Applications` vs `$HOME`).
#[cfg(any(not(windows), test))]
fn classify_unix_install_scope(current_exe: &str, home_dir: Option<&str>) -> Option<InstallScope> {
    const SYSTEM_ROOTS: [&str; 3] = ["/usr", "/opt", "/Applications"];
    if SYSTEM_ROOTS
        .iter()
        .any(|root| unix_path_within(current_exe, root))
    {
        return Some(InstallScope::AllUsers);
    }
    if home_dir.is_some_and(|home| unix_path_within(current_exe, home)) {
        return Some(InstallScope::CurrentUser);
    }
    None
}

#[cfg(windows)]
mod win {
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::HSTRING;

    use super::{
        parse_auto_check_updates_dword, parse_auto_check_updates_str, parse_utf16_le_bytes,
    };

    const INSTALLER_SUBKEY: &str = r"Software\EcclesiaPDF\Installer";
    const MAX_REG_VALUE_BYTES: u32 = 4096;

    struct RegKey(HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            // SAFETY: `self.0` was opened by `RegOpenKeyExW` and is closed once on drop.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn query_installer_value(root: HKEY, value_name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let subkey = HSTRING::from(INSTALLER_SUBKEY);
        let mut handle = HKEY::default();
        // SAFETY: `subkey` outlives the call and `handle` is wrapped in `RegKey` on success.
        let open_status = unsafe {
            RegOpenKeyExW(
                root,
                &subkey,
                None,
                KEY_READ | KEY_WOW64_64KEY,
                &raw mut handle,
            )
        };
        if open_status.is_err() {
            return None;
        }
        let key = RegKey(handle);

        let name = HSTRING::from(value_name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut bytes_len = 0u32;
        // SAFETY: Querying required buffer length with null output buffer pointer.
        let size_status = unsafe {
            RegQueryValueExW(
                key.0,
                &name,
                None,
                Some(&raw mut ty),
                None,
                Some(&raw mut bytes_len),
            )
        };
        if size_status.is_err() || bytes_len == 0 || bytes_len > MAX_REG_VALUE_BYTES {
            return None;
        }

        let alloc_len = usize::try_from(bytes_len).ok()?;
        let mut buf = vec![0u8; alloc_len];
        // SAFETY: `buf` is allocated with `bytes_len` bytes for `RegQueryValueExW`.
        let read_status = unsafe {
            RegQueryValueExW(
                key.0,
                &name,
                None,
                Some(&raw mut ty),
                Some(buf.as_mut_ptr()),
                Some(&raw mut bytes_len),
            )
        };
        if read_status.is_err() {
            return None;
        }
        let actual_len = usize::try_from(bytes_len).ok()?.min(buf.len());
        buf.truncate(actual_len);
        Some((ty, buf))
    }

    pub(super) fn read_auto_check_updates(root: HKEY) -> Option<bool> {
        let (ty, bytes) = query_installer_value(root, "AutoCheckUpdates")?;
        if ty == REG_DWORD {
            let raw: [u8; 4] = bytes.as_slice().try_into().ok()?;
            return Some(parse_auto_check_updates_dword(u32::from_le_bytes(raw)));
        }
        if ty == REG_SZ || ty == REG_EXPAND_SZ {
            let text = parse_utf16_le_bytes(&bytes)?;
            return parse_auto_check_updates_str(&text);
        }
        None
    }

    pub(super) fn read_install_dir(root: HKEY) -> Option<String> {
        let (ty, bytes) = query_installer_value(root, "InstallDir")?;
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            return None;
        }
        let text = parse_utf16_le_bytes(&bytes)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dword_auto_check_updates_parsing() {
        assert!(!parse_auto_check_updates_dword(0));
        assert!(parse_auto_check_updates_dword(1));
        assert!(parse_auto_check_updates_dword(42));
    }

    #[test]
    fn string_auto_check_updates_parsing() {
        assert_eq!(parse_auto_check_updates_str("1"), Some(true));
        assert_eq!(parse_auto_check_updates_str("true"), Some(true));
        assert_eq!(parse_auto_check_updates_str(" TRUE "), Some(true));
        assert_eq!(parse_auto_check_updates_str("0"), Some(false));
        assert_eq!(parse_auto_check_updates_str("false"), Some(false));
        assert_eq!(parse_auto_check_updates_str(" False\n"), Some(false));
        assert_eq!(parse_auto_check_updates_str(""), None);
        assert_eq!(parse_auto_check_updates_str("yes"), None);
    }

    #[test]
    fn utf16_le_decoding_strips_nul_terminator() {
        let bytes: Vec<u8> = "C:\\Program Files\\EcclesiaPDF\\"
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            parse_utf16_le_bytes(&bytes).as_deref(),
            Some(r"C:\Program Files\EcclesiaPDF\")
        );
    }

    #[test]
    fn windows_path_normalization_and_boundaries() {
        assert!(windows_path_within(
            r"\\?\C:\Program Files\EcclesiaPDF\ecclesiapdf.exe",
            r"C:\program files\ecclesiapdf\"
        ));
        assert!(windows_path_within(
            r"C:/Users/Alice/AppData/Local/Programs/EcclesiaPDF/ecclesiapdf.exe",
            r"C:\Users\alice\AppData\Local\Programs\EcclesiaPDF"
        ));
        assert!(!windows_path_within(
            r"C:\Program Files\EcclesiaPDF2\ecclesiapdf.exe",
            r"C:\Program Files\EcclesiaPDF"
        ));
        assert!(!windows_path_within(
            r"C:\Users\Alice2\ecclesiapdf.exe",
            r"C:\Users\Alice"
        ));
        assert!(!windows_path_within(r"C:\EcclesiaPDF\ecclesiapdf.exe", ""));
        assert_eq!(
            normalize_windows_path(r"\\?\UNC\Server\Share\Apps\EcclesiaPDF\"),
            r"\\server\share\apps\ecclesiapdf"
        );
    }

    #[test]
    fn windows_scope_prefers_registry_install_dirs() {
        let user_env = [r"C:\Users\Alice\AppData\Local", r"C:\Users\Alice"];
        let machine_env = [r"C:\Program Files", r"C:\Program Files (x86)"];

        assert_eq!(
            classify_windows_install_scope(
                r"D:\CustomUserInstall\EcclesiaPDF\ecclesiapdf.exe",
                Some(r"D:\CustomUserInstall\EcclesiaPDF\"),
                Some(r"C:\Program Files\EcclesiaPDF\"),
                &user_env,
                &machine_env,
            ),
            Some(InstallScope::CurrentUser)
        );
        assert_eq!(
            classify_windows_install_scope(
                r"D:\SharedApps\EcclesiaPDF\ecclesiapdf.exe",
                Some(r"C:\Users\Alice\AppData\Local\Programs\EcclesiaPDF\"),
                Some(r"D:\SharedApps\EcclesiaPDF\"),
                &user_env,
                &machine_env,
            ),
            Some(InstallScope::AllUsers)
        );
    }

    #[test]
    fn windows_scope_falls_back_to_standard_env_roots() {
        let user_env = [
            r"C:\Users\Alice\AppData\Local",
            r"C:\Users\Alice\AppData\Roaming",
            r"C:\Users\Alice",
        ];
        let machine_env = [r"C:\Program Files", r"C:\Program Files (x86)"];

        assert_eq!(
            classify_windows_install_scope(
                r"C:\Users\Alice\AppData\Local\Programs\EcclesiaPDF\ecclesiapdf.exe",
                None,
                None,
                &user_env,
                &machine_env,
            ),
            Some(InstallScope::CurrentUser)
        );
        assert_eq!(
            classify_windows_install_scope(
                r"C:\Program Files\EcclesiaPDF\ecclesiapdf.exe",
                None,
                None,
                &user_env,
                &machine_env,
            ),
            Some(InstallScope::AllUsers)
        );
        assert_eq!(
            classify_windows_install_scope(
                r"C:\Program Files (x86)\EcclesiaPDF\ecclesiapdf.exe",
                None,
                None,
                &user_env,
                &machine_env,
            ),
            Some(InstallScope::AllUsers)
        );
        assert_eq!(
            classify_windows_install_scope(
                r"D:\Portable\EcclesiaPDF\ecclesiapdf.exe",
                None,
                None,
                &user_env,
                &machine_env,
            ),
            None
        );
    }

    #[test]
    fn unix_scope_classifies_system_and_home_paths() {
        assert_eq!(
            classify_unix_install_scope("/usr/bin/ecclesiapdf", Some("/home/alice")),
            Some(InstallScope::AllUsers)
        );
        assert_eq!(
            classify_unix_install_scope("/opt/ecclesiapdf/ecclesiapdf", Some("/home/alice")),
            Some(InstallScope::AllUsers)
        );
        assert_eq!(
            classify_unix_install_scope(
                "/Applications/Ecclesia PDF.app/Contents/MacOS/ecclesiapdf",
                Some("/Users/alice")
            ),
            Some(InstallScope::AllUsers)
        );
        assert_eq!(
            classify_unix_install_scope(
                "/Users/alice/Applications/Ecclesia PDF.app/Contents/MacOS/ecclesiapdf",
                Some("/Users/alice")
            ),
            Some(InstallScope::CurrentUser)
        );
        assert_eq!(
            classify_unix_install_scope("/home/alice/.local/bin/ecclesiapdf", Some("/home/alice")),
            Some(InstallScope::CurrentUser)
        );
        assert_eq!(
            classify_unix_install_scope("/home/alice2/bin/ecclesiapdf", Some("/home/alice")),
            None
        );
        assert_eq!(
            classify_unix_install_scope("/usr2/bin/ecclesiapdf", Some("/home/alice")),
            None
        );
        assert_eq!(
            classify_unix_install_scope("/tmp/ecclesiapdf", Some("/home/alice")),
            None
        );
    }
}
