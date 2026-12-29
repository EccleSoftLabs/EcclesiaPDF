//! Over-the-air (OTA) application updates powered by `nsh-updater` (NSH v0.11.1), opt-in
//! automatic update notifications, and strict offline-by-default privacy controls.
//!
//! All outbound internet access is blocked by default (`offline_mode = true`), and automatic
//! update notifications are off by default (`update_notifications = false`). When the user
//! explicitly triggers a manual update check (via the bottom-left Update icon on the left sidebar
//! rail or **Settings -> About -> Check for updates**), or opts into automatic startup update
//! notifications, a scoped RAII [`OnlineUpdateSession`] temporarily permits HTTPS access strictly
//! to EcclesiaPDF's GitHub Releases manifest and verified release asset, then immediately returns
//! the application to offline mode as soon as the check or download completes, fails, or is
//! cancelled. Manual checks always run regardless of `offline_mode`, `update_notifications`, or
//! `skipped_update_version`.
//!
//! Verification, delta patching, directory swapping, and leftover cleanup delegate directly to
//! [`nsh_updater`] (`0.11.1`), guarded by [`is_safe_dedicated_install_dir`] so in-place updates
//! never touch sibling user files or shared directories, and clean restart / install-on-quit
//! integrate with [`nsh_core::restart`] and [`nsh_core::element::desktop::restart`] only after
//! every open window's edits save cleanly.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use nsh_base::{OpenChangeReason, PopoverEvent, button, popover, progress, theme, tooltip};
use nsh_core::desktop::WindowKind;
use nsh_core::element::AdaptiveColor;
use nsh_core::element::desktop::{OpenChange, WindowRef, open_window};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use nsh_updater::install::{Installation, Staged};
use nsh_updater::{Available, Config, Download};

use crate::list_dialog::{card, list_dialog};
use crate::settings::{self, Live, Settings};
use crate::shell::app_menu::{ShellIcon, check_mark, shell_icon};

/// `settings.toml` key controlling offline-by-default network blocking (`true` when absent).
pub(crate) const OFFLINE_MODE: &str = "offline_mode";

/// `settings.toml` key toggling opt-in automatic update checks on startup (`false` when absent).
pub(crate) const UPDATE_NOTIFICATIONS: &str = "update_notifications";

/// `settings.toml` key storing a release version skipped by the user for automatic notifications
/// (manual update checks always ignore this value).
pub(crate) const SKIPPED_UPDATE_VERSION: &str = "skipped_update_version";

/// Directory names belonging to shared user or OS locations that must never be swapped in place.
const FORBIDDEN_INSTALL_DIRS: &[&str] = &[
    "downloads",
    "desktop",
    "documents",
    "temp",
    "tmp",
    "public",
    "users",
];

/// MSVC C++ runtime DLLs bundled alongside `ecclesiapdf.exe` in Windows release archives.
const BUNDLED_CRT_DLLS: &[&str] = &["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

/// GitHub `owner/repo` publishing signed `latest.json` manifests and release archives.
pub(crate) const GITHUB_REPO: &str = "EccleSoftLabs/EcclesiaPDF";

/// Canonical GitHub repository URL.
pub(crate) const REPO_URL: &str = "https://github.com/EccleSoftLabs/EcclesiaPDF";

/// Canonical GitHub Releases URL.
pub(crate) const RELEASES_URL: &str = "https://github.com/EccleSoftLabs/EcclesiaPDF/releases";

/// Running application semantic version baked from `Cargo.toml`.
pub(crate) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// NSH runtime version string shown in Settings -> About.
pub(crate) const NSH_VERSION: &str = "0.11.1";

/// Default Ed25519 public key (base64, from `nsh keygen`'s `.pub`) for verifying signed
/// `latest.json.sig` release manifests from EccleSoftLabs.
const DEFAULT_PUBLIC_KEY: &str = "allZ/z9q+3q0zq95bZ4cqjvncRd8WFWm66c74ZoV9uQ=";

/// Optional compile-time Ed25519 public key override (base64) for custom/fork release pipelines.
const COMPILED_PUBLIC_KEY: Option<&str> = option_env!("ECCLESIA_UPDATER_PUBLIC_KEY");

/// Maximum manifest or signature file size accepted over HTTPS (2 MiB).
const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum streamed chunk buffer size when downloading update archives (64 KiB).
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// HTTP connect/response timeout for update manifest checks.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// HTTP timeout for streaming release archive downloads.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Tailwind classes for the linear OTA download/staging progress bar track.
const PROGRESS_TRACK: &str = "h-1.5 w-full rounded-full overflow-hidden bg-muted";
/// Tailwind classes for a determinate progress indicator fill.
const PROGRESS_INDICATOR: &str = "h-full rounded-full bg-primary";
/// Tailwind classes for an indeterminate progress indicator bar.
const PROGRESS_INDETERMINATE: &str = "h-full w-1/3 rounded-full bg-primary";

/// Auto-dismiss duration for the Up-to-date popup beside the left rail (also dismissible via
/// its OK button, clicking outside, or pressing Escape).
const UP_TO_DATE_DISMISS: Duration = Duration::from_secs(8);

/// Frame interval for the inline rotating loading ring while checking, downloading, or staging.
const SPINNER_TICK: Duration = Duration::from_millis(65);

/// Number of pre-rendered rotation frames for the inline SVG loading arc (`30 deg` per frame).
const SPINNER_FRAMES: usize = 12;

/// Default standalone Update window dimensions (resizable from all edges).
const UPDATE_WIN_WIDTH: f32 = 520.0;
const UPDATE_WIN_HEIGHT: f32 = 340.0;

/// Active count of user-authorized, scoped update network sessions.
static ONLINE_UPDATE_PERMITS: AtomicUsize = AtomicUsize::new(0);

/// Monotonic revision bumped whenever [`ONLINE_UPDATE_PERMITS`] changes, for reactive UI refresh.
static ONLINE_PERMIT_REV: AtomicU64 = AtomicU64::new(0);

/// Holds an unpacked, verified [`Staged`] update ready to swap in immediately.
static STAGED_UPDATE: Mutex<Option<(String, Staged)>> = Mutex::new(None);

/// Holds a verified [`Staged`] update deferred until the application exits cleanly.
static SCHEDULED_ON_QUIT: Mutex<Option<(String, Staged)>> = Mutex::new(None);

/// Returns whether offline-by-default mode is enabled in `settings` (`true` unless explicitly set
/// to `false` in `settings.toml`).
#[must_use]
pub(crate) fn is_offline_mode(settings: &Settings) -> bool {
    settings.flag(OFFLINE_MODE).unwrap_or(true)
}

/// Returns whether general non-updater network features (cloud AI providers, remote pack index)
/// are currently allowed by the user's offline setting.
#[must_use]
pub(crate) fn internet_allowed_for_feature(settings: &Settings) -> bool {
    !is_offline_mode(settings)
}

/// Returns whether opt-in automatic startup update notifications are enabled (`false` by default).
#[must_use]
pub(crate) fn update_notifications_enabled(settings: &Settings) -> bool {
    settings.flag(UPDATE_NOTIFICATIONS).unwrap_or(false)
}

/// Returns the release version string the user asked to skip for automatic notifications, if any.
#[must_use]
pub(crate) fn skipped_update_version(settings: &Settings) -> Option<String> {
    settings
        .text(SKIPPED_UPDATE_VERSION)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

/// Normalizes a release version tag by trimming whitespace and a single optional leading `v`/`V`.
#[must_use]
fn normalize_version(version: &str) -> &str {
    let trimmed = version.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
}

/// Returns `true` when `candidate_version` matches the persisted `skipped_update_version` setting.
///
/// Manual update checks must ignore this filter so users can always retrieve a skipped release on
/// demand.
#[must_use]
pub(crate) fn is_version_skipped(settings: &Settings, candidate_version: &str) -> bool {
    let Some(skipped) = skipped_update_version(settings) else {
        return false;
    };
    let normalized_skipped = normalize_version(&skipped);
    let normalized_candidate = normalize_version(candidate_version);
    !normalized_skipped.is_empty() && normalized_skipped.eq_ignore_ascii_case(normalized_candidate)
}

/// Returns whether an update check result for `candidate_version` should prompt the user given how
/// the check was initiated (`CheckOrigin::AutoStartup` honors `skipped_update_version`, whereas
/// manual checks always surface available updates).
#[must_use]
fn should_notify_update(settings: &Settings, candidate_version: &str, origin: CheckOrigin) -> bool {
    origin.is_manual() || !is_version_skipped(settings, candidate_version)
}

/// Resolves the best URL to open when the user chooses **Download Installer** on a build that
/// cannot self-replace in place: returns `update.url` directly if it already points to a native
/// installer, otherwise opens the GitHub Release tag page hosting the platform MSI/installer.
#[must_use]
pub(crate) fn installer_download_url(update: &AvailableUpdate) -> String {
    let lower = update.url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path.ends_with(".msi")
        || path.ends_with(".exe")
        || path.ends_with(".pkg")
        || path.ends_with(".dmg")
        || path.ends_with(".deb")
        || path.ends_with(".rpm")
        || path.ends_with(".appimage")
    {
        return update.url.clone();
    }
    let ver = normalize_version(&update.version);
    if ver.is_empty() {
        RELEASES_URL.to_owned()
    } else {
        format!("{RELEASES_URL}/tag/v{ver}")
    }
}

/// Returns whether a user-initiated scoped OTA update session currently holds temporary online
/// access.
#[must_use]
pub(crate) fn is_online_for_update() -> bool {
    ONLINE_UPDATE_PERMITS.load(Ordering::Acquire) > 0
}

/// RAII guard that temporarily enables outbound HTTPS strictly for a user-initiated OTA update
/// check or download and guarantees immediate return to offline mode on drop (including errors,
/// cancellation, or unwinding).
#[derive(Debug)]
pub(crate) struct OnlineUpdateSession {
    _private: (),
}

impl OnlineUpdateSession {
    /// Opens a temporary scoped online session for an explicit user update action.
    #[must_use]
    pub(crate) fn enter() -> Self {
        ONLINE_UPDATE_PERMITS.fetch_add(1, Ordering::AcqRel);
        ONLINE_PERMIT_REV.fetch_add(1, Ordering::Release);
        log::info!("updater: entering temporary online session for user-requested update");
        Self { _private: () }
    }
}

impl Drop for OnlineUpdateSession {
    fn drop(&mut self) {
        let prev = ONLINE_UPDATE_PERMITS.fetch_sub(1, Ordering::AcqRel);
        ONLINE_PERMIT_REV.fetch_add(1, Ordering::Release);
        if prev <= 1 {
            log::info!("updater: online session closed; returned to offline mode");
        }
    }
}

/// Builds the [`nsh_updater::Config`] describing EcclesiaPDF's release feed and running version.
#[must_use]
pub(crate) fn updater_config() -> Config {
    let mut cfg = Config::default();
    cfg.id = crate::APP_ID.to_owned();
    cfg.version = CURRENT_VERSION.to_owned();
    cfg.name = Some("Ecclesia PDF".to_owned());
    cfg.github = Some(GITHUB_REPO.to_owned());
    cfg.public_key = Some(
        COMPILED_PUBLIC_KEY
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .unwrap_or(DEFAULT_PUBLIC_KEY)
            .to_owned(),
    );
    cfg
}

/// Returns the platform identifier expected in `latest.json`'s `platforms` map (e.g.
/// `"windows-x86_64"`).
#[must_use]
pub(crate) fn current_platform() -> String {
    nsh_updater::platform()
}

/// Returns `true` when `exe` sits inside a Cargo build output directory (`target/debug` or
/// `target/release`), preventing self-updates from mutating a local development checkout.
#[must_use]
pub(crate) fn is_dev_build_exe(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase);
    let parent_name = dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        (parent_name.as_deref(), dir_name.as_deref()),
        (Some("target"), Some("debug" | "release"))
    ) || dir
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("deps"))
}

