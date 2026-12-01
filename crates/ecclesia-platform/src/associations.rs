//! File associations (plan K.19 step 1, R.11 step 2): the app offers to open its document types, per user, and the
//! user makes it the default in the system's own settings (Windows lets no app make itself the default).
//!
//! Windows: per-extension ProgIDs (`EcclesiaPDF.<ext>`) each pointing `DefaultIcon` at the embedded
//! per-filetype `RT_GROUP_ICON` resource (`"<exe>",-<id>`) for the chosen [`FileTypeIconStyle`]
//! (`TangoT3` = IDs 2..=16, `GnomeG2` = IDs 17..=31, `TangoT1` = IDs 32..=46), plus "Open with"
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

/// Embedded Windows Explorer per-filetype icon packs (must stay in sync with `crates/ecclesia-app/build.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileTypeIconStyle {
    /// Default pack: `T3` (Tango + Flush Matte Footer Band, `RT_GROUP_ICON` 2..=16).
    #[default]
    TangoT3,
    /// Optional Settings pack: `T1` (Tango Classic + Glossy Pill Footer, `RT_GROUP_ICON` 32..=46).
    TangoT1,
    /// Optional Settings pack: `T4` (Tango Clean Printed Ink, `RT_GROUP_ICON` 47..=61).
    TangoT4,
    /// Optional Settings pack: `G1` (GNOME Disc + Flat Rounded Chip, `RT_GROUP_ICON` 62..=76).
    GnomeG1,
    /// Optional Settings pack: `G2` (GNOME Desktop Tile + Flush Matte Footer Band, `RT_GROUP_ICON` 17..=31).
    GnomeG2,
}

impl FileTypeIconStyle {
    /// All selectable filetype icon styles in Settings display order.
    pub const ALL: [Self; 5] = [
        Self::TangoT3,
        Self::TangoT1,
        Self::TangoT4,
        Self::GnomeG1,
        Self::GnomeG2,
    ];

    /// Stable persisted identifier stored in `settings.toml` (`file_type_icon_style`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::TangoT3 => "t3",
            Self::TangoT1 => "t1",
            Self::TangoT4 => "t4",
            Self::GnomeG1 => "g1",
            Self::GnomeG2 => "g2",
        }
    }

    /// Parses a persisted style identifier (`"t3"`, `"t1"`, `"t4"`, `"g1"`, `"g2"` and readable aliases).
    #[must_use]
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "t3" | "tango" | "default" => Some(Self::TangoT3),
            "t1" | "tango_pill" | "pill" => Some(Self::TangoT1),
            "t4" | "tango_ink" | "ink" => Some(Self::TangoT4),
            "g1" | "gnome_disc" | "gnome_chip" => Some(Self::GnomeG1),
            "g2" | "gnome" => Some(Self::GnomeG2),
            _ => None,
        }
    }

    /// Offset added to the base `T3` `RT_GROUP_ICON` resource id (`0` T3, `15` G2, `30` T1, `45` T4, `60` G1).
    const fn group_offset(self) -> u16 {
        match self {
            Self::TangoT3 => 0,
            Self::GnomeG2 => 15,
            Self::TangoT1 => 30,
            Self::TangoT4 => 45,
            Self::GnomeG1 => 60,
        }
    }
}

/// Returns the embedded `RT_GROUP_ICON` resource id inside `ecclesiapdf.exe` for `extension`
/// (with or without a leading `.`) under `style`.
///
/// IDs `2..=16` correspond to `T3` (Tango), `17..=31` correspond to `G2` (GNOME), and `32..=46`
/// correspond to `T1` (Tango Glossy Pill), matching `FILETYPE_ICONS` in
/// `crates/ecclesia-app/build.rs` and `packaging/windows/build-msi.ps1`.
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
        | "j2k" | "jpx" | "jxr" | "wdp" | "hdp" | "pnm" | "pbm" | "pgm" | "ppm" | "pam" | "psd" => {
            "Image Document"
        }
        _ => return fallback.to_owned(),
    };
    format!("{APP_DISPLAY_NAME} — {label}")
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

