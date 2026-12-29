//! File associations (plan K.19 step 1, R.11 step 2): the app offers to open its document types, per user, and the
//! user makes it the default in the system's own settings (Windows lets no app make itself the default).
//!
//! Windows: per-extension ProgIDs (`EcclesiaPDF.<ext>`) each pointing `DefaultIcon` at the embedded
//! per-filetype `RT_GROUP_ICON` resource (`"<exe>",-<id>`) for the chosen [`FileTypeIconStyle`]
//! (`FlushT3` = IDs 2..=16, `TileG2` = IDs 17..=31, `PillT1` = IDs 32..=46), plus "Open with"
//! entries, Explorer context menu verbs, and `RegisteredApplications` / `Capabilities\FileAssociations`
//! so Windows Settings > Default apps lists Ecclesia PDF and Explorer reflects the chosen per-filetype
//! icon pack immediately.

use std::path::Path;

/// The app's registry key name: its per-extension ProgIDs are `<APP>.<ext>` (and legacy `<APP>.Document`).
pub const APP: &str = "EcclesiaPDF";
/// The user-facing app name registered under `RegisteredApplications` (matches `build-msi.ps1`).
pub const APP_DISPLAY_NAME: &str = "Ecclesia PDF";
/// Explicit AppUserModelID shared across shortcuts, ProgIDs, and the running process.
pub const APP_USER_MODEL_ID: &str = "com.ecclesiapdf.app";

/// Embedded Windows Explorer per-filetype icon packs (must stay in sync with `crates/app/build.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileTypeIconStyle {
    /// Default pack: `T3` (Flush Matte Footer Band, `RT_GROUP_ICON` 2..=16).
    #[default]
    FlushT3,
    /// Optional Settings pack: `T1` (Classic Glossy Pill Footer, `RT_GROUP_ICON` 32..=46).
    PillT1,
    /// Optional Settings pack: `T4` (Clean Printed Ink, `RT_GROUP_ICON` 47..=61).
    InkT4,
    /// Optional Settings pack: `G1` (Disc + Flat Rounded Chip, `RT_GROUP_ICON` 62..=76).
    DiscG1,
    /// Optional Settings pack: `G2` (Desktop Tile + Flush Matte Footer Band, `RT_GROUP_ICON` 17..=31).
    TileG2,
}

impl FileTypeIconStyle {
    /// All selectable filetype icon styles in Settings display order.
    pub const ALL: [Self; 5] = [
        Self::FlushT3,
        Self::PillT1,
        Self::InkT4,
        Self::DiscG1,
        Self::TileG2,
    ];

    /// Stable persisted identifier stored in `settings.toml` (`file_type_icon_style`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::FlushT3 => "t3",
            Self::PillT1 => "t1",
            Self::InkT4 => "t4",
            Self::DiscG1 => "g1",
            Self::TileG2 => "g2",
        }
    }

    /// Parses a persisted style identifier (`"t3"`, `"t1"`, `"t4"`, `"g1"`, `"g2"` and readable aliases).
    #[must_use]
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "t3" | "flush" | "default" => Some(Self::FlushT3),
            "t1" | "pill" => Some(Self::PillT1),
            "t4" | "ink" => Some(Self::InkT4),
            "g1" | "disc" | "chip" => Some(Self::DiscG1),
            "g2" | "tile" => Some(Self::TileG2),
            _ => None,
        }
    }

    /// Offset added to the base `T3` `RT_GROUP_ICON` resource id (`0` T3, `15` G2, `30` T1, `45` T4, `60` G1).
    const fn group_offset(self) -> u16 {
        match self {
            Self::FlushT3 => 0,
            Self::TileG2 => 15,
            Self::PillT1 => 30,
            Self::InkT4 => 45,
            Self::DiscG1 => 60,
        }
    }
}