/// Resolves the candidate installation root directory for `exe` (the `.app` bundle on macOS when
/// packaged inside one, otherwise `exe.parent()`).
fn install_root_for_exe(exe: &Path) -> Option<&Path> {
    if cfg!(target_os = "macos")
        && let Some(bundle) = exe.parent().and_then(Path::parent).and_then(Path::parent)
        && bundle.extension().is_some_and(|e| e == "app")
    {
        return Some(bundle);
    }
    exe.parent()
}

/// Fail-closed check ensuring `root` is a dedicated EcclesiaPDF installation directory whose
/// contents may be replaced safely by `nsh-updater` without ever touching user or sibling files.
///
/// Refuses:
/// - Cargo development build directories (`is_dev_build_exe`),
/// - filesystem roots (`root.parent().is_none()`), user home directories, the OS temp root, or
///   shared directory names (`Downloads`, `Desktop`, `Documents`, `Temp`, `tmp`, `Public`,
///   `Users`),
/// - any unreadable directory, symlink, non-UTF-8 entry, portable data file (`settings.toml`,
///   `library.db`), user file, or unexpected subdirectory.
fn is_safe_dedicated_install_dir_inner(
    root: &Path,
    exe: &Path,
    allow_packaged_entries: bool,
) -> bool {
    if is_dev_build_exe(exe) {
        return false;
    }
    if exe.strip_prefix(root).is_err() {
        return false;
    }
    let Some(exe_name) = exe.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if root.parent().is_none() {
        return false;
    }
    let Some(dir_name) = root.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if FORBIDDEN_INSTALL_DIRS
        .iter()
        .any(|bad| dir_name.eq_ignore_ascii_case(bad))
    {
        return false;
    }
    if root == std::env::temp_dir() {
        return false;
    }
    for env_var in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(env_var)
            && Path::new(&home) == root
        {
            return false;
        }
    }

    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };

    let is_macos_bundle = cfg!(target_os = "macos") && root.extension().is_some_and(|e| e == "app");
    let mut saw_exe = false;
    let mut saw_bundle_contents = false;

    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(file_type) = entry.file_type() else {
            return false;
        };
        if file_type.is_symlink() {
            return false;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            return false;
        };

        if name_str.starts_with(".nsh-updater-") {
            continue;
        }
        if file_type.is_file() && name_str.eq_ignore_ascii_case(exe_name) {
            saw_exe = true;
            continue;
        }
        if file_type.is_file()
            && BUNDLED_CRT_DLLS
                .iter()
                .any(|dll| name_str.eq_ignore_ascii_case(dll))
        {
            continue;
        }
        if allow_packaged_entries
            && ((file_type.is_dir() && name_str.eq_ignore_ascii_case("nsh"))
                || (file_type.is_file() && name_str.eq_ignore_ascii_case("app.json")))
        {
            continue;
        }
        if allow_packaged_entries && is_macos_bundle && file_type.is_dir() && name_str == "Contents"
        {
            saw_bundle_contents = true;
            continue;
        }
        return false;
    }

    saw_exe || (saw_bundle_contents && exe.is_file())
}

/// Returns `true` only when `root` is a verified, dedicated EcclesiaPDF installation directory
/// containing exclusively EcclesiaPDF-owned binaries, bundled MSVC CRT DLLs, and `.nsh-updater-*`
/// entries (never shared folders like `Downloads` or portable folders holding user data).
#[must_use]
pub(crate) fn is_safe_dedicated_install_dir(root: &Path, exe: &Path) -> bool {
    is_safe_dedicated_install_dir_inner(root, exe, false)
}

/// Resolves a safe [`Installation`] for `exe` suitable for `nsh-updater` in-place replacement, or
/// returns `None` for dev builds, shared folders, portable folders, or any directory containing
/// non-EcclesiaPDF files or subdirectories.
#[must_use]
pub(crate) fn installation_for_exe(exe: &Path) -> Option<Installation> {
    if is_dev_build_exe(exe) {
        return None;
    }
    let root = install_root_for_exe(exe)?;
    let config_bytes = serde_json::to_vec(&updater_config()).ok();
    if let Some(bytes) = config_bytes.as_deref()
        && let Some(packaged) = Installation::of(exe, crate::APP_ID, bytes)
    {
        return is_safe_dedicated_install_dir_inner(root, exe, true).then_some(packaged);
    }
    if !is_safe_dedicated_install_dir(root, exe) {
        return None;
    }
    Installation::directory(root, exe)
}

/// Resolves the running [`Installation`] suitable for `nsh-updater` self-replacement, or `None`
/// for Cargo development builds, shared folders, or directories containing sibling files.
#[must_use]
pub(crate) fn current_installation() -> Option<Installation> {
    let exe = std::env::current_exe().ok()?;
    installation_for_exe(&exe)
}

/// Returns whether this running build can replace itself in place without elevation inside a
/// verified dedicated EcclesiaPDF install folder.
#[must_use]
pub(crate) fn can_self_install() -> bool {
    current_installation().is_some_and(|inst| inst.can_install())
}

/// Human-readable description of the running installation mode for Settings -> About.
#[must_use]
pub(crate) fn install_location_summary() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return t!("about.install_unknown");
    };
    if is_dev_build_exe(&exe) {
        return t!("about.install_dev");
    }
    let dir = exe
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| exe.display().to_string());
    match installation_for_exe(&exe) {
        Some(inst) if inst.can_install() => t!("about.install_writable", path = dir),
        Some(_) => t!("about.install_readonly", path = dir),
        None => t!("about.install_shared", path = dir),
    }
}

/// Cleans up `.nsh-updater-old-*` and orphaned `.nsh-updater-staged-*` directories left after a
/// prior OTA swap on Windows, strictly gated on [`current_installation`]. Call once during
/// desktop startup.
pub(crate) fn cleanup_leftovers() {
    if let Some(inst) = current_installation() {
        inst.remove_leftovers();
    }
}

/// Directory storing verified downloaded update archives and resumable `.part` files.
fn updates_dir() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-updates"))
        .join("updates")
}

/// Builds a `ureq` agent configured for verified HTTPS OTA requests.
fn build_http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(format!("EcclesiaPDF/{CURRENT_VERSION}"))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Error returned when checking the GitHub Releases feed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckError {
    /// No release or `latest.json` manifest has been published yet (HTTP 404).
    NoReleasePublished,
    /// Network, TLS, signature, or manifest validation error.
    Failed(String),
}

/// Fetches a small manifest/signature/notes file (bounded by `MAX_MANIFEST_BYTES`) inside an
/// active [`OnlineUpdateSession`].
fn fetch_small_bytes(_session: &OnlineUpdateSession, url: &str) -> Result<Vec<u8>, CheckError> {
    if !is_online_for_update() {
        return Err(CheckError::Failed(t!("updater.error.offline_blocked")));
    }
    let agent = build_http_agent(CHECK_TIMEOUT);
    let response = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|err| CheckError::Failed(format_ureq_error(err)))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(CheckError::NoReleasePublished);
    }
    if !(200..300).contains(&status) {
        return Err(CheckError::Failed(format!("HTTP {status} for {url}")));
    }
    let mut reader = response
        .into_body()
        .into_reader()
        .take(MAX_MANIFEST_BYTES + 1);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| CheckError::Failed(err.to_string()))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(CheckError::Failed(
            "update manifest exceeded maximum allowed size".to_owned(),
        ));
    }
    Ok(bytes)
}

/// Converts a `ureq::Error` into a concise, user-friendly explanation.
fn format_ureq_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::HostNotFound => t!("updater.error.no_connection"),
        ureq::Error::Timeout(_) => t!("updater.error.timeout"),
        ureq::Error::Io(io_err) => io_err.to_string(),
        other => other.to_string(),
    }
}

/// Result of checking GitHub Releases against [`updater_config`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckResult {
    UpToDate,
    NoReleaseYet,
    Available(AvailableUpdate),
}

/// Verified newer release metadata returned by [`nsh_updater::Config::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AvailableUpdate {
    pub(crate) version: String,
    pub(crate) notes: Option<String>,
    pub(crate) url: String,
    pub(crate) sha256: Option<String>,
    pub(crate) size: Option<u64>,
    pub(crate) can_self_install: bool,
}

impl AvailableUpdate {
    fn from_nsh(available: Available, notes: Option<String>, can_install: bool) -> Self {
        let has_archive = available.sha256.is_some()
            && (available.url.to_ascii_lowercase().ends_with(".zip")
                || available.url.to_ascii_lowercase().ends_with(".tar.gz")
                || available.url.to_ascii_lowercase().ends_with(".tgz"));
        Self {
            version: available.version,
            notes,
            url: available.url,
            sha256: available.sha256,
            size: available.size,
            can_self_install: can_install && has_archive,
        }
    }
}

/// Checks GitHub Releases using `nsh-updater`'s manifest verification inside `session`.
fn check_for_update_blocking(
    session: &OnlineUpdateSession,
    config: &Config,
    locale: &str,
) -> Result<CheckResult, String> {
    let manifest_url = config.manifest_url();
    let manifest_bytes = match fetch_small_bytes(session, &manifest_url) {
        Ok(bytes) => bytes,
        Err(CheckError::NoReleasePublished) => return Ok(CheckResult::NoReleaseYet),
        Err(CheckError::Failed(msg)) => return Err(msg),
    };
    let sig_bytes = if let Some(sig_url) = config.signature_url() {
        match fetch_small_bytes(session, &sig_url) {
            Ok(bytes) => Some(bytes),
            Err(CheckError::NoReleasePublished) => {
                return Err("manifest signature (latest.json.sig) is missing".to_owned());
            }
            Err(CheckError::Failed(msg)) => return Err(msg),
        }
    } else {
        None
    };

    let platform = current_platform();
    let available = config
        .check(&manifest_bytes, sig_bytes.as_deref(), &platform)
        .map_err(|err| err.to_string())?;
    let Some(available) = available else {
        return Ok(CheckResult::UpToDate);
    };

    let mut resolved_notes = available.notes.clone();
    if let Some(notes_file) = nsh_updater::notes_for(&available.localized_notes, locale)
        && let Ok(raw) = fetch_small_bytes(session, &notes_file.url)
        && let Ok(text) = nsh_updater::open_notes(notes_file, raw)
    {
        resolved_notes = Some(text);
    }

    Ok(CheckResult::Available(AvailableUpdate::from_nsh(
        available,
        resolved_notes,
        can_self_install(),
    )))
}

/// Returns the filename extension preserved for `nsh-updater`'s archive unpacker.
fn archive_extension(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path.ends_with(".tar.gz") || path.ends_with(".tgz") {
        "tar.gz"
    } else if path.ends_with(".msi") {
        "msi"
    } else {
        "zip"
    }
}

