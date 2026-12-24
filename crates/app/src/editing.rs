//! Edits to the shown document (K.14, K.15), as the app makes them: each one applied as one step of undo, undo and
//! redo, and saving. The file is saved 2 s after the last edit, when another tab is shown and as the app quits, on a
//! background thread except at quit. When a file opens with edits a crash left unsaved, they are brought back at
//! once, and a bar over the pages lists them for the reader to keep or discard (A.15). Until then they aren't saved:
//! closed undecided, they are brought back again next time.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ecclesia_core::annot::Shape;
use ecclesia_core::document::{self, Document};
use ecclesia_core::edit::{Change, Operation};
use ecclesia_core::shared::registry;
use ecclesia_features::annotate::layers;
use nsh_base::alert_dialog;
use nsh_core::element::desktop::on_app_quit;
use nsh_core::file_dialog::{FileFilter, SaveDialog};
use nsh_core::prelude::*;

use crate::tabs::TabState;

/// How long the reader must stop editing before the file is saved.
const SAVE_DELAY: Duration = Duration::from_secs(2);

/// What edits the shown document, and what waits to be saved.
#[derive(Clone, Copy)]
pub(crate) struct Editing {
    tabs: TabState,
    /// Goes up with every edit made, undone, redone, recovered or saved here: views of what edits change (the
    /// outline) read the document again when it moves.
    revision: Signal<u64>,
    /// Goes up with every edit EXCEPT pure ink stroke creates/updates: AcroForm overlays and
    /// callout margin scans follow this signal so drawing ink never re-parses the PDF or scans
    /// callout annotations on the UI thread.
    non_ink_revision: Signal<u64>,
    /// The documents edited since they were last saved: a tab shown no more is still saved.
    unsaved: Stored<Vec<Arc<Document>>>,
    /// Documents whose save is currently running on a background thread.
    in_flight: Stored<Vec<Arc<Document>>>,
    /// Working PDF paths whose PDF saved, but syncing back into their `.expdf` archive has not succeeded yet.
    expdf_dirty: Stored<Vec<PathBuf>>,
    /// Paths that currently have a save failure or conflict dialog open, preventing duplicate modals.
    save_prompt_open: Stored<Vec<PathBuf>>,
    /// The save waiting for the reader to stop editing.
    pending: Stored<Option<Spawned<()>>>,
    /// The files whose unsaved edits from a crash were looked for this run.
    asked: Stored<Vec<PathBuf>>,
    /// Edits brought back from a crash that the reader hasn't kept or discarded yet.
    recovered: Signal<Vec<Recovered>>,
    /// Most recent on-disk modification times written by Ecclesia PDF itself, so the external file
    /// watcher absorbs our own saves without triggering a reload.
    last_internal_save: Stored<Vec<(PathBuf, SystemTime)>>,
    /// Long-lived pane owner used to host auto-save timers and background save tasks so closing
    /// transient dialogs or rename bars never cancels a pending save.
    owner: Owner,
}

/// Whether a failed or conflicted save stopped before writing the PDF or only while syncing `.expdf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveFailureScope {
    /// Writing the PDF file itself failed or hit an external conflict.
    Document,
    /// The working PDF saved, but syncing it back into the `.expdf` archive failed or hit a conflict.
    ExpdfArchive,
}

/// Outcome of saving one document on a background thread.
enum SaveOutcome {
    Saved {
        document: Arc<Document>,
        mtime: SystemTime,
    },
    ExternalConflict {
        document: Arc<Document>,
        scope: SaveFailureScope,
    },
    Failed {
        document: Arc<Document>,
        error: String,
        scope: SaveFailureScope,
    },
}

/// High-level category for a failed save so dialogs can show actionable guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveErrorKind {
    /// Another program holds a lock on the file or the file/folder is read-only.
    InUseOrReadOnly,
    /// The target volume ran out of free disk space.
    DiskFull,
    /// Any other I/O or MuPDF error shown verbatim.
    Other,
}

/// Classifies a raw OS or MuPDF save error string into a user-friendly category.
fn classify_save_error(raw: &str) -> SaveErrorKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("access is denied")
        || lower.contains("os error 5")
        || lower.contains("permission denied")
        || lower.contains("sharing violation")
        || lower.contains("os error 32")
        || lower.contains("being used by another process")
        || lower.contains("read-only file system")
    {
        SaveErrorKind::InUseOrReadOnly
    } else if lower.contains("no space left")
        || lower.contains("not enough space")
        || lower.contains("os error 112")
        || lower.contains("os error 28")
        || lower.contains("disk full")
    {
        SaveErrorKind::DiskFull
    } else {
        SaveErrorKind::Other
    }
}

/// Translates raw OS or MuPDF save errors into clear, actionable guidance for the reader.
fn friendly_save_error(raw: &str) -> String {
    match classify_save_error(raw) {
        SaveErrorKind::InUseOrReadOnly => t!("save.error.in_use_or_readonly"),
        SaveErrorKind::DiskFull => t!("save.error.disk_full"),
        SaveErrorKind::Other => raw.to_owned(),
    }
}

/// Whether an edit only creates or updates pure ink strokes (no comments, replies, or callout icons).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    /// Pure ink stroke create/update: bumps only `revision`, skipping form and callout refreshes.
    PureInk,
    /// Any other edit (undo/redo, deletes, callouts, markups, shapes, layers, forms, save, reload).
    General,
}