/// Returns the embedded `RT_GROUP_ICON` resource id inside `ecclesiapdf.exe` for `extension`
/// (with or without a leading `.`) under `style`.
///
/// IDs `2..=16` correspond to `T3` (Flush), `17..=31` correspond to `G2` (Tile), and `32..=46`
/// correspond to `T1` (Glossy Pill), matching `FILETYPE_ICONS` in
/// `crates/app/build.rs` and `platforms/windows/build-msi.ps1`.
#[must_use]
pub fn icon_resource_id(extension: &str, style: FileTypeIconStyle) -> u16 {
    let ext = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let base_id: u16 = match ext.as_str() {
        "pdf" => 2,
        "md" | "markdown" => 3,
        "epub" => 4,
        "djvu" => 5,
        "xps" => 6,
        "oxps" => 7,
        "cbz" => 8,
        "cbr" => 9,
        "mobi" => 10,
        "prc" => 11,
        "fb2" => 12,
        "svg" => 13,
        "html" | "htm" | "xhtml" => 14,
        "expdf" => 15,
        "png" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "bmp" | "tif" | "tiff" | "jp2"
        | "j2k" | "jpx" | "jxr" | "wdp" | "hdp" | "pnm" | "pbm" | "pgm" | "ppm" | "pam" | "psd"
        | "webp" | "avif" | "heic" | "heif" | "ico" => 16,
        _ => return 1,
    };
    base_id + style.group_offset()
}

/// Friendly Windows Explorer file type description for `extension`.
fn format_description(extension: &str, fallback: &str) -> String {
    let ext = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let label = match ext.as_str() {
        "pdf" => "PDF Document",
        "md" | "markdown" => "Markdown Document",
        "epub" => "EPUB E-Book",
        "djvu" => "DjVu Document",
        "xps" => "XPS Document",
        "oxps" => "OpenXPS Document",
        "cbz" => "CBZ Comic Book",
        "cbr" => "CBR Comic Book",
        "mobi" => "Mobipocket E-Book",
        "prc" => "PRC E-Book",
        "fb2" => "FictionBook E-Book",
        "svg" => "SVG Vector Graphic",
        "html" | "htm" => "HTML Document",
        "xhtml" => "XHTML Document",
        "expdf" => "Annotated Package",
        "png" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "bmp" | "tif" | "tiff" | "jp2"
        | "j2k" | "jpx" | "jxr" | "wdp" | "hdp" | "pnm" | "pbm" | "pgm" | "ppm" | "pam" | "psd"
        | "webp" | "avif" | "heic" | "heif" | "ico" => "Image Document",
        _ => return fallback.to_owned(),
    };
    format!("{APP_DISPLAY_NAME} | {label}")
}

/// One registry value under `HKEY_CURRENT_USER`: a key, the value's name (`None` for the key's default value) and
/// its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The key, under `HKEY_CURRENT_USER`.
    pub key: String,
    /// The value's name; `None` for the key's default value.
    pub name: Option<String>,
    /// The value, a string.
    pub value: String,
}

fn entry(key: impl Into<String>, name: Option<&str>, value: impl Into<String>) -> Entry {
    Entry {
        key: key.into(),
        name: name.map(str::to_owned),
        value: value.into(),
    }
}

/// What registering `exe` for `extensions` (without dots) writes under the default [`FileTypeIconStyle::FlushT3`].
#[must_use]
pub fn entries(exe: &Path, extensions: &[&str], description: &str) -> Vec<Entry> {
    entries_with_style(exe, extensions, description, FileTypeIconStyle::default())
}

/// Extracts the trailing file name from a Windows or POSIX executable path so registry entries
/// build identically on non-Windows test hosts.
fn path_file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['\\', '/']);
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// Extracts the parent directory from a Windows or POSIX executable path so `App Paths` entries
/// build identically on non-Windows test hosts.
fn path_parent_dir(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let idx = trimmed.rfind(['\\', '/'])?;
    let parent = &trimmed[..idx];
    if parent.is_empty() {
        None
    } else if parent.ends_with(':') {
        Some(&trimmed[..=idx])
    } else {
        Some(parent)
    }
}

