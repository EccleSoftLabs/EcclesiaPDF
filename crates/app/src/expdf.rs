//! `.expdf` notebook open/working-PDF/save bridge (plan N.4).
//!
//! A `.expdf` file is a ZIP archive containing `document.pdf`, `notebook.json`, and `assets/`. MuPDF and
//! `ecclesia-canvas` open PDF files directly by path, so this module extracts `document.pdf` to an internal working
//! copy for display and editing, and writes any saved PDF changes back into the `.expdf` archive atomically on save.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use ecclesia_core::document::DiskVersion;
use ecclesia_core::notebook::Notebook;

use crate::settings;

/// Why syncing a working PDF back into its owning `.expdf` notebook archive failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExpdfSyncError {
    /// Another program modified the `.expdf` archive on disk since it was last opened or saved.
    ExternalConflict(PathBuf),
    /// Reading, updating, or atomically writing the `.expdf` archive failed.
    Failed(String),
}

impl fmt::Display for ExpdfSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExternalConflict(_) => f.write_str("the file was modified by another program"),
            Self::Failed(err) => f.write_str(err),
        }
    }
}

impl std::error::Error for ExpdfSyncError {}

impl From<ExpdfSyncError> for String {
    fn from(err: ExpdfSyncError) -> Self {
        err.to_string()
    }
}

/// Whether syncing a working PDF back into `.expdf` checks for external archive changes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncConflictMode {
    /// Abort with [`ExpdfSyncError::ExternalConflict`] if the `.expdf` archive changed on disk.
    CheckExternal,
    /// Overwrite the `.expdf` archive even if another program modified it on disk.
    ForceOverwrite,
}

/// Maps canonical/normalized `.expdf` source paths <-> extracted working `.pdf` paths, tracks
/// the last observed on-disk [`DiskVersion`] for each `.expdf` archive, and remembers working PDFs
/// preserved across reopen because an earlier write-back failed.
#[derive(Default)]
struct ExpdfRegistry {
    expdf_to_work: HashMap<PathBuf, PathBuf>,
    work_to_expdf: HashMap<PathBuf, PathBuf>,
    expdf_versions: HashMap<PathBuf, DiskVersion>,
    pending_recovery: HashSet<PathBuf>,
}

static REGISTRY: OnceLock<Mutex<ExpdfRegistry>> = OnceLock::new();
static SYNC_GATE: OnceLock<Mutex<()>> = OnceLock::new();

fn registry() -> &'static Mutex<ExpdfRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(ExpdfRegistry::default()))
}

fn sync_gate() -> &'static Mutex<()> {
    SYNC_GATE.get_or_init(|| Mutex::new(()))
}

/// Whether `path` has the `.expdf` extension (case-insensitive).
#[must_use]
pub(crate) fn is_expdf_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("expdf"))
}

/// Returns the cached working PDF path for `path` if it is an already-extracted `.expdf`, or
/// `path` unchanged without performing any disk extraction.
#[must_use]
pub(crate) fn resolve_open_path_cached(path: &Path) -> PathBuf {
    if !is_expdf_path(path) {
        return path.to_path_buf();
    }
    let key = normalize_key(path);
    if let Ok(guard) = registry().lock()
        && let Some(work) = guard.expdf_to_work.get(&key)
    {
        return work.clone();
    }
    path.to_path_buf()
}

/// Returns the path the page canvas and document registry should open for `path`: for `.expdf`, extracts
/// `document.pdf` into a working file; for all other document paths, returns `path` unchanged.
pub(crate) fn resolve_open_path(path: &Path) -> PathBuf {
    if !is_expdf_path(path) {
        return path.to_path_buf();
    }
    let key = normalize_key(path);
    {
        let Ok(guard) = registry().lock() else {
            return path.to_path_buf();
        };
        if let Some(work) = guard.expdf_to_work.get(&key)
            && work.is_file()
        {
            return work.clone();
        }
    }
    match extract_working_pdf(path) {
        Ok((work, version, preserved_unsynced)) => {
            if let Ok(mut guard) = registry().lock() {
                let work_key = normalize_key(&work);
                guard.expdf_to_work.insert(key.clone(), work.clone());
                guard
                    .work_to_expdf
                    .insert(work_key.clone(), path.to_path_buf());
                guard.expdf_versions.insert(key, version);
                if preserved_unsynced {
                    guard.pending_recovery.insert(work_key);
                } else {
                    guard.pending_recovery.remove(&work_key);
                }
            }
            work
        }
        Err(err) => {
            log::warn!("expdf: cannot open {}: {err}", path.display());
            path.to_path_buf()
        }
    }
}