/// Downloads `update.url` into `dir` with HTTP `Range` resume, streaming SHA-256 verification via
/// [`nsh_updater::Download`], and cooperative cancellation.
fn download_verified_asset(
    _session: &OnlineUpdateSession,
    update: &AvailableUpdate,
    dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    if !is_online_for_update() {
        return Err(t!("updater.error.offline_blocked"));
    }
    let sha256 = update
        .sha256
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "release manifest did not provide an archive SHA-256 checksum".to_owned())?;
    let sha_lower = sha256.to_ascii_lowercase();
    fs::create_dir_all(dir).map_err(|err| format!("cannot create updates folder: {err}"))?;

    let ext = archive_extension(&update.url);
    let final_path = dir.join(format!("download-{sha_lower}.{ext}"));
    if final_path.is_file() && verify_existing_file(&final_path, &sha_lower, update.size) {
        let len = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        on_progress(len, update.size.or(Some(len)));
        return Ok(final_path);
    }

    let part_path = dir.join(format!("download-{sha_lower}.part"));
    // Remove stale `.part` files belonging to older downloads.
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("download-") && name.ends_with(".part") && entry.path() != part_path
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    // Attempt once with resume if a `.part` file exists, falling back cleanly to a fresh transfer.
    for attempt in 0..2 {
        if cancel.load(Ordering::Acquire) {
            let _ = fs::remove_file(&part_path);
            return Err(t!("updater.error.cancelled"));
        }
        let existing_len = if attempt == 0 {
            fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0)
        } else {
            let _ = fs::remove_file(&part_path);
            0
        };
        match stream_download_attempt(
            &update.url,
            &part_path,
            &sha_lower,
            update.size,
            existing_len,
            cancel,
            &mut on_progress,
        ) {
            Ok(()) => {
                if final_path.exists() {
                    let _ = fs::remove_file(&final_path);
                }
                fs::rename(&part_path, &final_path)
                    .map_err(|err| format!("cannot finalize downloaded update: {err}"))?;
                return Ok(final_path);
            }
            Err(err) if attempt == 0 && existing_len > 0 && !cancel.load(Ordering::Acquire) => {
                log::warn!("updater: resumed download failed ({err}); retrying fresh download");
                let _ = fs::remove_file(&part_path);
            }
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    let _ = fs::remove_file(&part_path);
                }
                return Err(err);
            }
        }
    }
    Err("update download failed".to_owned())
}

/// Checks whether a previously downloaded file already matches `expected_sha256` and `expected_size`.
fn verify_existing_file(path: &Path, expected_sha256: &str, expected_size: Option<u64>) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut dl = Download::new(expected_sha256, expected_size);
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if dl.update(&buf[..n]).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    dl.finish().is_ok()
}

/// Executes a single HTTP download (resuming from `resume_from` when `> 0`) and verifies the full
/// file through [`nsh_updater::Download`].
fn stream_download_attempt(
    url: &str,
    part_path: &Path,
    expected_sha256: &str,
    expected_size: Option<u64>,
    resume_from: u64,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let agent = build_http_agent(DOWNLOAD_TIMEOUT);
    let mut req = agent.get(url).header("Accept-Encoding", "identity");
    if resume_from > 0 {
        req = req.header("Range", &format!("bytes={resume_from}-"));
    }
    let response = req.call().map_err(format_ureq_error)?;
    let status = response.status().as_u16();
    let resumed = status == 206 && resume_from > 0;
    if status != 200 && !resumed {
        return Err(format!("HTTP {status} downloading update archive"));
    }
    let content_len = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let total_expected = expected_size
        .or_else(|| content_len.map(|len| if resumed { len + resume_from } else { len }));

    let mut verifier = Download::new(expected_sha256, expected_size);
    let mut file = if resumed {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(part_path)
            .map_err(|err| err.to_string())?;
        // Hash the already-downloaded prefix so the final SHA-256 covers byte 0..end.
        let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
        let mut remaining = resume_from;
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = f.read(&mut buf[..want]).map_err(|err| err.to_string())?;
            if n == 0 {
                return Err("partial file truncated before resume offset".to_owned());
            }
            verifier.update(&buf[..n]).map_err(|err| err.to_string())?;
            remaining -= n as u64;
        }
        f.seek(SeekFrom::Start(resume_from))
            .map_err(|err| err.to_string())?;
        f.set_len(resume_from).map_err(|err| err.to_string())?;
        f
    } else {
        File::create(part_path).map_err(|err| err.to_string())?
    };

    let mut received = if resumed { resume_from } else { 0 };
    on_progress(received, total_expected);

    let mut reader = response.into_body().into_reader();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(t!("updater.error.cancelled"));
        }
        let n = reader.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        received = verifier.update(&buf[..n]).map_err(|err| err.to_string())?;
        file.write_all(&buf[..n]).map_err(|err| err.to_string())?;
        on_progress(received, total_expected);
    }
    file.flush().map_err(|err| err.to_string())?;
    drop(file);
    verifier.finish().map_err(|err| err.to_string())
}

/// Replaces any staged update handle ready for immediate install.
fn store_staged(version: String, staged: Staged) {
    if let Ok(mut guard) = SCHEDULED_ON_QUIT.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = STAGED_UPDATE.lock() {
        *guard = Some((version, staged));
    }
}

/// Takes any staged update handle ready to finish (checking both immediate and install-on-quit slots).
fn take_staged() -> Option<(String, Staged)> {
    let staged = STAGED_UPDATE.lock().ok().and_then(|mut g| g.take());
    if staged.is_some() {
        return staged;
    }
    SCHEDULED_ON_QUIT.lock().ok().and_then(|mut g| g.take())
}

/// Returns whether a staged update is waiting in memory (either immediately or on quit).
fn has_staged() -> bool {
    STAGED_UPDATE.lock().is_ok_and(|g| g.is_some())
        || SCHEDULED_ON_QUIT.lock().is_ok_and(|g| g.is_some())
}

/// Takes a staged entry from `primary` (falling back to `fallback`), executes `before_restart`,
/// and restores the entry back into `primary` if saving fails so the update is never swapped over
/// unsaved work and does not need to be re-downloaded.
fn take_after_verified_save<T>(
    primary: &Mutex<Option<(String, T)>>,
    fallback: &Mutex<Option<(String, T)>>,
    before_restart: impl FnOnce() -> Result<(), String>,
) -> Result<(String, T), String> {
    let taken = primary
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .or_else(|| fallback.lock().ok().and_then(|mut g| g.take()));
    let Some((version, staged)) = taken else {
        return Err("no staged update is ready to install".to_owned());
    };
    if let Err(err) = before_restart() {
        if let Ok(mut guard) = primary.lock() {
            *guard = Some((version, staged));
        }
        return Err(err);
    }
    Ok((version, staged))
}

/// Completes the staged OTA installation now and asks NSH to restart the application cleanly.
///
/// Refuses to swap or restart if `before_restart()` fails (restoring the staged update for retry)
/// or if [`current_installation`] reports that the install directory is no longer safe (TOCTOU
/// defense right before `staged.finish()`).
fn finish_and_restart_now(
    before_restart: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let (version, staged) =
        take_after_verified_save(&STAGED_UPDATE, &SCHEDULED_ON_QUIT, before_restart)?;
    if current_installation().is_none() {
        return Err(t!("updater.error.unsafe_install_dir"));
    }
    nsh_core::restart::remember_program();
    let _new_exe = staged.finish().map_err(|err| err.to_string())?;
    log::info!("updater: installed v{version}; requesting clean restart");
    nsh_core::element::desktop::restart();
    Ok(())
}

/// Defers the staged OTA directory swap until the application exits cleanly.
fn schedule_install_on_quit() -> Result<String, String> {
    let Some((version, staged)) = take_staged() else {
        return Err("no staged update is ready to install".to_owned());
    };
    if let Ok(mut guard) = SCHEDULED_ON_QUIT.lock() {
        *guard = Some((version.clone(), staged));
    }
    Ok(version)
}

/// Completes any update deferred via **Install on Quit** right before the desktop process exits,
/// after re-verifying that the install directory is still a safe dedicated folder.
pub(crate) fn finish_scheduled_on_exit() {
    let pending = SCHEDULED_ON_QUIT.lock().ok().and_then(|mut g| g.take());
    if let Some((version, staged)) = pending {
        if current_installation().is_none() {
            log::error!(
                "updater: aborted install-on-quit swap for v{version} because install directory is not a safe dedicated folder"
            );
            return;
        }
        if let Err(err) = staged.finish() {
            log::error!("updater: install-on-quit swap for v{version} failed: {err}");
        } else {
            log::info!("updater: applied v{version} cleanly on exit");
        }
    }
}

/// Opens `url` in the system browser (used for GitHub links and manual downloads).
pub(crate) fn open_url_in_browser(url: &str) {
    let target = url.to_owned();
    spawn(async move {
        let _ = open_url(&target).await;
    });
}

/// Formats a byte count cleanly in megabytes (e.g. `"14.2 MB"`).
#[must_use]
pub(crate) fn format_megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// Formats download progress as `"3.2 MB / 21.4 MB · 15%"` or `"3.2 MB"`.
#[must_use]
pub(crate) fn format_progress(received: u64, total: Option<u64>) -> String {
    match total.filter(|&t| t > 0) {
        Some(total) => {
            let pct = ((received as f64 / total as f64) * 100.0)
                .clamp(0.0, 100.0)
                .round() as u64;
            format!(
                "{} / {} \u{00B7} {pct}%",
                format_megabytes(received),
                format_megabytes(total)
            )
        }
        None => format_megabytes(received),
    }
}

/// Returns a lazily cached monochrome `#ffffff` rotating arc SVG data URI for `frame` (`0..12`).
fn spinner_frame_uri(frame: u8) -> String {
    static FRAMES: [OnceLock<String>; SPINNER_FRAMES] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let idx = usize::from(frame) % SPINNER_FRAMES;
    FRAMES[idx]
        .get_or_init(|| {
            let angle = idx * 30;
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"28\" height=\"28\" viewBox=\"0 0 28 28\">\
                 <circle cx=\"14\" cy=\"14\" r=\"11.2\" fill=\"none\" stroke=\"#ffffff\" stroke-opacity=\"0.22\" stroke-width=\"2.2\"/>\
                 <circle cx=\"14\" cy=\"14\" r=\"11.2\" fill=\"none\" stroke=\"#ffffff\" stroke-width=\"2.2\" \
                 stroke-linecap=\"round\" stroke-dasharray=\"20 52\" transform=\"rotate({angle} 14 14)\"/>\
                 </svg>"
            );
            format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(svg.as_bytes())
            )
        })
        .clone()
}

/// Renders a crisp, theme-tinted rotating loading arc at `size` px driven by `frame`.
fn spinner_ring(
    size: f32,
    frame: Signal<u8>,
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> impl IntoElement {
    image(move || spinner_frame_uri(frame.get()))
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .object_fit(ResizeMode::Contain)
        .tint_color(color)
        .accessibility_elements_hidden(true)
}

/// Current local HH:MM timestamp string (UTC fallback-free) for "Last checked" display.
fn now_timestamp_label() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mins_of_day = (secs / 60) % (24 * 60);
    let hours = mins_of_day / 60;
    let mins = mins_of_day % 60;
    format!("{hours:02}:{mins:02} UTC")
}

/// Live UI state machine for OTA updates, shared between the bottom-left Update rail button, the
/// resizable Update popup window, and **Settings -> About**.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum UpdatePhase {
    /// Idle in offline mode (no check run yet in this session).
    Idle,
    /// Temporarily online, checking GitHub Releases for a newer version.
    Checking,
    /// Already on the latest published release; returned to offline mode.
    UpToDate,
    /// No GitHub Release has been published yet; returned to offline mode.
    NoReleaseYet,
    /// A newer version was verified in `latest.json`; returned to offline mode pending install.
    Available(AvailableUpdate),
    /// Temporarily online, streaming and SHA-256-verifying the update archive.
    Downloading {
        update: AvailableUpdate,
        received: u64,
        total: Option<u64>,
    },
    /// Download finished (already back in offline mode); unpacking and validating archive.
    Staging { version: String },
    /// Staged and verified offline; ready to swap & relaunch or install on quit.
    ReadyToRestart {
        version: String,
        notes: Option<String>,
    },
    /// Scheduled to finish swapping on normal application exit.
    ScheduledOnQuit { version: String },
    /// Failed (offline mode automatically restored); displays actionable reason.
    Failed(String),
}