/// What registering `exe` for `extensions` (without dots) writes under `style`; `description` names the app
/// in Default Apps and falls back for unknown extensions.
#[must_use]
pub fn entries_with_style(
    exe: &Path,
    extensions: &[&str],
    description: &str,
    style: FileTypeIconStyle,
) -> Vec<Entry> {
    let exe_text = exe.display().to_string();
    let exe_name = path_file_name(&exe_text).to_owned();
    let command = format!("\"{exe_text}\" \"%1\"");
    let legacy_prog_id = format!("{APP}.Document");
    let classes = r"Software\Classes";
    let capabilities = format!(r"Software\{APP}\Capabilities");
    let application = format!(r"{classes}\Applications\{exe_name}");
    let mut entries = vec![
        // Generic fallback ProgID (kept for compatibility with existing user choices)
        entry(format!(r"{classes}\{legacy_prog_id}"), None, description),
        entry(
            format!(r"{classes}\{legacy_prog_id}"),
            Some("AppUserModelID"),
            APP_USER_MODEL_ID,
        ),
        entry(
            format!(r"{classes}\{legacy_prog_id}\DefaultIcon"),
            None,
            format!("\"{exe_text}\",0"),
        ),
        entry(
            format!(r"{classes}\{legacy_prog_id}\shell\open\command"),
            None,
            command.clone(),
        ),
        // Application registration
        entry(
            application.clone(),
            Some("AppUserModelID"),
            APP_USER_MODEL_ID,
        ),
        entry(
            application.clone(),
            Some("FriendlyAppName"),
            APP_DISPLAY_NAME,
        ),
        entry(
            format!(r"{application}\DefaultIcon"),
            None,
            format!("\"{exe_text}\",0"),
        ),
        entry(
            format!(r"{application}\shell\open"),
            Some("Icon"),
            format!("\"{exe_text}\",0"),
        ),
        entry(
            format!(r"{application}\shell\open\command"),
            None,
            command.clone(),
        ),
        // RegisteredApplications & Capabilities (listed in Windows Settings > Default apps).
        // Use one canonical name (`APP_DISPLAY_NAME` = "Ecclesia PDF") matching MSI and Capabilities.
        entry(
            capabilities.clone(),
            Some("ApplicationName"),
            APP_DISPLAY_NAME,
        ),
        entry(
            capabilities.clone(),
            Some("ApplicationDescription"),
            description,
        ),
        entry(
            capabilities.clone(),
            Some("ApplicationIcon"),
            format!("\"{exe_text}\",0"),
        ),
        entry(
            r"Software\RegisteredApplications",
            Some(APP_DISPLAY_NAME),
            capabilities.clone(),
        ),
        // App Paths registration so ShellExecute / Run dialog resolves `ecclesiapdf.exe`.
        entry(
            format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}"),
            None,
            exe_text.clone(),
        ),
    ];
    if let Some(parent) = path_parent_dir(&exe_text) {
        entries.push(entry(
            format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}"),
            Some("Path"),
            parent,
        ));
    }

    for extension in extensions {
        let ext_clean = extension
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if ext_clean.is_empty() {
            continue;
        }
        let dotted = format!(".{ext_clean}");
        let prog_id = format!("{APP}.{ext_clean}");
        let icon_id = icon_resource_id(&ext_clean, style);
        let icon_ref = format!("\"{exe_text}\",-{icon_id}");
        let app_icon_ref = format!("\"{exe_text}\",0");
        let ext_desc = format_description(&ext_clean, description);

        entries.push(entry(
            format!(r"{classes}\{prog_id}"),
            None,
            ext_desc.clone(),
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}"),
            Some("AppUserModelID"),
            APP_USER_MODEL_ID,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\Application"),
            Some("ApplicationName"),
            APP_DISPLAY_NAME,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\Application"),
            Some("ApplicationCompany"),
            APP_DISPLAY_NAME,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\Application"),
            Some("ApplicationDescription"),
            ext_desc,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\Application"),
            Some("ApplicationIcon"),
            app_icon_ref,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\DefaultIcon"),
            None,
            icon_ref.clone(),
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\shell\open"),
            Some("Icon"),
            icon_ref.clone(),
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\shell\open"),
            Some("MultiSelectModel"),
            "Player",
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\shell\open\command"),
            None,
            command.clone(),
        ));
        // Only claim the bare extension default for Ecclesia PDF's own `.expdf` package format;
        // shared formats like `.pdf` keep OpenWithProgids so the user's choice is respected.
        if ext_clean == "expdf" {
            entries.push(entry(format!(r"{classes}\{dotted}"), None, prog_id.clone()));
        }
        entries.push(entry(
            format!(r"{classes}\{dotted}\OpenWithProgids"),
            Some(&prog_id),
            "",
        ));
        entries.push(entry(
            format!(r"{application}\SupportedTypes"),
            Some(&dotted),
            "",
        ));
        entries.push(entry(
            format!(r"{capabilities}\FileAssociations"),
            Some(&dotted),
            prog_id,
        ));
        entries.push(entry(
            format!(r"{classes}\SystemFileAssociations\{dotted}\shell\EcclesiaPDF.Open"),
            None,
            format!("Open in {APP_DISPLAY_NAME}"),
        ));
        entries.push(entry(
            format!(r"{classes}\SystemFileAssociations\{dotted}\shell\EcclesiaPDF.Open"),
            Some("Icon"),
            icon_ref,
        ));
        entries.push(entry(
            format!(r"{classes}\SystemFileAssociations\{dotted}\shell\EcclesiaPDF.Open\command"),
            None,
            command.clone(),
        ));
    }
    entries
}