/// Whether `operation` consists solely of pure ink stroke creates or updates without comment text,
/// thread replies, or callout icons.
fn is_pure_ink_operation(operation: &Operation) -> bool {
    !operation.changes.is_empty()
        && operation.changes.iter().all(|change| match change {
            Change::CreateAnnotation(annot) | Change::UpdateAnnotation(annot) => {
                matches!(annot.shape, Shape::Ink(_))
                    && annot.contents.trim().is_empty()
                    && annot.reply_to.is_none()
                    && annot.icon.is_empty()
                    && annot.icon_pos.is_none()
            }
            _ => false,
        })
}

/// `operation` with each new annotation on its author's layer, when the document has one (A.22): a reviewer who has
/// a layer keeps annotating on it.
fn on_author_layers<'a>(document: &Document, operation: &'a Operation) -> Cow<'a, Operation> {
    let needs_default_layer = operation.changes.iter().any(|change| {
        matches!(
            change,
            Change::CreateAnnotation(made) if made.layer.is_none() && !made.is_reply()
        )
    });
    if !needs_default_layer {
        return Cow::Borrowed(operation);
    }
    let all = document
        .layers()
        .map_err(|err| log::warn!("layers: cannot read them: {err}"))
        .unwrap_or_default();
    if all.is_empty() {
        return Cow::Borrowed(operation);
    }
    Cow::Owned(Operation::new(
        operation.name.clone(),
        layers::place_new(&operation.changes, &all),
    ))
}

/// Edits a crash left unsaved, brought back when their file opened (A.15).
#[derive(Debug, Clone, PartialEq)]
struct Recovered {
    path: PathBuf,
    /// What each edit was, in the order made.
    changes: Vec<String>,
}

impl Editing {
    /// Edits for `tabs`' shown document, saved as the module says, until the current component goes. `revision` is
    /// the window's: every pane's views follow every pane's edits, since two panes may show one document (V.1).
    pub(crate) fn new(tabs: TabState, revision: Signal<u64>) -> Self {
        let editing = Self {
            tabs,
            revision,
            non_ink_revision: signal(0),
            unsaved: stored(Vec::new()),
            in_flight: stored(Vec::new()),
            expdf_dirty: stored(Vec::new()),
            save_prompt_open: stored(Vec::new()),
            pending: stored(None),
            asked: stored(Vec::new()),
            recovered: signal(Vec::new()),
            last_internal_save: stored(Vec::new()),
            owner: Owner::current(),
        };
        // Another tab shown (or this one closed): what was edited is saved, and a file with a crash's edits gets
        // them back. Track the previously shown path so non-navigation updates never break the 2 s save debounce.
        let prev_shown: Stored<Option<Option<PathBuf>>> = stored(None);
        effect(move || {
            let next_shown = tabs.shown_path();
            let transition = prev_shown.with(|prev| {
                if prev.as_ref() == Some(&next_shown) {
                    return None;
                }
                let had_prev = prev.is_some();
                *prev = Some(next_shown.clone());
                Some(had_prev)
            });
            if let Some(had_prev) = transition {
                untracked(|| {
                    if had_prev {
                        editing.save_now();
                    }
                    if let Some(path) = next_shown {
                        editing.recover(&path);
                    }
                });
            }
        });
        on_app_quit(move || {
            editing.save_sync();
            async {}
        });
        editing
    }

    /// The edit count views follow (tracked).
    pub(crate) fn revision(self) -> u64 {
        self.revision.get()
    }

    /// The edit count for non-ink edits (tracked): excludes pure ink stroke creates/updates so
    /// form overlays and callout margin scans skip work while drawing ink.
    #[must_use]
    pub(crate) fn non_ink_revision(self) -> u64 {
        self.non_ink_revision.get()
    }

    /// Bumps both `revision` and `non_ink_revision` in one reactive batch.
    fn bump_all_revisions(self) {
        batch(|| {
            self.revision.update(|revision| *revision += 1);
            self.non_ink_revision.update(|revision| *revision += 1);
        });
    }

    /// The currently shown tab's path (tracked), or `None` when no document is shown.
    pub(crate) fn shown_path(self) -> Option<PathBuf> {
        self.tabs.shown_path()
    }

    /// The currently shown editable document's resolved path (tracked), or `None` for non-PDF/Markdown tabs.
    pub(crate) fn shown_resolved_path(self) -> Option<PathBuf> {
        let path = self.tabs.shown_path()?;
        if ecclesia_core::markdown_pdf::is_markdown_path(&path) {
            return None;
        }
        Some(crate::expdf::resolve_open_path(&path))
    }

    /// The editable document at `path`, if it is openable and editable.
    pub(crate) fn document_at(self, path: &Path) -> Option<Arc<Document>> {
        if ecclesia_core::markdown_pdf::is_markdown_path(path) {
            return None;
        }
        let resolved = crate::expdf::resolve_open_path(path);
        registry()
            .open(&resolved)
            .ok()
            .filter(|document| document.is_editable())
    }

    /// The shown document, when it can be edited.
    pub(crate) fn document(self) -> Option<Arc<Document>> {
        let path = untracked(|| self.tabs.shown_path())?;
        self.document_at(&path)
    }

    /// Has the views draw the shown document again, its file unchanged: which annotations it hides changed (A.19).
    pub(crate) fn redraw(self) {
        self.bump_all_revisions();
    }

    /// Whether the document at `path` currently has unsaved local edits in memory, a save in flight,
    /// an unsynced `.expdf` archive, or unkept crash-recovered edits.
    #[must_use]
    pub(crate) fn has_unsaved_changes(self, path: &Path) -> bool {
        let in_unsaved = self.unsaved.with(|unsaved| {
            unsaved
                .iter()
                .any(|doc| path_matches(doc.path(), path) && doc.has_unsaved_changes())
        });
        if in_unsaved {
            return true;
        }
        let in_flight = self
            .in_flight
            .with(|in_flight| in_flight.iter().any(|doc| path_matches(doc.path(), path)));
        if in_flight {
            return true;
        }
        let in_expdf_dirty = self
            .expdf_dirty
            .with(|dirty| dirty.iter().any(|entry| path_matches(entry, path)));
        if in_expdf_dirty {
            return true;
        }
        untracked(|| {
            self.recovered.with(|recovered| {
                recovered.iter().any(|entry| {
                    let resolved = crate::expdf::resolve_open_path_cached(&entry.path);
                    entry.path == path || path_matches(&resolved, path)
                })
            })
        })
    }