/// Persists a sidecar `<work>.unsynced` marker next to `work_path` when `work_path` belongs to an
/// open `.expdf` notebook, ensuring unsynced working-PDF edits are never overwritten on reopen if
/// archive write-back fails or the app exits before syncing.
pub(crate) fn mark_working_pdf_unsynced(work_path: &Path) {
    let Some(expdf_path) = expdf_for_working_path(work_path) else {
        return;
    };
    write_pending_marker(work_path, &expdf_path);
}

/// Returns whether `path` (either an `.expdf` archive path or its extracted working `.pdf` path)
/// has preserved unsynced working-PDF edits from an earlier failed write-back waiting for the
/// reader to keep or discard.
#[must_use]
pub(crate) fn has_pending_expdf_recovery(path: &Path) -> bool {
    let work = if is_expdf_path(path) {
        let cached = resolve_open_path_cached(path);
        if cached == path {
            working_file_for(path)
        } else {
            cached
        }
    } else if expdf_for_working_path(path).is_some() {
        path.to_path_buf()
    } else {
        return false;
    };
    if pending_marker_for(&work).is_file() {
        return true;
    }
    let work_key = normalize_key(&work);
    registry()
        .lock()
        .ok()
        .is_some_and(|guard| guard.pending_recovery.contains(&work_key))
}

/// Given a working PDF path that was just saved by [`crate::editing::Editing`], returns its owning `.expdf` path if
/// any.
#[must_use]
pub(crate) fn expdf_for_working_path(work_path: &Path) -> Option<PathBuf> {
    let guard = registry().lock().ok()?;
    guard.work_to_expdf.get(&normalize_key(work_path)).cloned()
}

/// Writes the current working PDF bytes back into `expdf_path` atomically, preserving `notebook.json` and `assets/`.
///
/// Returns [`ExpdfSyncError::ExternalConflict`] if another program modified the `.expdf` archive on disk
/// since it was opened or last synced.
pub(crate) fn sync_working_pdf_to_expdf(work_path: &Path) -> Result<(), ExpdfSyncError> {
    sync_working_pdf_to_expdf_with_mode(work_path, SyncConflictMode::CheckExternal)
}

/// Writes the current working PDF bytes back into its owning `.expdf` archive atomically, overwriting
/// any external on-disk modification and refreshing the recorded [`DiskVersion`].
pub(crate) fn sync_working_pdf_to_expdf_force(work_path: &Path) -> Result<(), ExpdfSyncError> {
    sync_working_pdf_to_expdf_with_mode(work_path, SyncConflictMode::ForceOverwrite)
}