/// Registers `exe` for `extensions` for this user using the default [`FileTypeIconStyle::FlushT3`] and notifies the shell.
///
/// # Errors
///
/// A registry write failed.
#[cfg(windows)]
pub fn register(exe: &Path, extensions: &[&str], description: &str) -> std::io::Result<()> {
    register_with_style(exe, extensions, description, FileTypeIconStyle::default())
}

/// Broadcasts `SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSH)` so Windows
/// Explorer immediately refreshes filetype icons and Default Apps registrations.
#[cfg(windows)]
pub fn notify_shell_associations() {
    use windows::Win32::UI::Shell::{
        SHCNE_ASSOCCHANGED, SHCNF_FLUSH, SHCNF_IDLIST, SHChangeNotify,
    };

    // SAFETY: no items are passed with SHCNE_ASSOCCHANGED.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSH, None, None) };
}

/// Registers `exe` for `extensions` for this user with `style` (per-filetype `DefaultIcon`s) and
/// notifies Windows Explorer immediately via `SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSH)`.
///
/// # Errors
///
/// Registers `exe` for `extensions` for this user with `style` (per-filetype `DefaultIcon`s) and
/// notifies Windows Explorer immediately via `SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSH)`.
///
/// When `HKLM` already registers this exact executable (a per-machine MSI install), we avoid
/// duplicating `HKCU\Software\RegisteredApplications\Ecclesia PDF` so Windows Default Apps never
/// displays two "Ecclesia PDF" entries or leaves orphaned HKCU entries after per-machine uninstall.
///
/// # Errors
///
/// A registry write failed.
#[cfg(windows)]
pub fn register_with_style(
    exe: &Path,
    extensions: &[&str],
    description: &str,
    style: FileTypeIconStyle,
) -> std::io::Result<()> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
        REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    let machine_registered = registered_app_matches_exe(HKEY_LOCAL_MACHINE, exe);
    if machine_registered && style == FileTypeIconStyle::default() {
        notify_shell_associations();
        return Ok(());
    }

    for Entry { key, name, value } in entries_with_style(exe, extensions, description, style) {
        if machine_registered
            && (key.eq_ignore_ascii_case(r"Software\RegisteredApplications")
                || key
                    .to_ascii_lowercase()
                    .starts_with(r"software\ecclesiapdf\capabilities"))
        {
            continue;
        }
        let key = HSTRING::from(key);
        let mut handle = HKEY::default();
        // SAFETY: `key` outlives the call and `handle` is a valid out-pointer.
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &key,
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &raw mut handle,
                None,
            )
        }
        .ok()
        .map_err(std::io::Error::other)?;
        let name = name.map(HSTRING::from);
        let name = name
            .as_ref()
            .map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr()));
        // REG_SZ data: UTF-16 with its terminating NUL, as bytes.
        let data: Vec<u8> = value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        // SAFETY: `handle` was opened above; `name` and `data` outlive the call.
        let set = unsafe { RegSetValueExW(handle, name, None, REG_SZ, Some(&data)) };
        // SAFETY: `handle` was opened above and is closed once.
        let _ = unsafe { RegCloseKey(handle) };
        set.ok().map_err(std::io::Error::other)?;
    }
    // Remove the legacy duplicate `EcclesiaPDF` RegisteredApplications value if present so
    // Windows Default Apps displays a single canonical "Ecclesia PDF" entry.
    let reg_apps = HSTRING::from(r"Software\RegisteredApplications");
    let mut reg_apps_key = HKEY::default();
    // SAFETY: `reg_apps` outlives the call; best-effort cleanup.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &reg_apps,
            None,
            KEY_SET_VALUE,
            &raw mut reg_apps_key,
        )
    }
    .is_ok()
    {
        let legacy = HSTRING::from(APP);
        // SAFETY: `reg_apps_key` was opened above with `KEY_SET_VALUE`.
        let _ = unsafe { RegDeleteValueW(reg_apps_key, &legacy) };
        // SAFETY: `reg_apps_key` was opened above and is closed once.
        let _ = unsafe { RegCloseKey(reg_apps_key) };
    }
    notify_shell_associations();
    Ok(())
}