/// What registering `exe` for `extensions` (without dots) writes under the default [`FileTypeIconStyle::TangoT3`].
#[must_use]
pub fn entries(exe: &Path, extensions: &[&str], description: &str) -> Vec<Entry> {
    entries_with_style(exe, extensions, description, FileTypeIconStyle::default())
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
    let exe_name = exe.file_name().map_or_else(
        || exe_text.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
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
        // RegisteredApplications & Capabilities (listed in Windows Settings > Default apps)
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
            r"Software\RegisteredApplications",
            Some(APP),
            capabilities.clone(),
        ),
        entry(
            r"Software\RegisteredApplications",
            Some(APP_DISPLAY_NAME),
            capabilities.clone(),
        ),
    ];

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
        let ext_desc = format_description(&ext_clean, description);

        entries.push(entry(format!(r"{classes}\{prog_id}"), None, ext_desc));
        entries.push(entry(
            format!(r"{classes}\{prog_id}"),
            Some("AppUserModelID"),
            APP_USER_MODEL_ID,
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\DefaultIcon"),
            None,
            icon_ref.clone(),
        ));
        entries.push(entry(
            format!(r"{classes}\{prog_id}\shell\open\command"),
            None,
            command.clone(),
        ));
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

/// Registers `exe` for `extensions` for this user using the default [`FileTypeIconStyle::TangoT3`] and notifies the shell.
///
/// # Errors
///
/// A registry write failed.
#[cfg(windows)]
pub fn register(exe: &Path, extensions: &[&str], description: &str) -> std::io::Result<()> {
    register_with_style(exe, extensions, description, FileTypeIconStyle::default())
}

/// Registers `exe` for `extensions` for this user with `style` (per-filetype `DefaultIcon`s) and
/// notifies Windows Explorer immediately via `SHChangeNotify(SHCNE_ASSOCCHANGED, ...)`.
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
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    use windows::core::{HSTRING, PCWSTR};

    for Entry { key, name, value } in entries_with_style(exe, extensions, description, style) {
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
    // SAFETY: no items are passed with SHCNE_ASSOCCHANGED.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

/// Opens the system's default-apps settings at the app, where the user makes it the default viewer.
///
/// # Errors
///
/// The settings could not be opened.
#[cfg(windows)]
pub fn open_default_apps() -> std::io::Result<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let target = HSTRING::from(format!("ms-settings:defaultapps?registeredAppUser={APP}"));
    // SAFETY: every string outlives the call; no window owns the request.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    // ShellExecute reports success with a value above 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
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
            value(r"Software\RegisteredApplications", Some("EcclesiaPDF")).as_deref(),
            Some(r"Software\EcclesiaPDF\Capabilities")
        );
        // The extension's own default (the user's choice) is never written directly.
        assert!(
            !entries
                .iter()
                .any(|entry| entry.key == r"Software\Classes\.pdf" && entry.name.is_none())
        );
    }

    #[test]
    fn gnome_g2_style_shifts_default_icon_resource_ids_by_fifteen() {
        let exe = PathBuf::from(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe");
        let entries = entries_with_style(
            &exe,
            &["pdf", "md", "markdown", "djvu", "expdf", "jpg"],
            "Document",
            FileTypeIconStyle::GnomeG2,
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
    fn tango_t1_style_shifts_default_icon_resource_ids_by_thirty() {
        let exe = PathBuf::from(r"C:\Apps\EcclesiaPDF\ecclesiapdf.exe");
        let entries = entries_with_style(
            &exe,
            &["pdf", "md", "markdown", "djvu", "expdf", "png"],
            "Document",
            FileTypeIconStyle::TangoT1,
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
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::TangoT1), 32);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::TangoT1), 33);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::TangoT1), 46);
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::TangoT4), 47);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::TangoT4), 48);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::TangoT4), 61);
        assert_eq!(icon_resource_id("pdf", FileTypeIconStyle::GnomeG1), 62);
        assert_eq!(icon_resource_id("md", FileTypeIconStyle::GnomeG1), 63);
        assert_eq!(icon_resource_id("png", FileTypeIconStyle::GnomeG1), 76);
    }

    #[test]
    fn style_ids_round_trip() {
        for style in FileTypeIconStyle::ALL {
            assert_eq!(FileTypeIconStyle::from_id(style.id()), Some(style));
        }
        assert_eq!(
            FileTypeIconStyle::from_id("tango"),
            Some(FileTypeIconStyle::TangoT3)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("t1"),
            Some(FileTypeIconStyle::TangoT1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("t4"),
            Some(FileTypeIconStyle::TangoT4)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("g1"),
            Some(FileTypeIconStyle::GnomeG1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("tango_pill"),
            Some(FileTypeIconStyle::TangoT1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("PILL"),
            Some(FileTypeIconStyle::TangoT1)
        );
        assert_eq!(
            FileTypeIconStyle::from_id("GNOME"),
            Some(FileTypeIconStyle::GnomeG2)
        );
        assert_eq!(FileTypeIconStyle::from_id("unknown"), None);
    }
}