fn sync_working_pdf_to_expdf_with_mode(
    work_path: &Path,
    mode: SyncConflictMode,
) -> Result<(), ExpdfSyncError> {
    let _sync = sync_gate()
        .lock()
        .map_err(|_| ExpdfSyncError::Failed("expdf sync lock poisoned".to_owned()))?;
    let (expdf_path, recorded_version) = {
        let guard = registry()
            .lock()
            .map_err(|_| ExpdfSyncError::Failed("expdf registry poisoned".to_owned()))?;
        let Some(expdf_path) = guard.work_to_expdf.get(&normalize_key(work_path)).cloned() else {
            return Ok(());
        };
        let recorded = guard
            .expdf_versions
            .get(&normalize_key(&expdf_path))
            .cloned();
        (expdf_path, recorded)
    };
    // Persist the unsynced marker before checking external conflicts or writing so any failure
    // or crash preserves the working PDF on the next open.
    write_pending_marker(work_path, &expdf_path);
    if mode == SyncConflictMode::CheckExternal
        && let Some(ref version) = recorded_version
    {
        let unchanged = version
            .is_unchanged_on_disk(&expdf_path)
            .map_err(|err| ExpdfSyncError::Failed(err.to_string()))?;
        if !unchanged {
            return Err(ExpdfSyncError::ExternalConflict(expdf_path));
        }
    }
    let pdf_bytes = fs::read(work_path).map_err(|e| ExpdfSyncError::Failed(e.to_string()))?;
    let mut notebook =
        Notebook::open(&expdf_path).map_err(|e| ExpdfSyncError::Failed(e.to_string()))?;
    notebook
        .replace_pdf_bytes(pdf_bytes)
        .map_err(|e| ExpdfSyncError::Failed(e.to_string()))?;
    notebook
        .save_atomic(&expdf_path)
        .map_err(|e| ExpdfSyncError::Failed(e.to_string()))?;
    remove_pending_marker(work_path);
    let fresh_version = DiskVersion::of(&expdf_path).ok();
    if let Ok(mut guard) = registry().lock() {
        guard.pending_recovery.remove(&normalize_key(work_path));
        if let Some(version) = fresh_version {
            guard
                .expdf_versions
                .insert(normalize_key(&expdf_path), version);
        }
    }
    Ok(())
}

/// Re-extracts `document.pdf` from the owning `.expdf` archive on disk back into `work_path`,
/// clears any pending unsynced marker, and updates the recorded [`DiskVersion`]. Does nothing for
/// non-`.expdf` paths.
pub(crate) fn reload_working_pdf_from_expdf(work_path: &Path) -> Result<(), String> {
    let _sync = sync_gate()
        .lock()
        .map_err(|_| "expdf sync lock poisoned".to_owned())?;
    let Some(expdf_path) = expdf_for_working_path(work_path) else {
        return Ok(());
    };
    let archive_bytes = fs::read(&expdf_path).map_err(|e| e.to_string())?;
    let fresh_version = DiskVersion::from_bytes(&expdf_path, &archive_bytes);
    let notebook = Notebook::from_zip_bytes(&archive_bytes).map_err(|e| e.to_string())?;
    if let Some(parent) = work_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(work_path, notebook.pdf_bytes()).map_err(|e| e.to_string())?;
    remove_pending_marker(work_path);
    if let Ok(mut guard) = registry().lock() {
        guard.pending_recovery.remove(&normalize_key(work_path));
        guard
            .expdf_versions
            .insert(normalize_key(&expdf_path), fresh_version);
    }
    Ok(())
}

/// Refreshes the extracted working PDF from `notebook`'s `document.pdf` after a structural notebook edit (such as
/// inserting pages, expanding margins, or reordering sections) and saves `notebook` atomically to `expdf_path`.
pub(crate) fn save_and_refresh_working_pdf(
    expdf_path: &Path,
    notebook: &Notebook,
) -> Result<PathBuf, String> {
    let _sync = sync_gate()
        .lock()
        .map_err(|_| "expdf sync lock poisoned".to_owned())?;
    notebook
        .save_atomic(expdf_path)
        .map_err(|e| e.to_string())?;
    let fresh_version = DiskVersion::of(expdf_path).ok();
    let work = working_file_for(expdf_path);
    if let Some(parent) = work.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&work, notebook.pdf_bytes()).map_err(|e| e.to_string())?;
    remove_pending_marker(&work);
    let mut guard = registry()
        .lock()
        .map_err(|_| "expdf registry poisoned".to_owned())?;
    let expdf_key = normalize_key(expdf_path);
    let work_key = normalize_key(&work);
    guard.expdf_to_work.insert(expdf_key.clone(), work.clone());
    guard
        .work_to_expdf
        .insert(work_key.clone(), expdf_path.to_path_buf());
    guard.pending_recovery.remove(&work_key);
    if let Some(version) = fresh_version {
        guard.expdf_versions.insert(expdf_key, version);
    }
    Ok(work)
}