/// Returns whether Ecclesia PDF is currently the effective Windows default handler for `extension`
/// (e.g. `".pdf"` or `"pdf"`), using the documented `IApplicationAssociationRegistration` COM API.
#[cfg(windows)]
#[must_use]
pub fn is_default_for_extension(extension: &str) -> bool {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        AL_EFFECTIVE, AT_FILEEXTENSION, ApplicationAssociationRegistration,
        IApplicationAssociationRegistration,
    };
    use windows::core::HSTRING;

    let clean = extension.trim().trim_start_matches('.');
    if clean.is_empty() {
        return false;
    }
    let dotted = HSTRING::from(format!(".{clean}"));
    // SAFETY: standard COM init + documented shell association query; freed via `CoTaskMemFree`.
    unsafe {
        let coinit = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = coinit.is_ok();
        let is_default = CoCreateInstance::<_, IApplicationAssociationRegistration>(
            &ApplicationAssociationRegistration,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .ok()
        .and_then(|reg| {
            let prog_id = reg
                .QueryCurrentDefault(&dotted, AT_FILEEXTENSION, AL_EFFECTIVE)
                .ok()?;
            let text = prog_id.to_string().ok();
            CoTaskMemFree(Some(prog_id.as_ptr().cast()));
            text
        })
        .is_some_and(|prog_id| {
            let lower = prog_id.to_ascii_lowercase();
            lower.starts_with(&format!("{}.", APP.to_ascii_lowercase()))
                || lower == r"applications\ecclesiapdf.exe"
        });
        if should_uninit {
            CoUninitialize();
        }
        is_default
    }
}

/// Opens Windows' native `SHOpenWithDialog` for `extension` (e.g. `".pdf"`).
///
/// Note: on Windows 10/11, `SHOpenWithDialog` registration flags are restricted by the OS, so
/// [`open_default_apps`] is the preferred entry point for setting default file associations.
///
/// # Errors
///
/// `SHOpenWithDialog` failed, the thread is initialized as COM MTA (`RPC_E_CHANGED_MODE`), or the
/// extension is empty.
#[cfg(windows)]
pub fn prompt_default_for_extension(extension: &str) -> std::io::Result<()> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{
        OAIF_ALLOW_REGISTRATION, OAIF_FORCE_REGISTRATION, OAIF_REGISTER_EXT, OPENASINFO,
        SHOpenWithDialog,
    };
    use windows::core::{HSTRING, PCWSTR};

    let clean = extension.trim().trim_start_matches('.');
    if clean.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty extension",
        ));
    }
    let dotted = HSTRING::from(format!(".{clean}"));
    let info = OPENASINFO {
        pcszFile: PCWSTR(dotted.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_FORCE_REGISTRATION | OAIF_REGISTER_EXT | OAIF_ALLOW_REGISTRATION,
    };
    // SAFETY: `dotted` outlives `info` and `SHOpenWithDialog` is a documented Win32 Shell API.
    let hr = unsafe {
        let coinit = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if coinit == RPC_E_CHANGED_MODE {
            return Err(std::io::Error::other(
                "COM thread is MTA; SHOpenWithDialog requires STA",
            ));
        }
        let should_uninit = coinit.is_ok();
        let res = SHOpenWithDialog(None, &info);
        if should_uninit {
            CoUninitialize();
        }
        res
    };
    match hr {
        Ok(()) => {
            notify_shell_associations();
            Ok(())
        }
        // `HRESULT_FROM_WIN32(ERROR_CANCELLED)` = `0x800704C7` means the user closed the dialog.
        Err(err) if err.code().0 == 0x8007_04C7_u32 as i32 => Ok(()),
        Err(err) => Err(std::io::Error::other(err)),
    }
}