impl UpdatePhase {
    /// Whether an active network check, download, or staging step is currently running.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Staging { .. }
        )
    }

    /// Whether a newer release is available, staged, or scheduled to apply.
    #[must_use]
    pub(crate) fn has_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_) | Self::ReadyToRestart { .. } | Self::ScheduledOnQuit { .. }
        )
    }
}

/// How an OTA update check was initiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckOrigin {
    /// User clicked the bottom-left Update rail icon (or ran Check for updates while rail visible).
    ManualRail,
    /// User clicked Check for updates in Settings -> About or the standalone Update window.
    ManualWindow,
    /// Silent background check triggered shortly after startup when `update_notifications = true`.
    AutoStartup,
}

impl CheckOrigin {
    /// Returns `true` when the user explicitly requested the check.
    const fn is_manual(self) -> bool {
        !matches!(self, Self::AutoStartup)
    }
}

/// Callback run before restarting into a staged update to save dirty documents across windows.
type SaveBeforeRestartHook = Rc<dyn Fn() -> Result<(), String>>;

/// Reactive handle to the application's OTA updater state, anchored rail popover, and standalone
/// resizable Update window.
#[derive(Clone, Copy)]
pub(crate) struct UpdaterState {
    live: Live,
    phase: Signal<UpdatePhase>,
    online_active: Signal<bool>,
    last_checked: Signal<Option<String>>,
    rail_popover_open: Signal<bool>,
    check_gen: Signal<u64>,
    cancel: Stored<Arc<AtomicBool>>,
    window: Stored<Option<WindowRef>>,
    fallback_open: Signal<bool>,
    save_before_restart: Stored<Option<SaveBeforeRestartHook>>,
    rail_visible: Stored<Option<Rc<dyn Fn() -> bool>>>,
    auto_check_ran: Stored<bool>,
}

impl UpdaterState {
    /// Creates a new offline-by-default [`UpdaterState`].
    pub(crate) fn new(live: Live) -> Self {
        Self {
            live,
            phase: signal(UpdatePhase::Idle),
            online_active: signal(false),
            last_checked: signal(None),
            rail_popover_open: signal(false),
            check_gen: signal(0),
            cancel: stored(Arc::new(AtomicBool::new(false))),
            window: stored(None),
            fallback_open: signal(false),
            save_before_restart: stored(None),
            rail_visible: stored(None),
            auto_check_ran: stored(false),
        }
    }

    /// Whether the anchored popout / inline pill beside the bottom-left Update icon is open.
    pub(crate) fn is_rail_popover_open(self) -> bool {
        self.rail_popover_open.get()
    }

    /// Shows or hides the anchored popout beside the bottom-left Update icon.
    pub(crate) fn set_rail_popover_open(self, open: bool) {
        let _ = self.rail_popover_open.try_set(open);
    }

    /// Registers the callback invoked to flush open drafts and PDF edits right before restarting
    /// into an installed update. Returning `Err(reason)` aborts the swap and restart while keeping
    /// the staged update intact for retry.
    pub(crate) fn set_save_before_restart(self, save: impl Fn() -> Result<(), String> + 'static) {
        let _ = self.save_before_restart.replace(Some(Rc::new(save)));
    }

    /// Registers a probe reporting whether the left icon rail is currently visible so background
    /// automatic update notifications open beside the rail icon or fall back to the standalone
    /// Update window when the rail is hidden.
    pub(crate) fn set_rail_visible_probe(self, probe: impl Fn() -> bool + 'static) {
        let _ = self.rail_visible.replace(Some(Rc::new(probe)));
    }

    /// Current reactive [`UpdatePhase`].
    pub(crate) fn phase(self) -> UpdatePhase {
        self.phase.get()
    }

    /// Whether the updater currently holds a temporary online session permit.
    pub(crate) fn is_temporarily_online(self) -> bool {
        self.online_active.get()
    }

    /// Timestamp label of the most recent completed check in this session, if any.
    pub(crate) fn last_checked(self) -> Option<String> {
        self.last_checked.get()
    }

    /// Whether the modal fallback dialog is open (always `false` when using a standalone window).
    pub(crate) fn is_modal_open(self) -> bool {
        self.fallback_open.get()
    }

    /// Tooltip text shown on the bottom-left Update rail icon.
    pub(crate) fn rail_tooltip(self) -> String {
        match self.phase.get() {
            UpdatePhase::Idle => {
                if self.live.read(is_offline_mode) {
                    t!("updater.rail_tip.offline")
                } else {
                    t!("updater.rail_tip.idle")
                }
            }
            UpdatePhase::Checking => t!("updater.status.checking"),
            UpdatePhase::UpToDate => t!("updater.status.up_to_date", version = CURRENT_VERSION),
            UpdatePhase::NoReleaseYet => {
                t!("updater.status.no_release_yet", version = CURRENT_VERSION)
            }
            UpdatePhase::Available(u) => t!("updater.status.available", version = u.version),
            UpdatePhase::Downloading {
                update,
                received,
                total,
            } => t!(
                "updater.status.downloading",
                version = update.version,
                progress = format_progress(received, total)
            ),
            UpdatePhase::Staging { version } => {
                t!("updater.status.staging", version = version)
            }
            UpdatePhase::ReadyToRestart { version, .. } => {
                t!("updater.status.ready", version = version)
            }
            UpdatePhase::ScheduledOnQuit { version } => {
                t!("updater.status.on_quit", version = version)
            }
            UpdatePhase::Failed(_) => t!("updater.rail_tip.retry"),
        }
    }

    /// Opens the resizable standalone Update window (or focuses it if already open).
    pub(crate) fn open_window(self) {
        if let Some(existing) = self.window.try_with(|w| w.clone()).flatten() {
            existing.focus();
            return;
        }
        let live = self.live;
        let win = nsh_core::element::desktop::window()
            .id("ecclesia-updater")
            .kind(WindowKind::Normal)
            .title(move || t!("updater.window_title"))
            .default_size(size(px(UPDATE_WIN_WIDTH), px(UPDATE_WIN_HEIGHT)))
            .restore_bounds(true)
            .on_open_change(move |ev: &OpenChange| {
                if ev.open {
                    crate::app_icon::apply_current_window_icon(live);
                } else {
                    let _ = self.window.try_with(|slot| *slot = None);
                }
            })
            .content(move || {
                spawn(async move {
                    next_frame().await;
                    crate::app_icon::apply_current_window_icon(live);
                });
                let close = move || self.close_window();
                let in_fields = KeyOptions {
                    when: When::Always,
                    ..KeyOptions::default()
                };
                on_key_with("escape", in_fields, move |_| close());
                view()
                    .flex_1()
                    .direction(move || live.read(crate::l10n::direction))
                    .bg(move || theme().background)
                    .child(updater_panel_body(self, Some(close)))
            });

        match open_window(win) {
            Some(win_ref) => {
                let _ = self.window.replace(Some(win_ref));
                self.fallback_open.set(false);
            }
            None => {
                self.fallback_open.set(true);
            }
        }
    }

    /// Closes the Update window / fallback modal.
    pub(crate) fn close_window(self) {
        let _ = self.fallback_open.try_set(false);
        if let Some(win) = self.window.try_with(Option::take).flatten() {
            win.close();
        }
    }

    /// Renders the modal fallback dialog when a multi-window desktop host is unavailable.
    pub(crate) fn fallback_dialog(self) -> impl IntoElement {
        let close = move || self.close_window();
        list_dialog(
            t!("updater.window_title"),
            close,
            card(updater_panel_body(self, Some(close)))
                .w(px(UPDATE_WIN_WIDTH))
                .min_h(px(260.0)),
        )
    }

    /// Cancels an active download (returning to offline mode immediately).
    pub(crate) fn cancel_active(self) {
        let _ = self.cancel.try_with(|flag| {
            flag.store(true, Ordering::Release);
        });
    }

    /// Explicit manual check-only flow (used by **Settings -> About -> Check for updates**):
    /// always checks GitHub Releases regardless of offline mode, update notifications, or skipped
    /// versions, and immediately returns to offline mode.
    pub(crate) fn check_only(self) {
        self.start_check(CheckOrigin::ManualWindow);
    }

    /// Flow triggered by clicking the bottom-left Update rail icon (or `CheckForUpdates` while the
    /// rail is visible): always checks regardless of offline mode, update notifications, or
    /// skipped versions, displays the inline rotating ring while checking, and shows the clear
    /// result popup beside the rail icon.
    pub(crate) fn trigger_from_rail(self) {
        let current = self.phase.get_untracked();
        if current.is_busy() || current.has_update() {
            let next = !self.rail_popover_open.get_untracked();
            self.rail_popover_open.set(next);
            return;
        }
        self.rail_popover_open.set(true);
        self.start_check(CheckOrigin::ManualRail);
    }

    /// Flow triggered when the left rail is hidden (e.g. via Command Palette or Help menu): opens
    /// the standalone resizable Update window and runs a manual scoped check.
    pub(crate) fn trigger_in_window(self) {
        self.rail_popover_open.set(false);
        self.open_window();
        let current = self.phase.get_untracked();
        if current.is_busy() || current.has_update() {
            return;
        }
        self.start_check(CheckOrigin::ManualWindow);
    }

    /// Runs a silent one-time background update check shortly after startup when the user opted in
    /// via **Automatic update notifications** (`update_notifications = true`).
    ///
    /// Stays completely silent (`UpdatePhase::Idle`, no popup or error) when notifications are
    /// disabled, up to date, offline/failed, or when the latest release matches
    /// `skipped_update_version`.
    pub(crate) fn maybe_auto_check_on_startup(self) {
        let already_ran = self
            .auto_check_ran
            .try_with(|ran| std::mem::replace(ran, true))
            .unwrap_or(true);
        if already_ran {
            return;
        }
        if !untracked(|| self.live.read(update_notifications_enabled)) {
            return;
        }
        if self.last_checked.get_untracked().is_some() {
            return;
        }
        self.start_check(CheckOrigin::AutoStartup);
    }

    /// Persists `version` in `settings.toml` (`skipped_update_version`) so automatic startup
    /// notifications stay quiet for that release, closes the rail popover, and clears the active
    /// available-update prompt.
    pub(crate) fn skip_version(self, version: &str) {
        let trimmed = version.trim();
        if !trimmed.is_empty() {
            let owned = trimmed.to_owned();
            self.live.change(|s| {
                s.set_text(SKIPPED_UPDATE_VERSION, Some(&owned));
            });
        }
        let _ = self.rail_popover_open.try_set(false);
        if matches!(self.phase.get_untracked(), UpdatePhase::Available(_)) {
            let _ = self.phase.try_set(UpdatePhase::Idle);
        }
    }