    /// Records that Ecclesia PDF just saved `path` with on-disk modification time `mtime` so the
    /// external file watcher ignores our own save.
    pub(crate) fn note_saved(self, path: &Path, mtime: SystemTime) {
        self.last_internal_save.with(|entries| {
            if let Some((_, recorded)) = entries
                .iter_mut()
                .find(|(existing, _)| existing == path || same_file(existing, path))
            {
                *recorded = mtime;
            } else {
                entries.push((path.to_path_buf(), mtime));
            }
        });
    }

    /// Whether `stamp_mtime` matches Ecclesia PDF's most recent internal save of `path`.
    pub(crate) fn was_recently_saved(self, path: &Path, stamp_mtime: SystemTime) -> bool {
        /// Tolerance for the fallback timestamp sampled via `SystemTime::now()` right after a save
        /// if `metadata().modified()` was temporarily unavailable.
        const FALLBACK_WINDOW: Duration = Duration::from_secs(1);

        self.last_internal_save.with(|entries| {
            entries.iter().any(|(existing, recorded)| {
                if existing != path && !same_file(existing, path) {
                    return false;
                }
                stamp_mtime == *recorded
                    || recorded
                        .duration_since(stamp_mtime)
                        .is_ok_and(|delta| delta <= FALLBACK_WINDOW)
            })
        })
    }

    /// Clears stale local edit tracking after `path` is reloaded from disk and bumps the revision
    /// so outline, thumbnails, annotations, and SyncTeX all refresh.
    pub(crate) fn on_external_reload(self, path: &Path) {
        self.unsaved.with(|unsaved| {
            unsaved.retain(|doc| !path_matches(doc.path(), path));
        });
        self.clear_expdf_dirty(path);
        self.settle(path);
        self.tabs.set_dirty_resolved(path, false);
        self.redraw();
    }

    /// Whether the shown document can be edited (a PDF).
    pub(crate) fn can_edit(self) -> bool {
        self.document().is_some()
    }

    /// Makes `operation` on `document` explicitly, as one step of undo. Returns whether it was made; a failure is
    /// shown to the reader.
    pub(crate) fn apply_to(self, document: Arc<Document>, operation: &Operation) -> bool {
        let operation = on_author_layers(&document, operation);
        let kind = if is_pure_ink_operation(&operation) {
            EditKind::PureInk
        } else {
            EditKind::General
        };
        match document.apply(&operation) {
            Ok(()) => {
                self.edited(document, kind);
                true
            }
            Err(err) => {
                show_problem(t!("edit.failed", action = operation.name.clone()), &err);
                false
            }
        }
    }

    /// Makes `operation` on the shown document, as one step of undo. Returns whether it was made; a failure is shown
    /// to the reader.
    pub(crate) fn apply(self, operation: &Operation) -> bool {
        let Some(document) = self.document() else {
            return false;
        };
        self.apply_to(document, operation)
    }

    /// Takes back the shown document's last edit.
    pub(crate) fn undo(self) {
        self.step(Document::undo, "edit.undo_failed");
    }

    /// Makes the shown document's last undone edit again.
    pub(crate) fn redo(self) {
        self.step(Document::redo, "edit.redo_failed");
    }

    fn step(self, step: fn(&Document) -> document::Result<bool>, problem: &'static str) {
        let Some(document) = self.document() else {
            return;
        };
        match step(&document) {
            Ok(true) => self.edited(document, EditKind::General),
            Ok(false) => {}
            Err(err) => show_problem(t!(problem), &err),
        }
    }

    /// The document changed: views read it again, and it is saved once the reader stops. Edits brought back from a
    /// crash are kept with it.
    fn edited(self, document: Arc<Document>, kind: EditKind) {
        self.settle(document.path());
        self.tabs.set_dirty_resolved(document.path(), true);
        match kind {
            EditKind::PureInk => self.revision.update(|revision| *revision += 1),
            EditKind::General => self.bump_all_revisions(),
        }
        self.unsaved.with(|unsaved| {
            if !unsaved.iter().any(|kept| Arc::ptr_eq(kept, &document)) {
                unsaved.push(document);
            }
        });
        if let Some(task) = self.pending.replace(None) {
            task.cancel();
        }
        self.pending.replace(Some(
            self.owner
                .run(|| set_timeout(SAVE_DELAY, move || self.save_now())),
        ));
    }

    /// Re-queues `document` into `self.unsaved` unless the exact same `Arc<Document>` is already queued.
    fn requeue_unsaved(self, document: Arc<Document>) {
        self.unsaved.with(|unsaved| {
            if !unsaved.iter().any(|kept| Arc::ptr_eq(kept, &document)) {
                unsaved.push(document);
            }
        });
    }

    /// Removes one matching `in_flight` slot per document in `batch`.
    fn remove_in_flight(self, batch: &[Arc<Document>]) {
        self.in_flight.with(|in_flight| {
            for doc in batch {
                if let Some(pos) = in_flight.iter().position(|entry| Arc::ptr_eq(entry, doc)) {
                    in_flight.swap_remove(pos);
                }
            }
        });
    }