fn extract_working_pdf(expdf_path: &Path) -> Result<(PathBuf, DiskVersion, bool), String> {
    let work = working_file_for(expdf_path);
    let marker = pending_marker_for(&work);
    if work.is_file() && marker.is_file() {
        let version = DiskVersion::of(expdf_path).map_err(|e| e.to_string())?;
        log::warn!(
            "expdf: preserving unsynced working PDF {} instead of overwriting from {}",
            work.display(),
            expdf_path.display()
        );
        return Ok((work, version, true));
    }
    let archive_bytes = fs::read(expdf_path).map_err(|e| e.to_string())?;
    let version = DiskVersion::from_bytes(expdf_path, &archive_bytes);
    let notebook = Notebook::from_zip_bytes(&archive_bytes).map_err(|e| e.to_string())?;
    if let Some(parent) = work.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&work, notebook.pdf_bytes()).map_err(|e| e.to_string())?;
    remove_pending_marker(&work);
    Ok((work, version, false))
}

/// Sidecar marker path beside an extracted working PDF indicating unsynced edits waiting to be
/// written back into the owning `.expdf` archive.
#[must_use]
fn pending_marker_for(work_path: &Path) -> PathBuf {
    let mut os = work_path.as_os_str().to_os_string();
    os.push(".unsynced");
    PathBuf::from(os)
}

fn write_pending_marker(work_path: &Path, expdf_path: &Path) {
    let marker = pending_marker_for(work_path);
    if let Some(parent) = marker.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        log::warn!(
            "expdf: cannot create folder for unsynced marker {}: {err}",
            marker.display()
        );
        return;
    }
    if let Err(err) = fs::write(&marker, expdf_path.to_string_lossy().as_bytes()) {
        log::warn!(
            "expdf: cannot write unsynced marker {}: {err}",
            marker.display()
        );
    }
}

fn remove_pending_marker(work_path: &Path) {
    let marker = pending_marker_for(work_path);
    if let Err(err) = fs::remove_file(&marker)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "expdf: cannot remove unsynced marker {}: {err}",
            marker.display()
        );
    }
}

fn working_file_for(expdf_path: &Path) -> PathBuf {
    let root = settings::folder()
        .unwrap_or_else(std::env::temp_dir)
        .join("expdf-work");
    let hash = fnv1a_64(expdf_path.to_string_lossy().as_bytes());
    let stem = expdf_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "notebook".to_owned());
    root.join(format!("{stem}-{hash:016x}.pdf"))
}