    fn start_check(self, origin: CheckOrigin) {
        let current = self.phase.get_untracked();
        if current.is_busy() {
            return;
        }
        if !origin.is_manual() && current.has_update() {
            return;
        }
        let gen_id = self.check_gen.get_untracked().wrapping_add(1);
        self.check_gen.set(gen_id);
        let cancel = Arc::new(AtomicBool::new(false));
        let _ = self.cancel.try_with(|slot| *slot = Arc::clone(&cancel));
        let locale = self
            .live
            .read(|s| s.text(crate::l10n::LANGUAGE_KEY).unwrap_or("en").to_owned());
        let config = updater_config();

        if origin.is_manual() {
            self.phase.set(UpdatePhase::Checking);
            self.online_active.set(true);
        }

        spawn(async move {
            let checked = blocking(move || {
                let session = OnlineUpdateSession::enter();
                let res = check_for_update_blocking(&session, &config, &locale);
                drop(session);
                res
            })
            .await;

            let _ = self.online_active.try_set(is_online_for_update());
            let still_current = untracked(|| self.check_gen.try_get()) == Some(gen_id);
            if !still_current {
                return;
            }

            if !origin.is_manual() {
                if let Ok(Ok(CheckResult::Available(update))) = checked {
                    let should_prompt = untracked(|| {
                        self.live.read(|s| {
                            update_notifications_enabled(s)
                                && should_notify_update(s, &update.version, origin)
                        })
                    });
                    if should_prompt {
                        let _ = self.last_checked.try_set(Some(now_timestamp_label()));
                        let _ = self.phase.try_set(UpdatePhase::Available(update));
                        let rail_probe = self.rail_visible.try_with(|slot| slot.clone()).flatten();
                        let show_rail = rail_probe.is_none_or(|f| f());
                        if show_rail {
                            let _ = self.rail_popover_open.try_set(true);
                        } else {
                            self.open_window();
                        }
                    }
                }
                return;
            }

            let _ = self.last_checked.try_set(Some(now_timestamp_label()));
            let from_rail = origin == CheckOrigin::ManualRail;

            let schedule_auto_dismiss = move || {
                if !from_rail {
                    return;
                }
                drop(set_timeout(UP_TO_DATE_DISMISS, move || {
                    let same_gen = untracked(|| self.check_gen.try_get()) == Some(gen_id);
                    let dismissible = untracked(|| self.phase.try_get()).is_some_and(|p| {
                        matches!(p, UpdatePhase::UpToDate | UpdatePhase::NoReleaseYet)
                    });
                    if same_gen && dismissible {
                        let _ = self.rail_popover_open.try_set(false);
                    }
                }));
            };

            match checked {
                Ok(Ok(CheckResult::UpToDate)) => {
                    let _ = self.phase.try_set(UpdatePhase::UpToDate);
                    schedule_auto_dismiss();
                }
                Ok(Ok(CheckResult::NoReleaseYet)) => {
                    let _ = self.phase.try_set(UpdatePhase::NoReleaseYet);
                    schedule_auto_dismiss();
                }
                Ok(Ok(CheckResult::Available(update))) => {
                    let _ = self.phase.try_set(UpdatePhase::Available(update));
                    if from_rail {
                        let _ = self.rail_popover_open.try_set(true);
                    }
                }
                Ok(Err(err)) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err));
                    if from_rail {
                        let _ = self.rail_popover_open.try_set(true);
                    }
                }
                Err(err) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err.to_string()));
                    if from_rail {
                        let _ = self.rail_popover_open.try_set(true);
                    }
                }
            }
        });
    }

    /// Temporarily goes online to download & SHA-256-verify `update`, drops back to offline mode
    /// immediately upon transfer completion, and stages the verified archive with `nsh-updater`.
    pub(crate) fn download_and_stage(self, update: AvailableUpdate) {
        if self.phase.get_untracked().is_busy() {
            return;
        }
        if untracked(|| self.live.read(|s| is_version_skipped(s, &update.version))) {
            self.live
                .change(|s| s.set_text(SKIPPED_UPDATE_VERSION, None));
        }
        if !update.can_self_install {
            let installer_url = installer_download_url(&update);
            self.open_release_url(&installer_url);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let _ = self.cancel.try_with(|slot| *slot = Arc::clone(&cancel));
        let progress_received = Arc::new(AtomicU64::new(0));
        let progress_total = Arc::new(AtomicU64::new(update.size.unwrap_or(0)));
        let done_flag = Arc::new(AtomicBool::new(false));

        self.phase.set(UpdatePhase::Downloading {
            update: update.clone(),
            received: 0,
            total: update.size,
        });
        self.online_active.set(true);

        // Poll atomic download counters smoothly on the UI thread while streaming in background.
        let poll_task = {
            let update_ui = update.clone();
            let rx_ctr = Arc::clone(&progress_received);
            let tot_ctr = Arc::clone(&progress_total);
            let finished = Arc::clone(&done_flag);
            set_interval(Duration::from_millis(90), move || {
                if finished.load(Ordering::Acquire) {
                    return;
                }
                let received = rx_ctr.load(Ordering::Acquire);
                let tot = tot_ctr.load(Ordering::Acquire);
                let total = (tot > 0).then_some(tot);
                let still_dl = untracked(|| self.phase.try_get())
                    .is_some_and(|p| matches!(p, UpdatePhase::Downloading { .. }));
                if still_dl {
                    let _ = self.phase.try_set(UpdatePhase::Downloading {
                        update: update_ui.clone(),
                        received,
                        total,
                    });
                }
            })
        };

        let dir = updates_dir();
        let update_for_dl = update.clone();
        let rx_worker = Arc::clone(&progress_received);
        let tot_worker = Arc::clone(&progress_total);
        let cancel_worker = Arc::clone(&cancel);

        spawn(async move {
            // Step 1: Scoped online download + SHA-256 verification (immediately returns offline).
            let downloaded = blocking(move || {
                let session = OnlineUpdateSession::enter();
                let res = download_verified_asset(
                    &session,
                    &update_for_dl,
                    &dir,
                    &cancel_worker,
                    |rec, tot| {
                        rx_worker.store(rec, Ordering::Release);
                        if let Some(t) = tot {
                            tot_worker.store(t, Ordering::Release);
                        }
                    },
                );
                drop(session);
                res
            })
            .await;

            done_flag.store(true, Ordering::Release);
            poll_task.cancel();
            let _ = self.online_active.try_set(is_online_for_update());

            let archive_path = match downloaded {
                Ok(Ok(path)) => path,
                Ok(Err(err)) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err));
                    return;
                }
                Err(err) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err.to_string()));
                    return;
                }
            };

            // Step 2: Re-verify safe dedicated install dir before offline staging with `nsh-updater`.
            let version = update.version.clone();
            let notes = update.notes.clone();
            let _ = self.phase.try_set(UpdatePhase::Staging {
                version: version.clone(),
            });
            let ver_stage = version.clone();
            let unsafe_msg = t!("updater.error.unsafe_install_dir");
            let staged = blocking(move || {
                let inst = current_installation().ok_or(unsafe_msg)?;
                let staged = inst.stage(&archive_path).map_err(|err| err.to_string())?;
                store_staged(ver_stage, staged);
                Ok::<(), String>(())
            })
            .await;

            match staged {
                Ok(Ok(())) => {
                    let _ = self
                        .phase
                        .try_set(UpdatePhase::ReadyToRestart { version, notes });
                }
                Ok(Err(err)) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err));
                }
                Err(err) => {
                    let _ = self.phase.try_set(UpdatePhase::Failed(err.to_string()));
                }
            }
        });
    }

    /// Applies the staged update now and restarts EcclesiaPDF cleanly, aborting safely if any
    /// open window fails to save or if the install folder is no longer safe.
    pub(crate) fn install_and_relaunch(self) {
        if !has_staged() {
            return;
        }
        let save_cb = self
            .save_before_restart
            .try_with(|slot| slot.clone())
            .flatten();
        let res = finish_and_restart_now(move || match save_cb {
            Some(save) => save(),
            None => Ok(()),
        });
        if let Err(err) = res {
            let _ = self.phase.try_set(UpdatePhase::Failed(err));
        }
    }

    /// Defers swapping the staged update until the user closes EcclesiaPDF.
    pub(crate) fn install_on_quit(self) {
        match schedule_install_on_quit() {
            Ok(version) => {
                let _ = self.phase.try_set(UpdatePhase::ScheduledOnQuit { version });
            }
            Err(err) => {
                let _ = self.phase.try_set(UpdatePhase::Failed(err));
            }
        }
    }

    /// Opens `url` in the system browser (used for release pages or read-only system installs).
    pub(crate) fn open_release_url(self, url: &str) {
        open_url_in_browser(url);
    }
}