    fn mark_expdf_dirty(self, path: &Path) {
        self.expdf_dirty.with(|dirty| {
            if !dirty.iter().any(|entry| path_matches(entry, path)) {
                dirty.push(path.to_path_buf());
            }
        });
    }

    fn clear_expdf_dirty(self, path: &Path) {
        self.expdf_dirty.with(|dirty| {
            dirty.retain(|entry| !path_matches(entry, path));
        });
    }

    fn is_expdf_dirty(self, path: &Path) -> bool {
        self.expdf_dirty
            .with(|dirty| dirty.iter().any(|entry| path_matches(entry, path)))
    }

    /// Reserves a save failure or conflict prompt slot for `path`; returns `false` if one is already open.
    fn try_open_save_prompt(self, path: &Path) -> bool {
        self.save_prompt_open.with(|open| {
            if open.iter().any(|entry| path_matches(entry, path)) {
                false
            } else {
                open.push(path.to_path_buf());
                true
            }
        })
    }

    fn clear_save_prompt(self, path: &Path) {
        self.save_prompt_open.with(|open| {
            open.retain(|entry| !path_matches(entry, path));
        });
    }

    /// Saves every edited document now, on a background thread; a file that fails or hits an external
    /// modification conflict is re-queued into `unsaved`, kept dirty, and shown an actionable dialog
    /// (its recovery log keeps the edits).
    pub(crate) fn save_now(self) {
        if let Some(task) = self.pending.replace(None) {
            task.cancel();
        }
        let documents = self.unsaved.replace(Vec::new());
        if documents.is_empty() {
            return;
        }
        let batch_docs: Vec<Arc<Document>> = documents.iter().map(Arc::clone).collect();
        self.in_flight.with(|in_flight| {
            in_flight.extend(documents.iter().map(Arc::clone));
        });
        self.owner.run(|| {
            spawn(async move {
                let saving = blocking(move || {
                    let mut outcomes = Vec::with_capacity(documents.len());
                    for document in documents {
                        match document.save() {
                            Ok(()) => {
                                match crate::expdf::sync_working_pdf_to_expdf(document.path()) {
                                    Ok(()) => {
                                        let mtime = std::fs::metadata(document.path())
                                            .and_then(|meta| meta.modified())
                                            .unwrap_or_else(|_| SystemTime::now());
                                        outcomes.push(SaveOutcome::Saved { document, mtime });
                                    }
                                    Err(crate::expdf::ExpdfSyncError::ExternalConflict(_)) => {
                                        outcomes.push(SaveOutcome::ExternalConflict {
                                            document,
                                            scope: SaveFailureScope::ExpdfArchive,
                                        });
                                    }
                                    Err(crate::expdf::ExpdfSyncError::Failed(error)) => {
                                        outcomes.push(SaveOutcome::Failed {
                                            document,
                                            error,
                                            scope: SaveFailureScope::ExpdfArchive,
                                        });
                                    }
                                }
                            }
                            Err(document::Error::ExternalConflict(_)) => {
                                outcomes.push(SaveOutcome::ExternalConflict {
                                    document,
                                    scope: SaveFailureScope::Document,
                                });
                            }
                            Err(err) => {
                                outcomes.push(SaveOutcome::Failed {
                                    document,
                                    error: err.to_string(),
                                    scope: SaveFailureScope::Document,
                                });
                            }
                        }
                    }
                    outcomes
                });
                let result = saving.await;
                self.remove_in_flight(&batch_docs);
                match result {
                    Ok(outcomes) => {
                        for outcome in outcomes {
                            match outcome {
                                SaveOutcome::Saved { document, mtime } => {
                                    self.note_saved(document.path(), mtime);
                                    self.clear_expdf_dirty(document.path());
                                    crate::annotate::tag_index::index(&document);
                                    if !self.has_unsaved_changes(document.path()) {
                                        self.tabs.set_dirty_resolved(document.path(), false);
                                    }
                                }
                                SaveOutcome::ExternalConflict { document, scope } => {
                                    log::warn!(
                                        "save: external conflict on {}",
                                        document.path().display()
                                    );
                                    if scope == SaveFailureScope::ExpdfArchive {
                                        self.mark_expdf_dirty(document.path());
                                    }
                                    self.requeue_unsaved(Arc::clone(&document));
                                    self.tabs.set_dirty_resolved(document.path(), true);
                                    self.show_save_conflict(document);
                                }
                                SaveOutcome::Failed {
                                    document,
                                    error,
                                    scope,
                                } => {
                                    log::warn!("save: {}: {error}", document.path().display());
                                    if scope == SaveFailureScope::ExpdfArchive {
                                        self.mark_expdf_dirty(document.path());
                                    }
                                    self.requeue_unsaved(Arc::clone(&document));
                                    self.tabs.set_dirty_resolved(document.path(), true);
                                    self.show_save_failed(document, error);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        log::error!("save: the saving thread failed: {err}");
                        for document in batch_docs {
                            self.requeue_unsaved(Arc::clone(&document));
                            self.tabs.set_dirty_resolved(document.path(), true);
                        }
                    }
                }
                // A file rewritten whole is a new document underneath: views read it again.
                self.bump_all_revisions();
            });
        });
    }

    /// Shows an actionable save-failure dialog with Try again, Save a copy, and Dismiss, deduplicated
    /// per file path via `save_prompt_open`.
    fn show_save_failed(self, document: Arc<Document>, err: String) {
        let key_path = document.path().to_path_buf();
        if !self.try_open_save_prompt(&key_path) {
            return;
        }
        let display_path =
            crate::expdf::expdf_for_working_path(&key_path).unwrap_or_else(|| key_path.clone());
        let dialog = alert_dialog()
            .title(t!("save.failed", name = file_name(&display_path)))
            .description(friendly_save_error(&err))
            .cancel("dismiss", t!("save.action.dismiss"))
            .action("copy", t!("save.action.save_copy"))
            .action("retry", t!("save.action.try_again"))
            .close_on_backdrop_press(true)
            .close_on_escape(true);
        self.owner.run(|| {
            spawn(async move {
                let answer = dialog.show().await;
                self.clear_save_prompt(&key_path);
                match answer {
                    Ok(result) => match result.action.as_deref() {
                        Some("retry") => {
                            self.requeue_unsaved(document);
                            self.save_now();
                        }
                        Some("copy") => {
                            self.save_document_as_copy(document);
                        }
                        _ => {}
                    },
                    Err(dialog_err) => {
                        log::warn!("save: cannot show failure dialog: {dialog_err}");
                    }
                }
            });
        });
    }

    /// Shows an external-modification conflict dialog with Keep mine, Keep theirs, and Save as copy,
    /// deduplicated per file path via `save_prompt_open`.
    fn show_save_conflict(self, document: Arc<Document>) {
        let key_path = document.path().to_path_buf();
        if !self.try_open_save_prompt(&key_path) {
            return;
        }
        let display_path =
            crate::expdf::expdf_for_working_path(&key_path).unwrap_or_else(|| key_path.clone());
        let dialog = alert_dialog()
            .title(t!("save.conflict.title", name = file_name(&display_path)))
            .description(t!("save.conflict.detail"))
            .action("save_copy", t!("save.conflict.save_copy"))
            .destructive("keep_theirs", t!("save.conflict.keep_theirs"))
            .action("keep_mine", t!("save.conflict.keep_mine"))
            .close_on_backdrop_press(true)
            .close_on_escape(true);
        self.owner.run(|| {
            spawn(async move {
                let answer = dialog.show().await;
                self.clear_save_prompt(&key_path);
                match answer {
                    Ok(result) => match result.action.as_deref() {
                        Some("keep_mine") => {
                            self.force_save_document(document);
                        }
                        Some("keep_theirs") => {
                            let reload_path = key_path.clone();
                            let outcome = blocking(move || -> Result<(), String> {
                                crate::expdf::reload_working_pdf_from_expdf(&reload_path)?;
                                registry()
                                    .reload(&reload_path)
                                    .map(|_| ())
                                    .map_err(|err| err.to_string())
                            })
                            .await;
                            match outcome {
                                Ok(Ok(())) => {
                                    let mtime = std::fs::metadata(&key_path)
                                        .and_then(|meta| meta.modified())
                                        .unwrap_or_else(|_| SystemTime::now());
                                    self.note_saved(&key_path, mtime);
                                    self.on_external_reload(&key_path);
                                }
                                Ok(Err(err)) => {
                                    log::warn!(
                                        "save conflict: reload failed for {}: {err}",
                                        key_path.display()
                                    );
                                    show_message(
                                        t!(
                                            "save.conflict.reload_failed",
                                            name = file_name(&display_path)
                                        ),
                                        friendly_save_error(&err),
                                    );
                                }
                                Err(err) => {
                                    log::error!(
                                        "save conflict: reload task failed for {}: {err}",
                                        key_path.display()
                                    );
                                }
                            }
                        }
                        Some("save_copy") => {
                            self.save_document_as_copy(document);
                        }
                        _ => {}
                    },
                    Err(dialog_err) => {
                        log::warn!("save: cannot show conflict dialog: {dialog_err}");
                    }
                }
            });
        });
    }

    /// Force-writes `document` (and its `.expdf` archive if applicable) off the UI thread after the
    /// reader explicitly chose "Keep mine" on an external conflict.
    fn force_save_document(self, document: Arc<Document>) {
        self.unsaved.with(|unsaved| {
            unsaved.retain(|kept| !Arc::ptr_eq(kept, &document));
        });
        let doc_for_cleanup = Arc::clone(&document);
        let key_path = document.path().to_path_buf();
        self.in_flight.with(|in_flight| {
            in_flight.push(Arc::clone(&document));
        });
        self.owner.run(|| {
            spawn(async move {
                let saving = blocking(move || match document.save_force() {
                    Ok(()) => {
                        match crate::expdf::sync_working_pdf_to_expdf_force(document.path()) {
                            Ok(()) => {
                                let mtime = std::fs::metadata(document.path())
                                    .and_then(|meta| meta.modified())
                                    .unwrap_or_else(|_| SystemTime::now());
                                SaveOutcome::Saved { document, mtime }
                            }
                            Err(err) => SaveOutcome::Failed {
                                document,
                                error: err.to_string(),
                                scope: SaveFailureScope::ExpdfArchive,
                            },
                        }
                    }
                    Err(err) => SaveOutcome::Failed {
                        document,
                        error: err.to_string(),
                        scope: SaveFailureScope::Document,
                    },
                });
                let result = saving.await;
                self.remove_in_flight(std::slice::from_ref(&doc_for_cleanup));
                match result {
                    Ok(SaveOutcome::Saved { document, mtime }) => {
                        self.note_saved(document.path(), mtime);
                        self.clear_expdf_dirty(document.path());
                        crate::annotate::tag_index::index(&document);
                        if !self.has_unsaved_changes(document.path()) {
                            self.tabs.set_dirty_resolved(document.path(), false);
                        }
                    }
                    Ok(SaveOutcome::Failed {
                        document,
                        error,
                        scope,
                    }) => {
                        log::warn!("save_force: {}: {error}", document.path().display());
                        if scope == SaveFailureScope::ExpdfArchive {
                            self.mark_expdf_dirty(document.path());
                        }
                        self.requeue_unsaved(Arc::clone(&document));
                        self.tabs.set_dirty_resolved(document.path(), true);
                        self.show_save_failed(document, error);
                    }
                    Ok(SaveOutcome::ExternalConflict { document, scope }) => {
                        if scope == SaveFailureScope::ExpdfArchive {
                            self.mark_expdf_dirty(document.path());
                        }
                        self.requeue_unsaved(Arc::clone(&document));
                        self.tabs.set_dirty_resolved(document.path(), true);
                        self.show_save_conflict(document);
                    }
                    Err(err) => {
                        log::error!("save_force: the saving thread failed: {err}");
                        self.requeue_unsaved(doc_for_cleanup);
                        self.tabs.set_dirty_resolved(&key_path, true);
                    }
                }
                self.bump_all_revisions();
            });
        });
    }

    /// Asks where to save a copy of the shown PDF (including unsaved edits) and writes it atomically.
    pub(crate) fn save_as_copy(self) {
        let Some(document) = self.document() else {
            return;
        };
        self.save_document_as_copy(document);
    }

    /// Asks where to save a copy of `document` (including unsaved edits) and writes it atomically,
    /// even if the reader has already switched to another tab.
    pub(crate) fn save_document_as_copy(self, document: Arc<Document>) {
        let original = document.path().to_path_buf();
        let display_path =
            crate::expdf::expdf_for_working_path(&original).unwrap_or_else(|| original.clone());
        let stem = display_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dialog = SaveDialog::new()
            .title(t!("tabs.save_new.title"))
            .file_name(format!("{stem}.pdf"))
            .filter(FileFilter::new(t!("open.filter.pdf"), ["pdf"]));
        let answer = pick_save_path(dialog);
        self.owner.run(|| {
            spawn(async move {
                let path = match answer.await {
                    Ok(Some(path)) => path,
                    Ok(None) => return,
                    Err(err) => {
                        log::warn!("save_as_copy: the dialog failed: {err}");
                        return;
                    }
                };
                if same_file(&path, &original) {
                    self.requeue_unsaved(document);
                    self.save_now();
                    return;
                }
                let mupdf = match document.mupdf() {
                    Ok(mupdf) => mupdf,
                    Err(err) => {
                        show_message(
                            t!("save.failed", name = file_name(&path)),
                            friendly_save_error(&err.to_string()),
                        );
                        return;
                    }
                };
                let target = path.clone();
                let written = blocking(move || -> Result<(), String> {
                    let temp = target.with_extension("pdf.tmp");
                    let saved = mupdf
                        .lock()
                        .map_err(|_| "document lock poisoned".to_owned())?
                        .save_pdf(&temp);
                    if let Err(err) = saved {
                        let _ = std::fs::remove_file(&temp);
                        return Err(err.to_string());
                    }
                    std::fs::rename(&temp, &target).map_err(|err| err.to_string())
                })
                .await;
                if let Err(err) = written
                    .map_err(|err| err.to_string())
                    .and_then(|result| result)
                {
                    log::warn!("save_as_copy: {}: {err}", path.display());
                    show_message(
                        t!("save.failed", name = file_name(&path)),
                        friendly_save_error(&err),
                    );
                }
            });
        });
    }

    /// Discards unsaved in-memory edits on the shown PDF, reverting it to its on-disk version.
    pub(crate) fn discard_unsaved(self) {
        if let Some(task) = self.pending.replace(None) {
            task.cancel();
        }
        let Some(document) = self.document() else {
            return;
        };
        self.unsaved.with(|unsaved| {
            unsaved.retain(|kept| !Arc::ptr_eq(kept, &document));
        });
        self.clear_expdf_dirty(document.path());
        self.settle(document.path());
        match document.revert() {
            Ok(()) => {
                self.tabs.set_dirty_resolved(document.path(), false);
                self.bump_all_revisions();
            }
            Err(err) => show_problem(t!("tabs.discard_failed"), &err),
        }
    }

    /// Synchronously flushes every unsaved document on the current thread (used during window close
    /// and app quit so pending saves cannot be dropped by a cancelled background task).
    ///
    /// External conflicts are skipped without overwriting so both the on-disk file and the `.oplog`
    /// recovery journal remain intact.
    pub(crate) fn save_sync(self) {
        if let Some(task) = self.pending.replace(None) {
            task.cancel();
        }
        let mut documents = self.unsaved.replace(Vec::new());
        // Include any documents currently in flight so acquiring `edit_gate` inside `Document::save`
        // waits for an in-progress background save before exiting.
        self.in_flight.with(|in_flight| {
            for doc in in_flight.iter() {
                if !documents.iter().any(|existing| Arc::ptr_eq(existing, doc)) {
                    documents.push(Arc::clone(doc));
                }
            }
        });
        for document in documents {
            let path = document.path().to_path_buf();
            let was_expdf_dirty = self.is_expdf_dirty(&path);
            let needs_pdf_save = document.has_unsaved_changes();
            if !needs_pdf_save && !was_expdf_dirty {
                continue;
            }
            match document.save() {
                Ok(()) => match crate::expdf::sync_working_pdf_to_expdf(&path) {
                    Ok(()) => {
                        let mtime = std::fs::metadata(&path)
                            .and_then(|meta| meta.modified())
                            .unwrap_or_else(|_| SystemTime::now());
                        self.note_saved(&path, mtime);
                        self.clear_expdf_dirty(&path);
                        self.tabs.set_dirty_resolved(&path, false);
                    }
                    Err(crate::expdf::ExpdfSyncError::ExternalConflict(_)) => {
                        log::warn!(
                            "save_sync: skipped {} because the .expdf archive changed externally",
                            path.display()
                        );
                        self.mark_expdf_dirty(&path);
                        self.requeue_unsaved(document);
                        self.tabs.set_dirty_resolved(&path, true);
                    }
                    Err(crate::expdf::ExpdfSyncError::Failed(err)) => {
                        log::error!("save_sync expdf: {}: {err}", path.display());
                        self.mark_expdf_dirty(&path);
                        self.requeue_unsaved(document);
                        self.tabs.set_dirty_resolved(&path, true);
                    }
                },
                Err(document::Error::ExternalConflict(_)) => {
                    // Leave disk and recovery `.oplog` untouched for crash recovery.
                    log::warn!(
                        "save_sync: skipped {} because it changed externally (edits kept in oplog)",
                        path.display()
                    );
                    self.requeue_unsaved(document);
                    self.tabs.set_dirty_resolved(&path, true);
                }
                Err(err) => {
                    log::error!("save_sync: {}: {err}", path.display());
                    self.requeue_unsaved(document);
                    self.tabs.set_dirty_resolved(&path, true);
                }
            }
        }
    }

    /// Brings back the edits a crash left unsaved in the file at `path`, once a run, for the reader to keep or
    /// discard. Checks off the UI thread so opening or switching tabs never stalls on PDF parsing.
    fn recover(self, path: &Path) {
        let asked_before = self.asked.with(|asked| {
            let before = asked.iter().any(|asked| asked == path);
            if !before {
                asked.push(path.to_path_buf());
            }
            before
        });
        if asked_before {
            return;
        }
        let path = path.to_path_buf();
        spawn(async move {
            let resolved = crate::expdf::resolve_open_path(&path);
            let outcome = blocking(move || -> Option<document::Result<Vec<String>>> {
                // Skip opening documents that have no crash-recovery `.oplog` on disk (100% of
                // non-PDFs and almost all clean opens) so we never race with `PageCanvas::open`.
                if !registry().has_oplog(&resolved) {
                    return None;
                }
                let document = registry().open(&resolved).ok()?;
                if !document.is_recoverable() {
                    return None;
                }
                Some(document.recover())
            })
            .await;
            match outcome {
                Ok(Some(Ok(changes))) => {
                    self.tabs.set_dirty_resolved(&path, true);
                    self.bump_all_revisions();
                    self.recovered
                        .update(|recovered| recovered.push(Recovered { path, changes }));
                }
                Ok(Some(Err(err))) => show_problem(t!("recover.failed"), &err),
                Ok(None) | Err(_) => {}
            }
        });
    }

    /// The edits brought back for the shown file that the reader hasn't kept or discarded (tracked); `None` when
    /// there are none.
    pub(crate) fn recovered(self) -> Option<Vec<String>> {
        let shown = self.tabs.shown_path()?;
        self.recovered.with(|recovered| {
            recovered
                .iter()
                .find(|r| r.path == shown)
                .map(|r| r.changes.clone())
        })
    }

    /// Keeps the shown file's recovered edits: saved like any other.
    pub(crate) fn keep_recovered(self) {
        if let Some(document) = self.document() {
            self.edited(document, EditKind::General);
        }
    }

    /// Discards the shown file's recovered edits: the file stays as it is on disk.
    pub(crate) fn discard_recovered(self) {
        let Some(document) = self.document() else {
            return;
        };
        self.clear_expdf_dirty(document.path());
        self.settle(document.path());
        match document.revert() {
            Ok(()) => {
                self.tabs.set_dirty_resolved(document.path(), false);
                self.bump_all_revisions();
            }
            Err(err) => show_problem(t!("recover.discard_failed"), &err),
        }
    }

    /// The edits brought back for the file at `path` are decided: its bar goes.
    fn settle(self, path: &Path) {
        let matches_path = |entry: &Recovered| {
            entry.path == path || {
                let resolved = crate::expdf::resolve_open_path(&entry.path);
                resolved == path || same_file(&resolved, path)
            }
        };
        let waiting = untracked(|| self.recovered.with(|all| all.iter().any(matches_path)));
        if waiting {
            self.recovered
                .update(|all| all.retain(|entry| !matches_path(entry)));
        }
    }
}

/// Whether `stored` and `query` refer to the same document path (directly or via a cached `.expdf`
/// working PDF mapping).
fn path_matches(stored: &Path, query: &Path) -> bool {
    if stored == query || same_file(stored, query) {
        return true;
    }
    if crate::expdf::is_expdf_path(query) {
        let resolved = crate::expdf::resolve_open_path_cached(query);
        return stored == resolved || same_file(stored, &resolved);
    }
    false
}

/// Whether `a` and `b` point to the same file on disk.
fn same_file(a: &Path, b: &Path) -> bool {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    canonical(a) == canonical(b)
}

/// The name of the file at `path`, as the reader knows it.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Tells the reader something failed: `title`, and what went wrong.
fn show_problem(title: String, err: &document::Error) {
    log::warn!("{title}: {err}");
    show_message(title, err.to_string());
}

/// Shows the reader `title` and `detail`, with one button to close them.
pub(crate) fn show_message(title: String, detail: String) {
    spawn(async move {
        let shown = alert_dialog()
            .title(title)
            .description(detail)
            .cancel("ok", t!("dialog.ok"))
            .close_on_backdrop_press(true)
            .close_on_escape(true)
            .show()
            .await;
        if let Err(err) = shown {
            log::warn!("cannot show a message: {err}");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};

    use ecclesia_core::annot::{Annotation, Boxed, Style};
    use ecclesia_mupdf::PageRect;

    use super::*;

    fn corpus(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus")
            .join(name)
    }

    #[test]
    fn classify_save_error_maps_locked_readonly_and_disk_full_messages() {
        for raw in [
            "Access is denied. (os error 5)",
            "cannot read or write the file: os error 5",
            "The process cannot access the file because it is being used by another process. (os error 32)",
            "sharing violation on target",
            "Permission denied (os error 13)",
            "Read-only file system (os error 30)",
        ] {
            assert_eq!(
                classify_save_error(raw),
                SaveErrorKind::InUseOrReadOnly,
                "expected InUseOrReadOnly for {raw:?}"
            );
        }
        assert_eq!(
            classify_save_error("No space left on device (os error 28)"),
            SaveErrorKind::DiskFull
        );
        assert_eq!(
            classify_save_error("the saved file did not read back the same"),
            SaveErrorKind::Other
        );
    }

    #[test]
    fn failed_save_keeps_unsaved_changes_and_requeues_document() {
        static TEST_PATHS: OnceLock<Mutex<Option<(PathBuf, PathBuf)>>> = OnceLock::new();

        let temp_dir = std::env::temp_dir().join(format!(
            "ecclesia-app-editing-fail-recovery-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).expect("temp dir");
        let pdf_path = temp_dir.join("paper.pdf");
        std::fs::copy(corpus("base14-outline-annot.pdf"), &pdf_path).expect("copy corpus pdf");
        // Blocking directory at the exact sibling staging path forces `save::replace` to fail reliably
        // on every OS and privilege level without modifying `paper.pdf` itself.
        let blocker_dir = temp_dir.join(".paper.pdf.ecclesiapdf-saving");
        std::fs::create_dir(&blocker_dir).expect("create blocking staging directory");

        *TEST_PATHS
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("test paths lock") = Some((pdf_path.clone(), blocker_dir.clone()));

        #[nsh_core::prelude::component]
        fn Probe() -> impl IntoElement {
            let (pdf, blocker) = TEST_PATHS
                .get()
                .expect("test paths initialized")
                .lock()
                .expect("test paths lock")
                .clone()
                .expect("test paths set");

            let pages = crate::goto::PageState::new();
            let live = crate::settings::Live::new();
            let recent = crate::recent::RecentState::new();
            let mut initial_tabs = crate::tabs::Tabs::default();
            initial_tabs.open(pdf.clone(), 0);
            let tabs = crate::tabs::TabState::new(initial_tabs, pages, live, recent);
            let revision = signal(0u64);
            let editing = Editing::new(tabs, revision);

            let note = Annotation::new(
                0,
                Shape::Boxed(
                    Boxed::Note,
                    PageRect {
                        x0: 24.0,
                        y0: 24.0,
                        x1: 48.0,
                        y1: 48.0,
                    },
                ),
                Style::default(),
                "Tester",
            );
            let op = Operation::new("Add note", vec![Change::CreateAnnotation(note)]);
            assert!(editing.apply(&op), "edit must apply cleanly");
            assert!(
                editing.has_unsaved_changes(&pdf),
                "applied edit must mark document unsaved"
            );

            let rev_before_fail = untracked(|| editing.revision());
            let phase = stored(0u8);
            let rev_before_retry = stored(0u64);
            let status = signal(String::from("pending"));

            editing.save_now();

            effect(move || {
                let rev = editing.revision();
                untracked(|| {
                    let current_phase = phase.with(|p| *p);
                    if current_phase == 0 && rev > rev_before_fail {
                        let still_in_flight = editing.in_flight.with(|list| !list.is_empty());
                        if still_in_flight {
                            return;
                        }
                        let has_unsaved = editing.has_unsaved_changes(&pdf);
                        let unsaved_len = editing.unsaved.with(|list| list.len());
                        let in_flight_len = editing.in_flight.with(|list| list.len());
                        let doc_unsaved = editing
                            .document_at(&pdf)
                            .is_some_and(|doc| doc.has_unsaved_changes());
                        let tab_dirty = tabs.current().active().is_some_and(|tab| tab.dirty);
                        if has_unsaved
                            && unsaved_len == 1
                            && in_flight_len == 0
                            && doc_unsaved
                            && tab_dirty
                        {
                            phase.replace(1);
                            rev_before_retry.replace(rev);
                            // Unblock staging path and verify a subsequent save drains the re-queued doc.
                            std::fs::remove_dir(&blocker).expect("remove blocker dir");
                            editing.save_now();
                        } else {
                            status.set(format!(
                                "bad_fail has_unsaved={has_unsaved} unsaved={unsaved_len} in_flight={in_flight_len} doc_unsaved={doc_unsaved} tab_dirty={tab_dirty}"
                            ));
                        }
                    } else if current_phase == 1 && rev > rev_before_retry.with(|r| *r) {
                        let still_in_flight = editing.in_flight.with(|list| !list.is_empty());
                        if still_in_flight {
                            return;
                        }
                        phase.replace(2);
                        let has_unsaved = editing.has_unsaved_changes(&pdf);
                        let unsaved_len = editing.unsaved.with(|list| list.len());
                        let in_flight_len = editing.in_flight.with(|list| list.len());
                        status.set(format!(
                            "ok has_unsaved={has_unsaved} unsaved={unsaved_len} in_flight={in_flight_len}"
                        ));
                    }
                });
            });

            view().child(text(move || status.get()))
        }

        let root = nsh_core::element::Root::of::<Probe>().translations(crate::l10n::translations());
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport =
            nsh_core::geometry::size(nsh_core::geometry::px(400.0), nsh_core::geometry::px(120.0));
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within(
            "text:ok has_unsaved=false unsaved=0 in_flight=0",
            Duration::from_secs(5),
        )
        .expect("failed save must keep has_unsaved_changes=true and requeue into unsaved until retry succeeds");
        drop(app);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