/// Reads a `REG_SZ` string value from `root\subkey` under `value_name`.
#[cfg(windows)]
fn read_reg_sz(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY, KEY_QUERY_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::HSTRING;

    let key_path = HSTRING::from(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `key_path` outlives the call and `handle` is closed before returning.
    if unsafe { RegOpenKeyExW(root, &key_path, None, KEY_QUERY_VALUE, &raw mut handle) }.is_err() {
        return None;
    }
    let val_name = HSTRING::from(value_name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut bytes_len = 0u32;
    // SAFETY: querying required byte length first.
    let size_ok = unsafe {
        RegQueryValueExW(
            handle,
            &val_name,
            None,
            Some(&raw mut ty),
            None,
            Some(&raw mut bytes_len),
        )
    }
    .is_ok();
    if !size_ok || ty != REG_SZ || bytes_len < 2 {
        // SAFETY: `handle` was opened above.
        let _ = unsafe { RegCloseKey(handle) };
        return None;
    }
    let mut buf = vec![0u8; bytes_len as usize];
    // SAFETY: `buf` has exact size `bytes_len`.
    let read_ok = unsafe {
        RegQueryValueExW(
            handle,
            &val_name,
            None,
            Some(&raw mut ty),
            Some(buf.as_mut_ptr()),
            Some(&raw mut bytes_len),
        )
    }
    .is_ok();
    // SAFETY: `handle` was opened above and is closed once.
    let _ = unsafe { RegCloseKey(handle) };
    if !read_ok {
        return None;
    }
    let words: Vec<u16> = buf[..(bytes_len as usize).min(buf.len())]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&w| w != 0)
        .collect();
    String::from_utf16(&words).ok()
}

/// Checks whether `root\Software\RegisteredApplications\Ecclesia PDF` points to a valid
/// `Capabilities` subkey, returning its `ApplicationIcon` value if present.
#[cfg(windows)]
fn registered_app_icon(root: windows::Win32::System::Registry::HKEY) -> Option<String> {
    let caps_path = read_reg_sz(root, r"Software\RegisteredApplications", APP_DISPLAY_NAME)?;
    read_reg_sz(root, &caps_path, "ApplicationIcon")
}

/// Checks whether `root` registers `APP_DISPLAY_NAME` pointing to `exe`.
#[cfg(windows)]
fn registered_app_matches_exe(root: windows::Win32::System::Registry::HKEY, exe: &Path) -> bool {
    let Some(icon_ref) = registered_app_icon(root) else {
        return false;
    };
    let exe_str = exe.display().to_string();
    let trimmed = icon_ref.trim();
    let path_part = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.rsplit_once(',').map_or(trimmed, |(p, _)| p).trim()
    };
    path_part.eq_ignore_ascii_case(&exe_str)
}

/// Opens Windows Default Apps directly on Ecclesia PDF's dedicated page (auto-selecting per-machine
/// vs per-user registration matching the running executable), where the user can click Windows 11's
/// "Set default" button.
///
/// # Errors
///
/// The settings could not be opened.
#[cfg(windows)]
pub fn open_default_apps() -> std::io::Result<()> {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let current_exe = std::env::current_exe().ok();
    let uri = if current_exe
        .as_deref()
        .is_some_and(|exe| registered_app_matches_exe(HKEY_LOCAL_MACHINE, exe))
    {
        "ms-settings:defaultapps?registeredAppMachine=Ecclesia%20PDF"
    } else if current_exe
        .as_deref()
        .is_some_and(|exe| registered_app_matches_exe(HKEY_CURRENT_USER, exe))
    {
        "ms-settings:defaultapps?registeredAppUser=Ecclesia%20PDF"
    } else if registered_app_icon(HKEY_LOCAL_MACHINE).is_some() {
        "ms-settings:defaultapps?registeredAppMachine=Ecclesia%20PDF"
    } else if registered_app_icon(HKEY_CURRENT_USER).is_some() {
        "ms-settings:defaultapps?registeredAppUser=Ecclesia%20PDF"
    } else {
        "ms-settings:defaultapps"
    };
    let target = HSTRING::from(uri);
    // SAFETY: COM is initialized per MSDN `ShellExecuteW` guidance; every string outlives the call.
    let result = unsafe {
        let coinit = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = coinit.is_ok();
        let res = ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL);
        if should_uninit {
            CoUninitialize();
        }
        res
    };
    // ShellExecute reports success with a value above 32.
    let code = result.0 as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "ShellExecuteW failed with status code {code}"
        )))
    }
}