/// Primary or secondary action button styled to match EcclesiaPDF's theme tokens.
fn updater_button(
    label: impl Fn() -> String + Copy + 'static,
    primary: bool,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .accessibility_label(move || Some(SharedString::from(label())))
        .disabled(disabled)
        .on_press(on_press)
        .h(px(32.0))
        .px(px(14.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(move || {
            if primary {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if primary {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .items_center()
        .justify_center()
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .disabled_style(|s| s.opacity(0.45))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(label)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .text_color(move || {
                    if primary {
                        theme().primary_foreground
                    } else {
                        theme().secondary_foreground
                    }
                }),
        )
}

/// Pill showing whether EcclesiaPDF is currently in Offline mode or temporarily online for an
/// explicit user-triggered update.
pub(crate) fn network_status_pill(state: UpdaterState) -> impl IntoElement {
    let online = move || state.is_temporarily_online();
    let offline_pref = move || state.live.read(is_offline_mode);
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(9.0))
        .py(px(3.0))
        .rounded_full()
        .border_1()
        .border_color(move || {
            if online() {
                theme().primary
            } else {
                theme().border
            }
        })
        .bg(move || {
            if online() {
                theme().accent
            } else {
                theme().muted
            }
        })
        .child(view().w(px(7.0)).h(px(7.0)).rounded_full().bg(move || {
            if online() {
                theme().primary
            } else if offline_pref() {
                theme().muted_foreground
            } else {
                theme().primary
            }
        }))
        .child(
            text(move || {
                if online() {
                    t!("updater.network.temporary_online")
                } else if offline_pref() {
                    t!("updater.network.offline_default")
                } else {
                    t!("updater.network.online_allowed")
                }
            })
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                if online() {
                    theme().foreground
                } else {
                    theme().muted_foreground
                }
            }),
        )
}

/// Compact bottom-left Update rail icon with an inline rotating loading ring while checking or
/// downloading, a subtle notification dot when an update is available or staged, and an anchored
/// non-blocking right-side popover (inline pill while checking/up-to-date, anchored card when an
/// update is ready to download or install).
pub(crate) fn rail_update_widget(
    live: Live,
    updater: UpdaterState,
    icon_px: f32,
    btn_side: f32,
) -> impl IntoElement {
    let spinner_frame = signal(0u8);
    // Run the 65 ms spinner interval ONLY while an update check, download, or staging step is
    // active (0% idle CPU and honors system reduced-motion).
    effect(move || {
        let busy = updater.phase().is_busy();
        if busy && !reduce_motion() {
            let task = set_interval(SPINNER_TICK, move || {
                if let Some(cur) = untracked(|| spinner_frame.try_get()) {
                    let _ = spinner_frame.try_set((cur + 1) % (SPINNER_FRAMES as u8));
                }
            });
            cleanup(move || task.cancel());
        } else {
            let _ = spinner_frame.try_set(0);
        }
    });

    let teal_active = crate::toolbar_icons::IconAccent::Teal
        .adaptive(crate::toolbar_icons::IconColorState::Normal);
    let jewel_active = crate::toolbar_icons::semantic_shell_icon_color(
        ShellIcon::RailUpdate,
        crate::toolbar_icons::IconColorState::Normal,
    );
    let jewel_rest = crate::toolbar_icons::semantic_shell_icon_color(
        ShellIcon::RailUpdate,
        crate::toolbar_icons::IconColorState::Subtle,
    );
    let is_busy = move || updater.phase().is_busy();
    let has_update = move || updater.phase().has_update();
    let highlighted = move || is_busy() || has_update() || updater.is_rail_popover_open();
    let ring_size = (btn_side - 3.0).max(22.0);
    let inner_icon = move || {
        if is_busy() {
            (icon_px * 0.72).clamp(11.0, 20.0)
        } else {
            icon_px
        }
    };

    // Single pressable `view()` trigger (NO nested `button()`) so `popover()`'s own `.on_press`
    // handler receives 100% of mouse and keyboard activations directly.
    let trigger = view()
        .flex_shrink_0()
        .role(AccessibilityRole::Button)
        .label(t!("command.check_for_updates"))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .relative()
        .w(px(btn_side))
        .h(px(btn_side))
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .style_when(highlighted, |s| s.bg(move || theme().sidebar_accent))
        .hover(|s| s.bg(move || theme().sidebar_accent))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_1().border_color(move || theme().ring))
        .tooltip(
            tooltip()
                .placement(Placement::Right)
                .delay(250.0)
                .offset(px(6.0))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(move || theme().popover)
                .border_1()
                .border_color(move || theme().border)
                .shadow_md()
                .child(
                    text(move || updater.rail_tooltip())
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().popover_foreground),
                ),
        )
        .child(dynamic(move || {
            let sz = inner_icon();
            untracked(move || {
                shell_icon(ShellIcon::RailUpdate, sz, move || {
                    if crate::toolbar_icons::active_color_mode(live).is_luminous() {
                        if highlighted() {
                            jewel_active
                        } else {
                            jewel_rest
                        }
                    } else if is_busy() || has_update() {
                        teal_active
                    } else {
                        theme().muted_foreground
                    }
                })
                .into_element()
            })
        }))
        .child(when(is_busy, move || {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .pointer_events(PointerEvents::None)
                .child(spinner_ring(ring_size, spinner_frame, move || teal_active))
        }))
        .child(when(
            move || has_update() && !is_busy(),
            move || {
                view()
                    .absolute()
                    .top(px(3.0))
                    .right(px(3.0))
                    .w(px(6.5))
                    .h(px(6.5))
                    .rounded_full()
                    .pointer_events(PointerEvents::None)
                    .bg(move || teal_active)
            },
        ));

    popover()
        .open(move || Some(updater.is_rail_popover_open()))
        .on_open_change(move |ev: &PopoverEvent| {
            if let &PopoverEvent::OpenChange(next, reason) = ev {
                if reason == OpenChangeReason::TriggerPress {
                    updater.trigger_from_rail();
                } else {
                    updater.set_rail_popover_open(next);
                }
            }
        })
        .placement(Placement::Right)
        .align(Align::End)
        .offset(px(8.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child(dynamic(move || {
            let phase = updater.phase();
            untracked(move || rail_popover_surface(updater, phase, spinner_frame)).into_element()
        }))
}

/// Compact pill or anchored card displayed beside the bottom-left Update rail icon.
fn rail_popover_surface(
    state: UpdaterState,
    phase: UpdatePhase,
    spinner_frame: Signal<u8>,
) -> View {
    let teal_accent = crate::toolbar_icons::IconAccent::Teal
        .adaptive(crate::toolbar_icons::IconColorState::Normal);
    let emerald_accent = crate::toolbar_icons::IconAccent::Emerald
        .adaptive(crate::toolbar_icons::IconColorState::Normal);
    let dismiss = move || state.set_rail_popover_open(false);

    let pill_shell = move || {
        view()
            .direction(move || state.live.read(crate::l10n::direction))
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().popover)
            .shadow_md()
    };

    let card_shell = move |width: f32| {
        view()
            .direction(move || state.live.read(crate::l10n::direction))
            .w(px(width))
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().popover)
            .shadow_lg()
    };

    let dismiss_pill_button = move || {
        button()
            .accessibility_label(t!("updater.action.dismiss"))
            .on_press(dismiss)
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().secondary)
            .items_center()
            .justify_center()
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .focus_visible(|s| s.border_2().border_color(move || theme().ring))
            .child(
                text(move || t!("updater.action.dismiss"))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || theme().secondary_foreground),
            )
    };

    let offline_chip = move || {
        view()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .px(px(8.0))
            .py(px(2.5))
            .rounded_full()
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().muted)
            .child(
                view()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(move || theme().muted_foreground),
            )
            .child(
                text(move || t!("updater.badge.offline"))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().muted_foreground),
            )
    };

    match phase {
        UpdatePhase::Idle | UpdatePhase::Checking => pill_shell()
            .child(spinner_ring(16.0, spinner_frame, move || teal_accent))
            .child(
                text(move || t!("updater.status.checking"))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || theme().popover_foreground),
            )
            .child(network_status_pill(state)),
        UpdatePhase::UpToDate | UpdatePhase::NoReleaseYet => pill_shell()
            .child(check_mark(13.0, move || emerald_accent))
            .child(
                text(move || t!("updater.pill.up_to_date", version = CURRENT_VERSION))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .text_color(move || theme().popover_foreground),
            )
            .child(dismiss_pill_button()),
        UpdatePhase::Available(update) => {
            let ver = update.version.clone();
            let skip_ver = update.version.clone();
            let notes = update.notes.clone().filter(|n| !n.trim().is_empty());
            let can_install = update.can_self_install;
            let dl_update = update.clone();
            let installer_url = installer_download_url(&update);

            let mut card = card_shell(380.0).child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                text(move || t!("updater.card.available_title"))
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                view()
                                    .px(px(7.0))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(move || theme().muted)
                                    .child(
                                        text(format!("v{ver}"))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .tabular_nums()
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            ),
                    )
                    .child(offline_chip()),
            );

            if let Some(notes_text) = notes {
                card = card.child(
                    view()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().card)
                        .overflow_hidden()
                        .child(
                            crate::scroll_bar::popup_scroll(
                                view().p(px(10.0)).child(
                                    text(notes_text)
                                        .text_size(px(12.0))
                                        .text_color(move || theme().popover_foreground),
                                ),
                            )
                            .max_h(px(116.0)),
                        ),
                );
            }

            if !can_install {
                card = card.child(
                    text(move || t!("updater.status.manual_install_hint"))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                );
            }

            let mut actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0));
            let mut left_btns = view().flex_row().flex_wrap().items_center().gap(px(8.0));
            if can_install {
                left_btns = left_btns.child(updater_button(
                    || t!("updater.action.download_install"),
                    true,
                    || false,
                    move || state.download_and_stage(dl_update.clone()),
                ));
            } else {
                left_btns = left_btns.child(updater_button(
                    || t!("updater.action.download_installer"),
                    true,
                    || false,
                    move || {
                        dismiss();
                        state.open_release_url(&installer_url);
                    },
                ));
            }
            left_btns = left_btns
                .child(updater_button(
                    || t!("updater.action.skip_update"),
                    false,
                    || false,
                    move || state.skip_version(&skip_ver),
                ))
                .child(updater_button(
                    || t!("updater.action.later"),
                    false,
                    || false,
                    dismiss,
                ));
            actions = actions.child(left_btns).child(
                button()
                    .accessibility_label(t!("updater.action.open_window"))
                    .on_press(move || {
                        dismiss();
                        state.open_window();
                    })
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(move || theme().muted))
                    .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                    .child(
                        text(move || t!("updater.action.details"))
                            .text_size(px(11.5))
                            .text_color(move || theme().muted_foreground),
                    ),
            );
            card.child(actions)
        }
        UpdatePhase::Downloading {
            update,
            received,
            total,
        } => {
            let ver = update.version.clone();
            let pct = total
                .filter(|&t| t > 0)
                .map(|t| (received as f32 / t as f32 * 100.0).clamp(0.0, 100.0));
            let metrics = format_progress(received, total);
            card_shell(348.0)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            text(move || {
                                t!("updater.card.downloading_title", version = ver.clone())
                            })
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                        )
                        .child(network_status_pill(state)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            text(move || t!("updater.card.release_archive"))
                                .text_size(px(11.5))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            text(metrics)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .tabular_nums()
                                .text_color(move || theme().popover_foreground),
                        ),
                )
                .child(
                    progress()
                        .value(pct.unwrap_or(0.0))
                        .indeterminate(pct.is_none())
                        .track_class(PROGRESS_TRACK)
                        .indicator_class(if pct.is_none() {
                            PROGRESS_INDETERMINATE
                        } else {
                            PROGRESS_INDICATOR
                        }),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(check_mark(11.5, move || emerald_accent))
                        .child(
                            text(move || t!("updater.card.sha256_note"))
                                .text_size(px(11.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(view().flex_row().items_center().child(updater_button(
                    || t!("updater.action.cancel"),
                    false,
                    || false,
                    move || state.cancel_active(),
                )))
        }
        UpdatePhase::Staging { version } => card_shell(336.0)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(spinner_ring(15.0, spinner_frame, move || teal_accent))
                            .child(
                                text(move || {
                                    t!("updater.status.staging", version = version.clone())
                                })
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().popover_foreground),
                            ),
                    )
                    .child(offline_chip()),
            )
            .child(
                progress()
                    .value(100.0)
                    .indeterminate(true)
                    .track_class(PROGRESS_TRACK)
                    .indicator_class(PROGRESS_INDETERMINATE),
            ),
        UpdatePhase::ReadyToRestart { version, .. } => card_shell(352.0)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        view()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().accent)
                            .items_center()
                            .justify_center()
                            .child(check_mark(14.0, move || emerald_accent)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(1.5))
                            .child(
                                text(move || t!("updater.status.ready", version = version.clone()))
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                text(move || t!("updater.card.staged_subtitle"))
                                    .text_size(px(11.5))
                                    .text_color(move || theme().muted_foreground),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().card)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(check_mark(12.0, move || emerald_accent))
                            .child(
                                text(move || t!("updater.status.returned_offline"))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().popover_foreground),
                            ),
                    )
                    .child(offline_chip()),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(updater_button(
                        || t!("updater.action.install_relaunch"),
                        true,
                        || false,
                        move || state.install_and_relaunch(),
                    ))
                    .child(updater_button(
                        || t!("updater.action.install_on_quit"),
                        false,
                        || false,
                        move || {
                            state.install_on_quit();
                            dismiss();
                        },
                    )),
            ),
        UpdatePhase::ScheduledOnQuit { version } => card_shell(344.0)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(check_mark(13.0, move || emerald_accent))
                            .child(
                                text(move || {
                                    t!("updater.status.on_quit", version = version.clone())
                                })
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().popover_foreground),
                            ),
                    )
                    .child(offline_chip()),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(updater_button(
                        || t!("updater.action.install_relaunch"),
                        true,
                        || false,
                        move || state.install_and_relaunch(),
                    ))
                    .child(updater_button(
                        || t!("updater.action.later"),
                        false,
                        || false,
                        dismiss,
                    )),
            ),
        UpdatePhase::Failed(err) => {
            let staged_ready = has_staged();
            let mut actions = view().flex_row().flex_wrap().items_center().gap(px(8.0));
            if staged_ready {
                actions = actions.child(updater_button(
                    || t!("updater.action.install_relaunch"),
                    true,
                    || false,
                    move || state.install_and_relaunch(),
                ));
            } else {
                actions = actions.child(updater_button(
                    || t!("updater.action.retry"),
                    true,
                    || false,
                    move || state.start_check(CheckOrigin::ManualRail),
                ));
            }
            actions = actions.child(updater_button(
                || t!("updater.action.later"),
                false,
                || false,
                dismiss,
            ));
            card_shell(356.0)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            text(move || t!("updater.status.failed", reason = err.clone()))
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(12.5))
                                .text_color(move || theme().destructive),
                        )
                        .child(offline_chip()),
                )
                .child(
                    text(move || t!("updater.status.returned_offline"))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                )
                .child(actions)
        }
    }
}

