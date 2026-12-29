//! A workspace to a file and back (W.11): "Export workspace…" saves the shown one as a small JSON file
//! (`ecclesia_store::workspace_file`); "Import workspace…" makes a new workspace from one and shows it. Tabs whose
//! files aren't where the file says come in greyed out, with "Locate…" (R.9), and the notice says how many.

use std::path::{Path, PathBuf};

use ecclesia_store::workspace;
use ecclesia_store::workspace_file::{self, ReadError};
use ecclesia_store::workspaces::{self, Look};
use nsh_core::prelude::*;

use super::{Dialog, Workspaces, display_name, name_or_default};
use crate::panes::CELLS;
use crate::settings;

/// The largest workspace file read: a workspace is a few kilobytes, so anything this big isn't one.
const MOST_BYTES: u64 = 8 * 1024 * 1024;

/// Failure mode when parsing and validating an external workspace JSON file.
#[derive(Debug)]
enum ImportError {
    /// Failed to read or parse the workspace JSON file.
    Invalid(String),
    /// The file was created by a newer version of EcclesiaPDF.
    TooNew,
    /// The workspace references a remote UNC / SMB network path (blocked to prevent NTLM leaks).
    RemoteUncPath(String),
}

fn is_path_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// Returns `true` when `raw` names a Windows UNC, network share, or device-namespace path
/// (`\\server\share`, `//server/share`, `\\?\UNC\...`, `\\.\...`) that could trigger an outbound
/// SMB/NTLM connection when probed on Windows.
///
/// Local verbatim Windows drive paths (`\\?\C:\...`) are allowed.
#[must_use]
fn is_remote_unc_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && is_path_sep(bytes[0]) && is_path_sep(bytes[1]) {
        // Allow local verbatim drive prefixes like `\\?\C:\...` (never `\\?\UNC\...`).
        let is_local_verbatim_drive = bytes.len() >= 6
            && bytes[2] == b'?'
            && is_path_sep(bytes[3])
            && bytes[4].is_ascii_alphabetic()
            && bytes[5] == b':'
            && (bytes.len() == 6 || is_path_sep(bytes[6]));
        return !is_local_verbatim_drive;
    }
    false
}

/// Returns `true` when `path` is a remote UNC / network share path on any platform.
#[must_use]
fn is_remote_unc_path(path: &Path) -> bool {
    if is_remote_unc_str(&path.to_string_lossy()) {
        return true;
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        return matches!(
            prefix.kind(),
            Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_)
        );
    }
    false
}

/// Inspects raw JSON tab path entries before resolving relative paths, ensuring UNC paths cannot
/// slip through platform-specific `Path::has_root` differences.
fn check_raw_json_for_unc(json: &str) -> Result<(), String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(());
    };
    let Some(panes) = value.get("panes").and_then(serde_json::Value::as_array) else {
        return Ok(());
    };
    for pane in panes {
        let Some(tabs) = pane.get("tabs").and_then(serde_json::Value::as_array) else {
            continue;
        };
        for tab in tabs {
            if let Some(raw_path) = tab.get("path").and_then(serde_json::Value::as_str)
                && is_remote_unc_str(raw_path)
            {
                return Err(raw_path.to_owned());
            }
        }
    }
    Ok(())
}

/// Parses workspace JSON anchored at `root`, rejecting any remote UNC / network share tab paths.
fn parse_and_validate_workspace(
    json: &str,
    root: &Path,
) -> Result<(Look, workspace::Panes), ImportError> {
    if let Err(unc) = check_raw_json_for_unc(json) {
        return Err(ImportError::RemoteUncPath(unc));
    }
    let (look, panes) = workspace_file::from_json(json, root).map_err(|err| match err {
        ReadError::TooNew { .. } => ImportError::TooNew,
        other => ImportError::Invalid(other.to_string()),
    })?;
    for tabs in &panes.panes {
        for tab in &tabs.open {
            if is_remote_unc_path(&tab.path) {
                return Err(ImportError::RemoteUncPath(
                    tab.path.to_string_lossy().into_owned(),
                ));
            }
        }
    }
    Ok((look, panes))
}

impl Workspaces {
    /// Asks where to save the shown workspace, and saves it there; the notice says how it went.
    pub(super) fn export(self) {
        let Some(shown) = self.shown() else {
            return;
        };
        let name = display_name(&shown);
        let look = Look {
            name: shown.name,
            icon: shown.icon,
            color: shown.color,
        };
        let panes = self.keeper.current();
        let answer = file_dialog()
            .file_name(format!("{}.json", file_safe(&name)))
            .filter(FileFilter::new(t!("workspace.file_filter"), ["json"]))
            .save_file();
        spawn(async move {
            let notice = match answer.await {
                Ok(Some(path)) => {
                    let root = path.parent().unwrap_or(Path::new(""));
                    let json = workspace_file::to_json(&look, &panes, root);
                    match settings::write_atomically(&path, &json) {
                        Ok(()) => t!("workspace.exported", name = name, file = file_name(&path)),
                        Err(err) => {
                            log::warn!("workspace export: {err}");
                            t!("workspace.export_failed", file = file_name(&path))
                        }
                    }
                }
                Ok(None) => return,
                Err(err) => {
                    log::warn!("workspace export: the dialog failed: {err}");
                    t!("workspace.dialog_failed")
                }
            };
            self.tell(notice);
        });
    }