/// Returns the installed Ecclesia File Manager executable when it is registered as the user's
/// default Windows file manager (`HKCU\Software\Classes\Directory\shell` ==
/// `EcclesiaFileManager.DefaultOpen`), so "Show in Folder" can invoke `ecclesia-fm.exe /select,`
/// directly instead of letting `explorer.exe` strip the selected file path.
#[cfg(windows)]
#[must_use]
pub fn default_ecclesia_file_manager_exe() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;

    let verb = read_reg_sz(HKEY_CURRENT_USER, r"Software\Classes\Directory\shell", "")?;
    if !verb
        .trim()
        .eq_ignore_ascii_case("EcclesiaFileManager.DefaultOpen")
    {
        return None;
    }
    let cmd = read_reg_sz(
        HKEY_CURRENT_USER,
        r"Software\Classes\Directory\shell\EcclesiaFileManager.DefaultOpen\command",
        "",
    )?;
    let exe_str = parse_command_exe_path(&cmd)?;
    let path = std::path::PathBuf::from(exe_str);
    path.is_file().then_some(path)
}

#[cfg(any(windows, test))]
fn parse_command_exe_path(cmd: &str) -> Option<&str> {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = &rest[..end];
        (!exe.is_empty()).then_some(exe)
    } else {
        let exe = trimmed.split_whitespace().next()?;
        (!exe.is_empty()).then_some(exe)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn registering_offers_every_type_and_lists_the_app_in_default_apps() {
        let exe = PathBuf::from(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe");
        let entries = entries(&exe, &["pdf", "md", "epub", "djvu", "png"], "Document");
        let value = |key: &str, name: Option<&str>| {
            entries
                .iter()
                .find(|entry| entry.key == key && entry.name.as_deref() == name)
                .map(|entry| entry.value.clone())
        };
        assert_eq!(
            value(r"Software\Classes\EcclesiaPDF.pdf\shell\open\command", None).as_deref(),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe" "%1""#)
        );
        for (ext, prog_id, icon_id) in [
            (".pdf", "EcclesiaPDF.pdf", 2u16),
            (".md", "EcclesiaPDF.md", 3u16),
            (".epub", "EcclesiaPDF.epub", 4u16),
            (".djvu", "EcclesiaPDF.djvu", 5u16),
            (".png", "EcclesiaPDF.png", 16u16),
        ] {
            let expected_icon = format!(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-{icon_id}"#);
            assert_eq!(
                value(&format!(r"Software\Classes\{prog_id}\DefaultIcon"), None).as_deref(),
                Some(expected_icon.as_str())
            );
            assert_eq!(
                value(
                    &format!(r"Software\Classes\{ext}\OpenWithProgids"),
                    Some(prog_id)
                )
                .as_deref(),
                Some("")
            );
            assert_eq!(
                value(
                    r"Software\EcclesiaPDF\Capabilities\FileAssociations",
                    Some(ext)
                )
                .as_deref(),
                Some(prog_id)
            );
        }
        assert_eq!(
            value(r"Software\RegisteredApplications", Some("Ecclesia PDF")).as_deref(),
            Some(r"Software\EcclesiaPDF\Capabilities")
        );
        assert!(
            value(r"Software\RegisteredApplications", Some("EcclesiaPDF")).is_none(),
            "only one canonical RegisteredApplications entry ('Ecclesia PDF') may be written"
        );
        assert_eq!(
            value(
                r"Software\EcclesiaPDF\Capabilities",
                Some("ApplicationIcon")
            )
            .as_deref(),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",0"#)
        );
        assert_eq!(
            value(
                r"Software\Classes\EcclesiaPDF.pdf\Application",
                Some("ApplicationName")
            )
            .as_deref(),
            Some("Ecclesia PDF")
        );
        assert_eq!(
            value(
                r"Software\Microsoft\Windows\CurrentVersion\App Paths\ecclesiapdf.exe",
                None
            )
            .as_deref(),
            Some(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe")
        );
        // Shared extensions never overwrite `(Default)` (the user's choice), while proprietary
        // `.expdf` does declare its default ProgID.
        assert!(
            !entries
                .iter()
                .any(|entry| entry.key == r"Software\Classes\.pdf" && entry.name.is_none())
        );
        let expdf_entries = super::entries(&exe, &["expdf"], "Document");
        assert!(expdf_entries.iter().any(|entry| {
            entry.key == r"Software\Classes\.expdf"
                && entry.name.is_none()
                && entry.value == "EcclesiaPDF.expdf"
        }));
    }

    #[test]
    fn tile_g2_style_shifts_default_icon_resource_ids_by_fifteen() {
        let exe = PathBuf::from(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe");
        let entries = entries_with_style(
            &exe,
            &["pdf", "md", "markdown", "djvu", "expdf", "jpg"],
            "Document",
            FileTypeIconStyle::TileG2,
        );
        let icon_for = |prog_id: &str| {
            entries
                .iter()
                .find(|e| {
                    e.key == format!(r"Software\Classes\{prog_id}\DefaultIcon") && e.name.is_none()
                })
                .map(|e| e.value.as_str())
        };
        assert_eq!(
            icon_for("EcclesiaPDF.pdf"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-17"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.md"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-18"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.markdown"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-18"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.djvu"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-20"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.expdf"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-30"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.jpg"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-31"#)
        );
    }

    #[test]
    fn pill_t1_style_shifts_default_icon_resource_ids_by_thirty() {
        let exe = PathBuf::from(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe");
        let entries = entries_with_style(
            &exe,
            &["pdf", "md", "markdown", "djvu", "expdf", "png"],
            "Document",
            FileTypeIconStyle::PillT1,
        );
        let icon_for = |prog_id: &str| {
            entries
                .iter()
                .find(|e| {
                    e.key == format!(r"Software\Classes\{prog_id}\DefaultIcon") && e.name.is_none()
                })
                .map(|e| e.value.as_str())
        };
        assert_eq!(
            icon_for("EcclesiaPDF.pdf"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-32"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.md"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-33"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.markdown"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-33"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.djvu"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-35"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.expdf"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-45"#)
        );
        assert_eq!(
            icon_for("EcclesiaPDF.png"),
            Some(r#""C:\Apps\EcclesiaPDF\ecclesiapdf.exe",-46"#)
        );
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::PillT1), 32);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::PillT1), 33);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::PillT1), 46);
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::InkT4), 47);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::InkT4), 48);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::InkT4), 61);
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::DiscG1), 62);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::DiscG1), 63);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::DiscG1), 76);
    }

    #[test]
    fn style_ids_round_trip() {
        for style in FileTypeIconStyle::ALL {
            assert_eq!(FileTypeIconStyle::from_id(style.id()), Some(style));
        }
        assert_eq!(
            FileTypeIconStyle::from_id("flush"),
            Some(FileTypeIconStyle::FlushT3)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("t1"),
            Some(FileTypeIconStyle::PillT1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("t4"),
            Some(FileTypeIconStyle::InkT4)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("g1"),
            Some(FileTypeIconStyle::DiscG1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("disc"),
            Some(FileTypeIconStyle::DiscG1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("PILL"),
            Some(FileTypeIconStyle::PillT1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("TILE"),
            Some(FileTypeIconStyle::TileG2)
        );
        assert_eq!(FileTypeIconStyle::from_id("unknown"), None);
    }

    #[test]
    fn parse_command_exe_path_extracts_quoted_and_unquoted_paths() {
        assert_eq!(
            parse_command_exe_path(
                r#""C:\Program Files\EcclesiaFileManager\ecclesia-fm.exe" "%1""#
            ),
            Some(r"C:\Program Files\EcclesiaFileManager\ecclesia-fm.exe")
        );
        assert_eq!(
            parse_command_exe_path(r"C:\Tools\ecclesia-fm.exe %1"),
            Some(r"C:\Tools\ecclesia-fm.exe")
        );
        assert_eq!(parse_command_exe_path(""), None);
    }
}