/// Shared body for the standalone resizable Update window and modal fallback.
fn updater_panel_body<F>(state: UpdaterState, close: Option<F>) -> View
where
    F: Fn() + Copy + 'static,
{
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(3.0))
                .child(
                    text(move || t!("updater.window_title"))
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || {
                        t!(
                            "updater.current_version_line",
                            version = CURRENT_VERSION,
                            platform = current_platform()
                        )
                    })
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
                ),
        )
        .child(network_status_pill(state));

    let body = dynamic(move || {
        let phase = state.phase();
        untracked(move || updater_status_view(state, phase, close)).into_element()
    });

    view()
        .flex_1()
        .p(px(22.0))
        .gap(px(16.0))
        .child(header)
        .child(view().h(px(1.0)).w_full().bg(move || theme().border))
        .child(body)
}

/// Renders live phase-specific update status, optional release notes, download progress bar, and
/// action buttons (reused by both the Update popup window and **Settings -> About**).
pub(crate) fn updater_status_view<F>(
    state: UpdaterState,
    phase: UpdatePhase,
    close: Option<F>,
) -> View
where
    F: Fn() + Copy + 'static,
{
    let mut col = view().flex_1().min_h(px(0.0)).gap(px(12.0));

    match phase {
        UpdatePhase::Idle => {
            col = col
                .child(
                    text(move || t!("updater.status.idle_hint"))
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(updater_button(
                            || t!("updater.action.check_now"),
                            true,
                            || false,
                            move || state.check_only(),
                        ))
                        .child(updater_button(
                            || t!("updater.action.view_releases"),
                            false,
                            || false,
                            move || state.open_release_url(RELEASES_URL),
                        )),
                );
        }
        UpdatePhase::Checking => {
            col = col
                .child(
                    text(move || t!("updater.status.checking"))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    progress()
                        .value(0.0)
                        .indeterminate(true)
                        .track_class(PROGRESS_TRACK)
                        .indicator_class(PROGRESS_INDETERMINATE),
                )
                .child(
                    text(move || t!("updater.status.checking_offline_note"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                );
        }
        UpdatePhase::UpToDate => {
            col = col
                .child(
                    text(move || t!("updater.status.up_to_date", version = CURRENT_VERSION))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("updater.status.returned_offline"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(updater_button(
                            || t!("updater.action.check_again"),
                            false,
                            || false,
                            move || state.check_only(),
                        ))
                        .child(updater_button(
                            || t!("updater.action.view_releases"),
                            false,
                            || false,
                            move || state.open_release_url(RELEASES_URL),
                        )),
                );
        }
        UpdatePhase::NoReleaseYet => {
            col = col
                .child(
                    text(move || t!("updater.status.no_release_yet", version = CURRENT_VERSION))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("updater.status.no_release_hint"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(updater_button(
                            || t!("updater.action.check_again"),
                            false,
                            || false,
                            move || state.check_only(),
                        ))
                        .child(updater_button(
                            || t!("updater.action.view_releases"),
                            false,
                            || false,
                            move || state.open_release_url(RELEASES_URL),
                        )),
                );
        }
        UpdatePhase::Available(update) => {
            let ver = update.version.clone();
            let skip_ver = update.version.clone();
            let notes = update.notes.clone().filter(|n| !n.trim().is_empty());
            let can_install = update.can_self_install;
            let dl_update = update.clone();
            let installer_url = installer_download_url(&update);
            col = col.child(
                text(move || t!("updater.status.available_detail", version = ver.clone()))
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().foreground),
            );
            if let Some(notes_text) = notes {
                col = col.child(
                    view()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().card)
                        .overflow_hidden()
                        .child(
                            crate::scroll_bar::popup_scroll(
                                view().p(px(10.0)).child(
                                    text(notes_text)
                                        .text_size(px(12.5))
                                        .text_color(move || theme().popover_foreground),
                                ),
                            )
                            .max_h(px(160.0)),
                        ),
                );
            }
            if !can_install {
                col = col.child(
                    text(move || t!("updater.status.manual_install_hint"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                );
            }
            let mut actions = view().flex_row().flex_wrap().items_center().gap(px(8.0));
            if can_install {
                actions = actions.child(updater_button(
                    || t!("updater.action.download_install"),
                    true,
                    || false,
                    move || state.download_and_stage(dl_update.clone()),
                ));
            } else {
                actions = actions.child(updater_button(
                    || t!("updater.action.download_installer"),
                    true,
                    || false,
                    move || state.open_release_url(&installer_url),
                ));
            }
            actions = actions.child(updater_button(
                || t!("updater.action.skip_update"),
                false,
                || false,
                move || {
                    state.skip_version(&skip_ver);
                    if let Some(close) = close {
                        close();
                    }
                },
            ));
            if let Some(close) = close {
                actions = actions.child(updater_button(
                    || t!("updater.action.later"),
                    false,
                    || false,
                    close,
                ));
            } else {
                actions = actions.child(updater_button(
                    || t!("updater.action.view_releases"),
                    false,
                    || false,
                    move || state.open_release_url(RELEASES_URL),
                ));
            }
            col = col.child(actions);
        }
        UpdatePhase::Downloading {
            update,
            received,
            total,
        } => {
            let ver = update.version.clone();
            let pct = total
                .filter(|&t| t > 0)
                .map(|t| (received as f32 / t as f32 * 100.0).clamp(0.0, 100.0));
            let label = format_progress(received, total);
            col = col
                .child(
                    text(move || {
                        t!(
                            "updater.status.downloading",
                            version = ver.clone(),
                            progress = label.clone()
                        )
                    })
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .tabular_nums()
                    .text_color(move || theme().foreground),
                )
                .child(
                    progress()
                        .value(pct.unwrap_or(0.0))
                        .indeterminate(pct.is_none())
                        .track_class(PROGRESS_TRACK)
                        .indicator_class(if pct.is_none() {
                            PROGRESS_INDETERMINATE
                        } else {
                            PROGRESS_INDICATOR
                        }),
                )
                .child(view().flex_row().items_center().child(updater_button(
                    || t!("updater.action.cancel"),
                    false,
                    || false,
                    move || state.cancel_active(),
                )));
        }
        UpdatePhase::Staging { version } => {
            col = col
                .child(
                    text(move || t!("updater.status.staging", version = version.clone()))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    progress()
                        .value(100.0)
                        .indeterminate(true)
                        .track_class(PROGRESS_TRACK)
                        .indicator_class(PROGRESS_INDETERMINATE),
                );
        }
        UpdatePhase::ReadyToRestart { version, notes } => {
            col = col
                .child(
                    text(move || t!("updater.status.ready", version = version.clone()))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("updater.status.returned_offline"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                );
            if let Some(notes_text) = notes.filter(|n| !n.trim().is_empty()) {
                col = col.child(
                    view()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().card)
                        .overflow_hidden()
                        .child(
                            crate::scroll_bar::popup_scroll(
                                view().p(px(10.0)).child(
                                    text(notes_text)
                                        .text_size(px(12.5))
                                        .text_color(move || theme().popover_foreground),
                                ),
                            )
                            .max_h(px(130.0)),
                        ),
                );
            }
            col = col.child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(updater_button(
                        || t!("updater.action.install_relaunch"),
                        true,
                        || false,
                        move || state.install_and_relaunch(),
                    ))
                    .child(updater_button(
                        || t!("updater.action.install_on_quit"),
                        false,
                        || false,
                        move || {
                            state.install_on_quit();
                            if let Some(close) = close {
                                close();
                            }
                        },
                    )),
            );
        }
        UpdatePhase::ScheduledOnQuit { version } => {
            col = col
                .child(
                    text(move || t!("updater.status.on_quit", version = version.clone()))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("updater.status.returned_offline"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(updater_button(
                            || t!("updater.action.install_relaunch"),
                            true,
                            || false,
                            move || state.install_and_relaunch(),
                        )),
                );
        }
        UpdatePhase::Failed(err) => {
            let staged_ready = has_staged();
            let mut actions = view().flex_row().flex_wrap().items_center().gap(px(8.0));
            if staged_ready {
                actions = actions
                    .child(updater_button(
                        || t!("updater.action.install_relaunch"),
                        true,
                        || false,
                        move || state.install_and_relaunch(),
                    ))
                    .child(updater_button(
                        || t!("updater.action.check_again"),
                        false,
                        || false,
                        move || state.check_only(),
                    ));
            } else {
                actions = actions
                    .child(updater_button(
                        || t!("updater.action.retry"),
                        true,
                        || false,
                        move || state.check_only(),
                    ))
                    .child(updater_button(
                        || t!("updater.action.view_releases"),
                        false,
                        || false,
                        move || state.open_release_url(RELEASES_URL),
                    ));
            }
            col = col
                .child(
                    text(move || t!("updater.status.failed", reason = err.clone()))
                        .text_size(px(13.0))
                        .text_color(move || theme().destructive),
                )
                .child(
                    text(move || t!("updater.status.returned_offline"))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(actions);
        }
    }

    if let Some(ts) = state.last_checked() {
        col = col.child(
            text(move || t!("updater.last_checked", time = ts.clone()))
                .text_size(px(11.5))
                .text_color(move || theme().muted_foreground),
        );
    }

    col
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_mode_defaults_to_true_and_round_trips() {
        let mut settings = Settings::default();
        assert!(is_offline_mode(&settings));
        assert!(!internet_allowed_for_feature(&settings));

        settings.set_flag(OFFLINE_MODE, Some(false));
        assert!(!is_offline_mode(&settings));
        assert!(internet_allowed_for_feature(&settings));

        settings.set_flag(OFFLINE_MODE, None);
        assert!(is_offline_mode(&settings));
    }

    #[test]
    fn online_update_session_is_strictly_scoped_and_restores_offline_on_drop() {
        assert!(!is_online_for_update());
        {
            let _session = OnlineUpdateSession::enter();
            assert!(is_online_for_update());
            {
                let _nested = OnlineUpdateSession::enter();
                assert!(is_online_for_update());
            }
            assert!(is_online_for_update());
        }
        assert!(!is_online_for_update());
    }

    #[test]
    fn updater_config_is_valid_and_targets_official_github_releases() {
        let cfg = updater_config();
        assert!(cfg.validate().is_ok(), "updater config must validate");
        assert_eq!(cfg.id, crate::APP_ID);
        assert_eq!(cfg.version, CURRENT_VERSION);
        assert_eq!(
            cfg.manifest_url(),
            "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/latest/download/latest.json"
        );
        assert_eq!(
            cfg.signature_url().as_deref(),
            Some(
                "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/latest/download/latest.json.sig"
            )
        );
    }

    #[test]
    fn dev_build_exe_detector_protects_cargo_target_dirs() {
        let debug_exe = PathBuf::from("EcclesiaPDF")
            .join("target")
            .join("debug")
            .join("ecclesiapdf.exe");
        let release_exe = PathBuf::from("EcclesiaPDF")
            .join("target")
            .join("release")
            .join("ecclesiapdf.exe");
        let user_install = PathBuf::from("Programs")
            .join("EcclesiaPDF")
            .join("ecclesiapdf.exe");
        let system_install = PathBuf::from("Program Files")
            .join("EcclesiaPDF")
            .join("ecclesiapdf.exe");
        assert!(is_dev_build_exe(&debug_exe));
        assert!(is_dev_build_exe(&release_exe));
        assert!(!is_dev_build_exe(&user_install));
        assert!(!is_dev_build_exe(&system_install));
    }

    #[test]
    fn nsh_updater_manifest_check_detects_newer_version_and_rejects_downgrades() {
        let mut cfg = updater_config();
        cfg.version = "0.1.0".to_owned();
        let platform = current_platform();

        let newer = serde_json::to_vec(&serde_json::json!({
            "id": crate::APP_ID,
            "version": "0.2.0",
            "notes": "Faster rendering and OTA updates",
            "platforms": {
                platform.clone(): {
                    "url": "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/download/v0.2.0/EcclesiaPDF-0.2.0-windows-x86_64.zip",
                    "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                    "size": 12345
                }
            }
        }))
        .expect("serialize newer manifest");
        // With the embedded Ed25519 public key active, unsigned or tampered manifests must fail.
        assert!(
            cfg.check(&newer, None, &platform).is_err(),
            "signed config must reject missing signature"
        );
        assert!(
            cfg.check(&newer, Some(b"not-a-valid-signature"), &platform)
                .is_err(),
            "signed config must reject forged signature"
        );

        // Verify version comparison logic directly with signature check disabled.
        cfg.public_key = None;
        let found = cfg
            .check(&newer, None, &platform)
            .expect("check newer")
            .expect("must offer newer version");
        assert_eq!(found.version, "0.2.0");

        let same = serde_json::to_vec(&serde_json::json!({
            "id": crate::APP_ID,
            "version": "0.1.0",
            "platforms": {
                platform.clone(): {
                    "url": "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/download/v0.1.0/EcclesiaPDF-0.1.0-windows-x86_64.zip",
                    "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                    "size": 12345
                }
            }
        }))
        .expect("serialize same manifest");
        assert_eq!(cfg.check(&same, None, &platform).expect("check same"), None);
    }

    #[test]
    fn format_progress_handles_known_and_unknown_totals() {
        assert_eq!(
            format_progress(2_500_000, Some(20_000_000)),
            "2.5 MB / 20.0 MB \u{00B7} 13%"
        );
        assert_eq!(format_progress(1_200_000, None), "1.2 MB");
        assert_eq!(format_progress(1_200_000, Some(0)), "1.2 MB");
    }

    #[test]
    fn spinner_frames_are_valid_and_rasterize_cleanly() {
        for frame in 0..(SPINNER_FRAMES as u8) {
            let uri = spinner_frame_uri(frame);
            let encoded = uri
                .strip_prefix("data:image/svg+xml;base64,")
                .expect("spinner frame must be a base64 SVG data URI");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .expect("valid base64");
            let xml = std::str::from_utf8(&decoded).expect("UTF-8 SVG");
            assert!(xml.contains("<svg") && xml.contains("</svg>"));
            assert!(!xml.contains("currentColor"));
            let raster = nsh_core::svg::rasterize(&decoded, 48)
                .expect("NSH svg feature must rasterize every spinner frame");
            assert!(
                raster.width > 0
                    && raster.height > 0
                    && raster.pixels.iter().skip(3).step_by(4).any(|&a| a > 128),
                "spinner frame {frame} produced blank output"
            );
        }
    }

    #[test]
    fn progress_bar_tailwind_classes_are_valid() {
        let mut tw = nsh_core::tailwind::Theme::default();
        tw.set_tokens(&crate::theme::tokens(crate::theme::ThemeChoice::default()));
        for classes in [PROGRESS_TRACK, PROGRESS_INDICATOR, PROGRESS_INDETERMINATE] {
            let parsed = nsh_core::tailwind::parse(&tw, classes);
            assert!(
                parsed.unknown().is_empty(),
                "unknown Tailwind classes in {classes:?}: {:?}",
                parsed.unknown()
            );
        }
    }

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ecclesiapdf-updater-{name}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn safe_install_dir_refuses_downloads_and_preserves_sibling_files() {
        let scratch = TempDirGuard::new("downloads-guard");
        let downloads_dir = scratch.path.join("Downloads");
        let photos_dir = downloads_dir.join("Family photos");
        fs::create_dir_all(&photos_dir).expect("create Family photos");

        let exe = downloads_dir.join("ecclesiapdf.exe");
        let thesis = downloads_dir.join("thesis.docx");
        let photo = photos_dir.join("baby.jpg");
        let settings_file = downloads_dir.join("settings.toml");
        let library_db = downloads_dir.join("library.db");

        fs::write(&exe, b"exe").expect("write exe");
        fs::write(&thesis, b"important thesis").expect("write thesis");
        fs::write(&photo, b"jpeg-bytes").expect("write photo");
        fs::write(&settings_file, b"theme = \"neutral\"\n").expect("write settings");
        fs::write(&library_db, b"sqlite-db").expect("write library db");

        assert!(!is_safe_dedicated_install_dir(&downloads_dir, &exe));
        assert!(installation_for_exe(&exe).is_none());

        assert_eq!(
            fs::read(&thesis).expect("thesis intact"),
            b"important thesis"
        );
        assert_eq!(fs::read(&photo).expect("photo intact"), b"jpeg-bytes");
        assert_eq!(
            fs::read(&settings_file).expect("settings intact"),
            b"theme = \"neutral\"\n"
        );
        assert_eq!(fs::read(&library_db).expect("db intact"), b"sqlite-db");
    }

    #[test]
    fn safe_install_dir_refuses_portable_and_extra_sibling_entries() {
        for (case, sibling_rel) in [
            ("portable-settings", "settings.toml"),
            ("portable-library", "library.db"),
            ("user-doc", "thesis.docx"),
            ("nested-dir", "Family photos/baby.jpg"),
        ] {
            let scratch = TempDirGuard::new(case);
            let app_dir = scratch.path.join("EcclesiaPDF");
            fs::create_dir_all(&app_dir).expect("create app dir");

            let exe = app_dir.join("ecclesiapdf.exe");
            fs::write(&exe, b"exe").expect("write exe");
            for dll in BUNDLED_CRT_DLLS {
                fs::write(app_dir.join(dll), b"dll").expect("write crt dll");
            }

            let sibling = app_dir.join(sibling_rel);
            if let Some(parent) = sibling.parent() {
                fs::create_dir_all(parent).expect("create sibling parent");
            }
            fs::write(&sibling, b"preserve-me").expect("write sibling");

            assert!(
                !is_safe_dedicated_install_dir(&app_dir, &exe),
                "case {case} must be rejected"
            );
            assert!(
                installation_for_exe(&exe).is_none(),
                "case {case} must not yield an Installation"
            );
            assert_eq!(
                fs::read(&sibling).expect("sibling untouched"),
                b"preserve-me"
            );
        }
    }

    #[test]
    fn safe_install_dir_accepts_dedicated_ecclesiapdf_folder() {
        let scratch = TempDirGuard::new("dedicated-ok");
        let app_dir = scratch.path.join("EcclesiaPDF");
        fs::create_dir_all(&app_dir).expect("create dedicated install dir");

        let exe = app_dir.join("ecclesiapdf.exe");
        fs::write(&exe, b"exe").expect("write exe");
        for dll in BUNDLED_CRT_DLLS {
            fs::write(app_dir.join(dll), b"dll").expect("write crt dll");
        }
        // Updater leftovers inside a dedicated install directory are permitted.
        fs::write(app_dir.join(".nsh-updater-old-ecclesiapdf.exe"), b"old")
            .expect("write updater leftover");

        assert!(is_safe_dedicated_install_dir(&app_dir, &exe));
        assert!(installation_for_exe(&exe).is_some());
    }

    #[test]
    fn safe_install_dir_refuses_forbidden_folder_names_even_when_clean() {
        for forbidden in FORBIDDEN_INSTALL_DIRS {
            let scratch = TempDirGuard::new(forbidden);
            let dir = scratch.path.join(forbidden);
            fs::create_dir_all(&dir).expect("create forbidden dir");
            let exe = dir.join("ecclesiapdf.exe");
            fs::write(&exe, b"exe").expect("write exe");

            assert!(
                !is_safe_dedicated_install_dir(&dir, &exe),
                "forbidden folder {forbidden} must be rejected"
            );
            assert!(installation_for_exe(&exe).is_none());
        }
    }

    #[test]
    fn update_notifications_and_skipped_version_respect_manual_override() {
        let mut settings = Settings::default();
        assert!(!update_notifications_enabled(&settings));
        assert_eq!(skipped_update_version(&settings), None);
        assert!(!is_version_skipped(&settings, "0.2.0"));
        assert!(should_notify_update(
            &settings,
            "0.2.0",
            CheckOrigin::AutoStartup
        ));

        settings.set_flag(UPDATE_NOTIFICATIONS, Some(true));
        assert!(update_notifications_enabled(&settings));

        settings.set_text(SKIPPED_UPDATE_VERSION, Some(" v0.2.0 "));
        assert_eq!(skipped_update_version(&settings).as_deref(), Some("v0.2.0"));
        assert!(is_version_skipped(&settings, "0.2.0"));
        assert!(is_version_skipped(&settings, "V0.2.0"));
        assert!(!is_version_skipped(&settings, "0.2.1"));

        // Auto startup checks suppress the skipped release, while newer versions notify.
        assert!(!should_notify_update(
            &settings,
            "0.2.0",
            CheckOrigin::AutoStartup
        ));
        assert!(should_notify_update(
            &settings,
            "0.3.0",
            CheckOrigin::AutoStartup
        ));

        // Manual checks ALWAYS ignore skipped_update_version and offline_mode.
        assert!(should_notify_update(
            &settings,
            "0.2.0",
            CheckOrigin::ManualRail
        ));
        assert!(should_notify_update(
            &settings,
            "0.2.0",
            CheckOrigin::ManualWindow
        ));

        settings.set_text(SKIPPED_UPDATE_VERSION, Some("   "));
        assert_eq!(skipped_update_version(&settings), None);
        assert!(!is_version_skipped(&settings, "0.2.0"));
    }

    #[test]
    fn take_after_verified_save_restores_staged_update_on_failure() {
        let primary: Mutex<Option<(String, &'static str)>> =
            Mutex::new(Some(("0.2.0".to_owned(), "staged-v0.2.0")));
        let fallback: Mutex<Option<(String, &'static str)>> = Mutex::new(None);

        let err = take_after_verified_save(&primary, &fallback, || {
            Err("could not save thesis.pdf".to_owned())
        })
        .expect_err("failed save must abort restart");
        assert_eq!(err, "could not save thesis.pdf");
        assert_eq!(
            *primary.lock().expect("lock primary"),
            Some(("0.2.0".to_owned(), "staged-v0.2.0")),
            "staged update must be restored when saving fails"
        );

        let (version, staged) = take_after_verified_save(&primary, &fallback, || Ok(()))
            .expect("clean save must proceed");
        assert_eq!(version, "0.2.0");
        assert_eq!(staged, "staged-v0.2.0");
        assert!(primary.lock().expect("lock primary").is_none());
        assert!(fallback.lock().expect("lock fallback").is_none());
    }

    #[test]
    fn installer_download_url_prefers_native_installer_or_release_tag() {
        let zip_update = AvailableUpdate {
            version: "0.2.0".to_owned(),
            notes: None,
            url: "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/download/v0.2.0/EcclesiaPDF-0.2.0-windows-x86_64.zip".to_owned(),
            sha256: Some("abc".to_owned()),
            size: Some(1024),
            can_self_install: false,
        };
        assert_eq!(
            installer_download_url(&zip_update),
            "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/tag/v0.2.0"
        );

        let msi_update = AvailableUpdate {
            url: "https://github.com/EccleSoftLabs/EcclesiaPDF/releases/download/v0.2.0/EcclesiaPDF-0.2.0-x64.msi".to_owned(),
            ..zip_update
        };
        assert_eq!(installer_download_url(&msi_update), msi_update.url);
    }
}