fn normalize_key(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::notebook::{Orientation, PageSize, PaperTemplateId};

    #[test]
    fn expdf_working_pdf_round_trips_and_syncs_back() {
        let dir = std::env::temp_dir().join(format!("ecclesiapdf-expdf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let expdf = dir.join("lecture.expdf");

        let nb = Notebook::new_blank(
            "Lecture 1",
            PageSize::Letter,
            Orientation::Portrait,
            PaperTemplateId::Cornell,
        )
        .expect("new notebook");
        nb.save_atomic(&expdf).expect("save expdf");

        let work = resolve_open_path(&expdf);
        assert!(work.is_file());
        assert_eq!(expdf_for_working_path(&work), Some(expdf.clone()));
        sync_working_pdf_to_expdf(&work).expect("sync back");
        assert!(Notebook::open(&expdf).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expdf_sync_detects_external_conflict_and_force_overwrites() {
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-expdf-conflict-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let expdf = dir.join("conflict.expdf");

        let original = Notebook::new_blank(
            "Original",
            PageSize::Letter,
            Orientation::Portrait,
            PaperTemplateId::Cornell,
        )
        .expect("original notebook");
        original.save_atomic(&expdf).expect("save original");

        let work = resolve_open_path(&expdf);
        assert!(work.is_file());

        // Simulate another process modifying the .expdf archive on disk.
        let external = Notebook::new_blank(
            "Modified Externally",
            PageSize::A4,
            Orientation::Landscape,
            PaperTemplateId::Grid,
        )
        .expect("external notebook");
        external.save_atomic(&expdf).expect("save external");
        let external_bytes = fs::read(&expdf).expect("read external bytes");

        let conflict = sync_working_pdf_to_expdf(&work);
        assert_eq!(
            conflict,
            Err(ExpdfSyncError::ExternalConflict(expdf.clone())),
            "normal sync must reject externally modified .expdf"
        );
        assert_eq!(
            fs::read(&expdf).expect("read disk after conflict"),
            external_bytes,
            "conflicted sync must leave .expdf untouched on disk"
        );

        // Explicit force sync overwrites cleanly and refreshes the recorded DiskVersion.
        sync_working_pdf_to_expdf_force(&work).expect("force sync");
        sync_working_pdf_to_expdf(&work)
            .expect("normal sync after force sync must succeed with refreshed DiskVersion");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expdf_failed_writeback_preserves_working_pdf_across_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf-expdf-unsynced-reopen-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let expdf = dir.join("study-notes.expdf");

        let original = Notebook::new_blank(
            "Study Notes",
            PageSize::Letter,
            Orientation::Portrait,
            PaperTemplateId::Cornell,
        )
        .expect("original notebook");
        original.save_atomic(&expdf).expect("save original");

        let work = resolve_open_path(&expdf);
        assert!(work.is_file());
        assert!(!has_pending_expdf_recovery(&expdf));

        // Modify the working PDF and mark it unsynced (simulating Document::save() before write-back).
        let mut edited_pdf = fs::read(&work).expect("read working pdf");
        edited_pdf.extend_from_slice(b"\n% user notebook edit preserved across failed sync\n");
        fs::write(&work, &edited_pdf).expect("write modified working pdf");
        mark_working_pdf_unsynced(&work);
        assert!(pending_marker_for(&work).is_file());

        // Another program modifies the .expdf archive on disk, causing write-back to fail.
        let external = Notebook::new_blank(
            "Externally Edited",
            PageSize::A4,
            Orientation::Landscape,
            PaperTemplateId::Grid,
        )
        .expect("external notebook");
        external.save_atomic(&expdf).expect("save external");

        let conflict = sync_working_pdf_to_expdf(&work);
        assert_eq!(
            conflict,
            Err(ExpdfSyncError::ExternalConflict(expdf.clone())),
            "sync must report ExternalConflict"
        );
        assert!(
            pending_marker_for(&work).is_file(),
            "failed write-back must keep the .unsynced marker on disk"
        );

        // Simulate app restart by evicting the in-memory registry entry for this .expdf.
        {
            let mut guard = registry().lock().expect("registry lock");
            let expdf_key = normalize_key(&expdf);
            let work_key = normalize_key(&work);
            guard.expdf_to_work.remove(&expdf_key);
            guard.work_to_expdf.remove(&work_key);
            guard.expdf_versions.remove(&expdf_key);
            guard.pending_recovery.remove(&work_key);
        }

        // Reopen .expdf: extract_working_pdf must preserve the user's working PDF and flag recovery.
        let reopened_work = resolve_open_path(&expdf);
        assert_eq!(reopened_work, work);
        assert_eq!(
            fs::read(&reopened_work).expect("read reopened working pdf"),
            edited_pdf,
            "reopening .expdf after failed write-back must NOT overwrite unsynced working PDF"
        );
        assert!(
            has_pending_expdf_recovery(&expdf),
            "reopened .expdf must report pending recovery"
        );
        assert!(has_pending_expdf_recovery(&reopened_work));

        // Once synced successfully, both the marker and pending recovery state are cleared.
        sync_working_pdf_to_expdf(&reopened_work).expect("sync preserved edits back");
        assert!(!pending_marker_for(&reopened_work).exists());
        assert!(!has_pending_expdf_recovery(&expdf));

        let _ = fs::remove_file(&reopened_work);
        let _ = fs::remove_file(pending_marker_for(&reopened_work));
        let _ = fs::remove_dir_all(&dir);
    }
}