    /// Asks for a workspace file, and shows the workspace it holds as a new one.
    pub(super) fn import(self) {
        let answer = file_dialog()
            .filter(FileFilter::new(t!("workspace.file_filter"), ["json"]))
            .open_file();
        spawn(async move {
            let path = match answer.await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(err) => {
                    log::warn!("workspace import: the dialog failed: {err}");
                    self.tell(t!("workspace.dialog_failed"));
                    return;
                }
            };
            match read(&path) {
                Ok((look, panes)) => self.adopt(look, panes),
                Err(notice) => self.tell(notice),
            }
        });
    }

    /// Makes a workspace of `look` and `panes` and shows it; says so when some of its files are missing.
    fn adopt(self, look: Look, mut panes: workspace::Panes) {
        panes.panes.truncate(CELLS);
        let missing = panes
            .panes
            .iter()
            .flat_map(|tabs| &tabs.open)
            .filter(|tab| is_remote_unc_path(&tab.path) || !tab.path.is_file())
            .count();
        let name = name_or_default(&look.name);
        let made = self.write(move |tx| {
            let id = workspaces::create(tx, &look)?;
            workspace::save_panes(tx, id, &panes)?;
            Ok(id)
        });
        let Some(id) = made else {
            self.tell(t!("workspace.import_failed_save", name = name));
            return;
        };
        self.reload();
        self.switch(id);
        if missing > 0 {
            self.tell(t!(
                "workspace.imported_missing",
                name = name,
                count = missing
            ));
        }
    }

    /// Opens the notice with `message`.
    fn tell(self, message: String) {
        self.notice.set(message);
        self.set_dialog(Some(Dialog::Notice));
    }
}

/// The workspace in the file at `path`, or what to tell the reader.
fn read(path: &Path) -> Result<(Look, workspace::Panes), String> {
    let file = file_name(path);
    if is_remote_unc_path(path) {
        log::warn!(
            "workspace import: refused remote UNC workspace file {}",
            path.display()
        );
        return Err(t!("workspace.import_unc_blocked", file = file));
    }
    let refused = |err: &dyn std::fmt::Display| {
        log::warn!("workspace import: {}: {err}", path.display());
        t!("workspace.import_failed", file = file)
    };
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() > MOST_BYTES => {
            return Err(t!("workspace.import_failed", file = file));
        }
        Ok(_) => {}
        Err(err) => return Err(refused(&err)),
    }
    let json = std::fs::read_to_string(path).map_err(|err| refused(&err))?;
    let root = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    parse_and_validate_workspace(&json, &root).map_err(|err| match err {
        ImportError::TooNew => t!("workspace.import_too_new", file = file),
        ImportError::RemoteUncPath(bad_path) => {
            log::warn!(
                "workspace import: refused remote UNC tab path '{}' in {}",
                bad_path,
                path.display()
            );
            t!("workspace.import_unc_blocked", file = file)
        }
        ImportError::Invalid(msg) => refused(&msg),
    })
}

/// A file's name, for the notices.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// `name` with the characters a file name can't have on some system replaced.
fn file_safe(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim().trim_end_matches('.');
    if safe.is_empty() {
        "workspace".to_owned()
    } else {
        safe.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_name_makes_a_file_name() {
        assert_eq!(file_safe("Tax 2025"), "Tax 2025");
        assert_eq!(file_safe("A/B: notes?"), "A-B- notes-");
        assert_eq!(file_safe(" ... "), "workspace");
    }

    #[test]
    fn workspace_import_rejects_remote_unc_and_network_share_paths() {
        let local_root = Path::new("/tmp/workspaces");
        for blocked in [
            r"\\attacker.example\share\doc.pdf",
            "//attacker.example/share/doc.pdf",
            r"\\?\UNC\attacker.example\share\doc.pdf",
            r"\\.\UNC\attacker.example\share\doc.pdf",
            "//?/UNC/attacker.example/share/doc.pdf",
            r"\/attacker.example\share\doc.pdf",
            r"\\192.168.1.50\public\doc.pdf",
            r"\\?\GLOBALROOT\Device\Mup\attacker\share\doc.pdf",
        ] {
            assert!(
                is_remote_unc_str(blocked),
                "expected UNC detector to flag: {blocked}"
            );
            let json = serde_json::json!({
                "kind": "ecclesiapdf-workspace",
                "version": 1,
                "name": "Untrusted",
                "panes": [{
                    "active": 0,
                    "groups": [],
                    "tabs": [{
                        "path": blocked,
                        "view": "{}",
                        "pinned": false,
                        "group": null
                    }]
                }]
            })
            .to_string();
            let err = parse_and_validate_workspace(&json, local_root)
                .expect_err("UNC path must be rejected on workspace import");
            assert!(
                matches!(err, ImportError::RemoteUncPath(_)),
                "expected RemoteUncPath error for {blocked}, got {err:?}"
            );
        }

        // Local paths (relative, drive-rooted, verbatim local drive, and Unix absolute) are allowed.
        for allowed in [
            "papers/local.pdf",
            r"C:\Users\Reader\Docs\local.pdf",
            r"\\?\C:\Users\Reader\Docs\very-long-path.pdf",
            "/home/reader/docs/local.pdf",
        ] {
            assert!(
                !is_remote_unc_str(allowed),
                "expected local path to be allowed: {allowed}"
            );
            let json = serde_json::json!({
                "kind": "ecclesiapdf-workspace",
                "version": 1,
                "name": "Local",
                "panes": [{
                    "active": 0,
                    "groups": [],
                    "tabs": [{
                        "path": allowed,
                        "view": "{}",
                        "pinned": false,
                        "group": null
                    }]
                }]
            })
            .to_string();
            assert!(
                parse_and_validate_workspace(&json, local_root).is_ok(),
                "expected local workspace import to succeed for {allowed}"
            );
        }
    }
}
