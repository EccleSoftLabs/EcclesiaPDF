//! One open file (plan K.5): the MuPDF document, its display lists, each page's revision, and its edits. Every view
//! of a file shares one [`Document`] (through [`crate::registry::Registry`]), so the file is parsed once and its
//! caches serve every view.
//!
//! A PDF can be edited (K.14, K.15): each [`Operation`] is applied inside one MuPDF operation and written to the
//! operation log before it counts, undo and redo walk MuPDF's journal and are logged too, and [`Document::save`]
//! writes the file atomically. Edits a run didn't save are offered again when the file next opens
//! ([`Document::recover`]).
//!
//! shortcut: the annotation model (K.14 step 1) joins `Document` when annotations are edited (Phase 3).

mod identity;

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

use ecclesia_mupdf::{DisplayList, Layer, MuError, Reflow, ReflowStyle, Save, UndoState};

pub use identity::{DiskVersion, FileId};

use crate::edit::{Change, Operation, Pages};
use crate::oplog::{self, Log, Record};

/// A MuPDF document as the render pool takes it: one thread uses it at a time.
pub type SharedMupdf = Arc<Mutex<ecclesia_mupdf::Document>>;

/// Why a document couldn't be opened, woken, hibernated, edited or saved.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file or the operation log couldn't be read or written.
    Io(std::io::Error),
    /// MuPDF couldn't open, read, edit or write it.
    Mupdf(MuError),
    /// The document has unsaved changes, so it stays open.
    UnsavedChanges,
    /// Only a PDF can be edited and saved.
    ReadOnly,
    /// The file written didn't read back with the document's pages, so it didn't replace the old one.
    Unverified,
    /// Another program modified the file on disk since it was last opened, reloaded, or saved.
    ExternalConflict(PathBuf),
    /// The PDF is encrypted and requires a password before it can be viewed or edited.
    PasswordRequired,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "cannot read or write the file: {err}"),
            Self::Mupdf(err) => write!(f, "{err}"),
            Self::UnsavedChanges => f.write_str("the document has unsaved changes"),
            Self::ReadOnly => f.write_str("only a PDF can be edited"),
            Self::Unverified => f.write_str("the saved file did not read back the same"),
            Self::ExternalConflict(_) => f.write_str("the file was modified by another program"),
            Self::PasswordRequired => f.write_str("this PDF requires a password to open"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Mupdf(err) => Some(err),
            Self::UnsavedChanges
            | Self::ReadOnly
            | Self::Unverified
            | Self::ExternalConflict(_)
            | Self::PasswordRequired => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<MuError> for Error {
    fn from(err: MuError) -> Self {
        Self::Mupdf(err)
    }
}

/// The result of a document operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Progress step published by a background progressive Markdown upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownUpgradeStep {
    /// Monotonic generation counter incremented whenever a milestone or final PDF is installed.
    pub generation: u64,
    /// `true` once the background upgrade has finished (successfully or after failure).
    pub done: bool,
}

/// Opaque waiter for an active progressive Markdown upgrade that does not keep [`Document`] alive.
#[derive(Clone)]
pub struct MarkdownUpgradeWaiter(Arc<MarkdownUpgrade>);

impl fmt::Debug for MarkdownUpgradeWaiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MarkdownUpgradeWaiter")
            .finish_non_exhaustive()
    }
}

impl MarkdownUpgradeWaiter {
    /// Blocks until the active progressive Markdown upgrade publishes a new milestone beyond
    /// `after_gen` or finishes, returning `Some(step)`, or `None` if cancelled.
    #[must_use]
    pub fn wait_step(&self, after_gen: u64) -> Option<MarkdownUpgradeStep> {
        self.0.wait_step(after_gen)
    }
}

#[derive(Debug, Default)]
struct UpgradeProgress {
    generation: u64,
    done: bool,
}

/// Coordinates a background multi-core Markdown-to-PDF upgrade after an instant Stage-1 preview.
struct MarkdownUpgrade {
    cancel: AtomicBool,
    progress: Mutex<UpgradeProgress>,
    cv: Condvar,
}

impl MarkdownUpgrade {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cancel: AtomicBool::new(false),
            progress: Mutex::new(UpgradeProgress::default()),
            cv: Condvar::new(),
        })
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        if let Ok(mut p) = self.progress.lock() {
            p.done = true;
        }
        self.cv.notify_all();
    }

    fn is_running(&self) -> bool {
        let p = self.progress.lock().expect("upgrade lock poisoned");
        !p.done && !self.cancel.load(Ordering::Acquire)
    }

    fn needs_sync(&self, seen_gen: u64) -> bool {
        let p = self.progress.lock().expect("upgrade lock poisoned");
        if self.cancel.load(Ordering::Acquire) {
            return false;
        }
        !p.done || p.generation > seen_gen
    }

    fn bump(&self, done: bool) {
        let mut p = self.progress.lock().expect("upgrade lock poisoned");
        p.generation = p.generation.wrapping_add(1);
        if done {
            p.done = true;
        }
        self.cv.notify_all();
    }

    fn finish_without_bump(&self) {
        if let Ok(mut p) = self.progress.lock() {
            p.done = true;
        }
        self.cv.notify_all();
    }

    fn wait_step(&self, after_gen: u64) -> Option<MarkdownUpgradeStep> {
        let mut p = self.progress.lock().expect("upgrade lock poisoned");
        while p.generation <= after_gen && !p.done && !self.cancel.load(Ordering::Acquire) {
            p = self.cv.wait(p).expect("upgrade condvar poisoned");
        }
        if self.cancel.load(Ordering::Acquire) {
            return None;
        }
        Some(MarkdownUpgradeStep {
            generation: p.generation,
            done: p.done,
        })
    }
}

struct PendingMarkdownUpgrade {
    markdown: String,
    font_size: f32,
    style: ReflowStyle,
    chunk0_raw_pdf: Vec<u8>,
    upgrade: Arc<MarkdownUpgrade>,
}

/// Cached PDF optional-content layers paired with a monotonic invalidation generation so an
/// in-flight MuPDF layer read can never overwrite a concurrent layer edit.
#[derive(Default)]
struct LayersCache {
    generation: u64,
    layers: Option<Vec<Layer>>,
}

/// One open file, shared by its views.
pub struct Document {
    /// The path it was opened by, to open it again after hibernating and to save over.
    path: PathBuf,
    /// Its operation log's file; `None` when it can't be edited (not a PDF).
    log_path: Option<PathBuf>,
    /// Serializes mutating document operations so the MuPDF lock can be released before writing
    /// to the operation log without allowing concurrent saves or edits to interleave.
    edit_gate: Mutex<()>,
    /// Cached PDF optional-content groups populated lazily on [`Document::layers`].
    layers: Mutex<LayersCache>,
    state: Mutex<State>,
}

/// Maximum number of per-page MuPDF [`DisplayList`]s retained on [`Document`] at once.
///
/// Bounding this shared LRU cache prevents scrolling through 500+ math-heavy pages from pinning
/// every visited page's vector paths, text runs, and FreeType font references in RAM forever.
const MAX_CACHED_DISPLAY_LISTS: usize = 32;

/// Small bounded LRU cache of finished per-page display lists (most recently used at the back).
#[derive(Default)]
struct DisplayListCache {
    entries: Vec<(usize, Arc<DisplayList>)>,
}

impl DisplayListCache {
    fn get(&mut self, page: usize) -> Option<Arc<DisplayList>> {
        let pos = self.entries.iter().position(|(p, _)| *p == page)?;
        let entry = self.entries.remove(pos);
        let list = Arc::clone(&entry.1);
        self.entries.push(entry);
        Some(list)
    }

    fn insert(&mut self, page: usize, list: Arc<DisplayList>) {
        if let Some(pos) = self.entries.iter().position(|(p, _)| *p == page) {
            self.entries.remove(pos);
        } else if self.entries.len() >= MAX_CACHED_DISPLAY_LISTS {
            self.entries.remove(0);
        }
        self.entries.push((page, list));
    }

    fn remove(&mut self, page: usize) {
        if let Some(pos) = self.entries.iter().position(|(p, _)| *p == page) {
            self.entries.remove(pos);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

struct State {
    /// Which version of the file it is; a save makes a new one.
    id: FileId,
    /// Full-file on-disk content snapshot recorded at open, reload, or last save to detect external edits.
    disk_version: Option<DiskVersion>,
    /// `None` while hibernating.
    mupdf: Option<SharedMupdf>,
    /// Bounded LRU of finished display lists by page, each recorded at the page's current revision.
    lists: DisplayListCache,
    /// Each changed page's revision; a page never changed is at 0.
    revisions: HashMap<usize, u64>,
    /// Goes up with every layout of a reflowable document, which changes every page: it adds to each page's
    /// revision.
    layouts: u64,
    /// The pages a reflowable document is laid out on, to lay it out the same way after hibernating.
    reflow: Option<Reflow>,
    /// The styling (document CSS toggle + user CSS/font) applied to a reflowable document.
    reflow_style: ReflowStyle,
    /// The operation log and the undo history it records; `None` when the document can't be edited.
    log: Option<Log>,
    /// Edits an earlier run logged and never saved, until they are recovered or discarded.
    recovery: Option<oplog::Read>,
    /// Goes up with every operation applied, undone or redone, and every recovery.
    edits: u64,
    /// The ids of the annotations the views leave out (A.19's "show only matching"); empty for none.
    hidden: Arc<[String]>,
    /// Self weak reference attached by [`crate::registry::Registry`] so progressive Markdown
    /// upgrades can run without extending the document's lifetime.
    self_weak: Weak<Document>,
    /// Active background progressive Markdown upgrade handle, if any.
    markdown_upgrade: Option<Arc<MarkdownUpgrade>>,
    /// Pending Stage-2 job queued during `open_as_with_style_inner(..., progressive = true)`.
    pending_upgrade: Option<PendingMarkdownUpgrade>,
    /// Whether this Markdown document was opened in interactive progressive mode.
    progressive_markdown: bool,
    /// `true` while an encrypted PDF still requires a password before pages can be read or edited.
    locked: bool,
    /// In-memory password that unlocked this PDF, used solely to re-authenticate MuPDF on wake,
    /// save-rewrite, revert, or reload. Never logged or persisted.
    auth_password: Option<String>,
}

impl State {
    fn unsaved(&self) -> bool {
        self.log.as_ref().is_some_and(|log| log.history().unsaved())
    }

    /// Every page may have changed: every list goes and every revision goes up.
    /// Page `page` changed: its revision goes up and its display list goes.
    fn page_changed(&mut self, page: usize) {
        *self.revisions.entry(page).or_insert(0) += 1;
        self.lists.remove(page);
    }

    fn all_pages_changed(&mut self) {
        self.layouts += 1;
        self.lists.clear();
    }

    fn pages_changed(&mut self, pages: &Pages) {
        match pages {
            Pages::These(pages) => pages.iter().for_each(|&page| self.page_changed(page)),
            Pages::Every => self.all_pages_changed(),
        }
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        f.debug_struct("Document")
            .field("id", &state.id)
            .field("hibernating", &state.mupdf.is_none())
            .field("locked", &state.locked)
            .field("lists", &state.lists.len())
            .field("unsaved", &state.unsaved())
            .finish()
    }
}

impl Document {
    /// Opens the file at `path`, logging edits in the default folder (`registry::default_log_dir`).
    ///
    /// # Errors
    ///
    /// The file can't be read, or MuPDF can't open it.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_as(FileId::of(path)?, path, &crate::registry::default_log_dir())
    }

    /// Opens the file at `path`, already known as `id`. A PDF logs its edits in `log_dir`; edits left there by an
    /// earlier run are found ([`Document::is_recoverable`]).
    pub(crate) fn open_as(id: FileId, path: &Path, log_dir: &Path) -> Result<Self> {
        Self::open_as_with_style(id, path, log_dir, None, &ReflowStyle::default())
    }

    /// Opens the file at `path` with an initial `font_size` and `style` so Markdown renders ONCE
    /// at the user's actual reading preferences instead of rendering twice on open.
    pub(crate) fn open_as_with_style(
        id: FileId,
        path: &Path,
        log_dir: &Path,
        font_size: Option<f32>,
        style: &ReflowStyle,
    ) -> Result<Self> {
        Self::open_as_with_style_inner(id, path, log_dir, font_size, style, false)
    }

    /// Opens the file at `path`, optionally using instant Stage-1 preview + parallel background
    /// full-document compilation for large/math-heavy uncached Markdown files.
    pub(crate) fn open_as_with_style_inner(
        id: FileId,
        path: &Path,
        log_dir: &Path,
        font_size: Option<f32>,
        style: &ReflowStyle,
        progressive: bool,
    ) -> Result<Self> {
        let pdf = is_pdf_file(path)?;
        let is_md = !pdf && crate::markdown_pdf::is_markdown_path(path);
        let target_md_size = is_md.then(|| {
            crate::markdown_pdf::clamp_markdown_font_size(
                font_size.unwrap_or(crate::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT),
            )
        });
        let (mupdf, pending_upgrade, markdown_upgrade) = if is_md && progressive {
            let markdown = fs::read_to_string(path)?;
            let size = target_md_size.unwrap_or(crate::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT);
            if let Some(cached) =
                crate::markdown_pdf::try_cached_markdown_pdf_source(&markdown, size, style)
            {
                (cached.open_mupdf()?, None, None)
            } else if crate::markdown_pdf::should_use_progressive_preview(&markdown) {
                let preview = crate::markdown_pdf::render_markdown_preview_with_style(
                    &markdown, size, style,
                )?;
                let doc =
                    ecclesia_mupdf::Document::from_bytes(&preview.preview_pdf, "markdown.pdf")?;
                if preview.chunks_count > 1 {
                    let upgrade = MarkdownUpgrade::new();
                    let pending = PendingMarkdownUpgrade {
                        markdown,
                        font_size: size,
                        style: style.clone(),
                        chunk0_raw_pdf: preview.chunk0_raw_pdf,
                        upgrade: Arc::clone(&upgrade),
                    };
                    (doc, Some(pending), Some(upgrade))
                } else {
                    (doc, None, None)
                }
            } else {
                let source =
                    crate::markdown_pdf::render_markdown_source_with_style(&markdown, size, style)?;
                (source.open_mupdf()?, None, None)
            }
        } else {
            (
                open_mupdf_with_style(path, pdf, target_md_size, style)?,
                None,
                None,
            )
        };
        let locked = mupdf.needs_password();
        let log_path = pdf.then(|| log_dir.join(format!("{:016x}.oplog", id.path_key())));
        let recovery = if locked {
            None
        } else {
            log_path.as_deref().and_then(|log| recovery(log, &id))
        };
        let log = log_path.clone().map(|log| Log::new(log, id.fingerprint()));
        let initial_reflow = target_md_size.map(|sz| Reflow {
            width: 0.0,
            height: 0.0,
            font_size: sz,
        });
        let initial_style = if is_md {
            style.clone()
        } else {
            ReflowStyle::default()
        };
        let disk_version = DiskVersion::of(path).ok();
        Ok(Self {
            path: path.to_owned(),
            log_path,
            edit_gate: Mutex::new(()),
            layers: Mutex::new(LayersCache::default()),
            state: Mutex::new(State {
                id,
                disk_version,
                mupdf: Some(Arc::new(Mutex::new(mupdf))),
                lists: DisplayListCache::default(),
                revisions: HashMap::new(),
                layouts: 0,
                reflow: initial_reflow,
                reflow_style: initial_style,
                log,
                recovery,
                edits: 0,
                hidden: Arc::from([]),
                self_weak: Weak::new(),
                markdown_upgrade,
                pending_upgrade,
                progressive_markdown: is_md && progressive,
                locked,
                auth_password: None,
            }),
        })
    }

    /// Attaches a weak self-reference and launches any pending progressive Stage-2 Markdown
    /// background build.
    pub(crate) fn attach_and_start_markdown_upgrade(self: &Arc<Self>) {
        let pending = {
            let mut state = self.lock();
            state.self_weak = Arc::downgrade(self);
            state.pending_upgrade.take()
        };
        if let Some(pending) = pending {
            spawn_markdown_upgrade(Arc::downgrade(self), pending);
        }
    }

    /// Returns whether this Markdown document is currently upgrading in the background from an
    /// instant Stage-1 preview to the full compiled PDF.
    #[must_use]
    pub fn is_markdown_upgrading(&self) -> bool {
        self.lock()
            .markdown_upgrade
            .as_ref()
            .is_some_and(|u| u.is_running())
    }

    /// Returns whether a canvas last synced at `seen_gen` still needs to watch or pull a newer
    /// progressive Markdown upgrade (including an upgrade that already completed before the canvas
    /// attached its watcher).
    #[must_use]
    pub fn needs_markdown_upgrade_sync(&self, seen_gen: u64) -> bool {
        self.lock()
            .markdown_upgrade
            .as_ref()
            .is_some_and(|u| u.needs_sync(seen_gen))
    }

    /// Returns an opaque waiter for the active progressive Markdown upgrade that does not retain
    /// a strong reference to this [`Document`], or `None` if no upgrade is attached.
    #[must_use]
    pub fn markdown_upgrade_waiter(&self) -> Option<MarkdownUpgradeWaiter> {
        self.lock()
            .markdown_upgrade
            .clone()
            .map(MarkdownUpgradeWaiter)
    }

    /// Blocks until the active progressive Markdown upgrade publishes a new milestone beyond
    /// `after_gen` or finishes, returning `Some(step)`, or `None` if cancelled or no upgrade is
    /// active.
    #[must_use]
    pub fn wait_for_markdown_upgrade_step(&self, after_gen: u64) -> Option<MarkdownUpgradeStep> {
        let upgrade = self.lock().markdown_upgrade.clone()?;
        upgrade.wait_step(after_gen)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("document lock poisoned")
    }

    fn lock_edit(&self) -> Result<MutexGuard<'_, ()>> {
        self.edit_gate
            .lock()
            .map_err(|_| Error::Io(io::Error::other("document edit lock poisoned")))
    }

    fn invalidate_layers(&self) {
        if let Ok(mut cache) = self.layers.lock() {
            cache.layers = None;
            cache.generation = cache.generation.wrapping_add(1);
        }
    }

    fn operation_invalidates_layers(&self, operation: &Operation) -> bool {
        if operation
            .changes
            .iter()
            .any(|change| matches!(change, Change::SetLayer { .. }))
        {
            return true;
        }
        let Ok(cache) = self.layers.lock() else {
            return true;
        };
        let Some(cached) = cache.layers.as_ref() else {
            return false;
        };
        operation.changes.iter().any(|change| match change {
            Change::CreateAnnotation(annot) | Change::UpdateAnnotation(annot) => annot
                .layer
                .as_deref()
                .is_some_and(|name| !cached.iter().any(|layer| layer.name == name)),
            _ => false,
        })
    }

    /// The document's optional-content layers (PDF OCGs), cached after the first read so hot
    /// annotation paths take zero MuPDF locks until a layer-changing edit, save, or reload.
    ///
    /// # Errors
    ///
    /// Waking failed, or MuPDF couldn't read the document's layers.
    pub fn layers(&self) -> Result<Vec<Layer>> {
        let (cached, generation) = {
            let cache = self
                .layers
                .lock()
                .map_err(|_| Error::Io(io::Error::other("layers lock poisoned")))?;
            (cache.layers.clone(), cache.generation)
        };
        if let Some(layers) = cached {
            return Ok(layers);
        }
        let shared = self.mupdf()?;
        let fresh = {
            let mupdf = lock_mupdf(&shared)?;
            mupdf.layers()?
        };
        if let Ok(mut cache) = self.layers.lock()
            && cache.generation == generation
        {
            cache.layers = Some(fresh.clone());
        }
        Ok(fresh)
    }

    /// Which file it is, as last opened or saved.
    pub fn id(&self) -> FileId {
        self.lock().id.clone()
    }

    /// The path it was opened by.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The MuPDF document, opened again first if the document was hibernating.
    ///
    /// # Errors
    ///
    /// Waking failed: the file is gone or no longer opens.
    pub fn mupdf(&self) -> Result<SharedMupdf> {
        let mut state = self.lock();
        if let Some(mupdf) = &state.mupdf {
            return Ok(Arc::clone(mupdf));
        }
        // shortcut: a file changed on disk while hibernating is simply opened again; K.18 notices changes.
        let id = FileId::of(&self.path)?;
        let mut document = open_mupdf_with_style(
            &self.path,
            self.log_path.is_some(),
            state.reflow.map(|r| r.font_size),
            &state.reflow_style,
        )?;
        if document.needs_password() {
            let unlocked = state
                .auth_password
                .as_deref()
                .is_some_and(|pw| document.authenticate_password(pw));
            if unlocked {
                state.locked = false;
            } else {
                state.locked = true;
                state.auth_password = None;
            }
        } else {
            state.locked = false;
            state.auth_password = None;
        }
        if !state.locked
            && let Some(reflow) = state.reflow
            && document.is_reflowable()?
        {
            document.set_reflow_style(&state.reflow_style)?;
            document.reflow(reflow, None)?;
        }
        // A new journal: the log starts again from the file as it is now.
        if let Some(log) = state.log.as_mut() {
            log.restart(id.fingerprint());
        }
        state.id = id;
        state.disk_version = DiskVersion::of(&self.path).ok();
        let mupdf = Arc::new(Mutex::new(document));
        state.mupdf = Some(Arc::clone(&mupdf));
        Ok(mupdf)
    }

    /// Whether it is hibernating: its MuPDF document is closed until a view needs it.
    pub fn is_hibernating(&self) -> bool {
        self.lock().mupdf.is_none()
    }

    /// Frees its memory: drops the display lists, then closes the MuPDF document (once render jobs still using it
    /// finish). Views drop their own tiles.
    ///
    /// # Errors
    ///
    /// [`Error::UnsavedChanges`]: a document with unsaved changes never hibernates.
    pub fn hibernate(&self) -> Result<()> {
        let _edit = self.lock_edit()?;
        {
            let mut state = self.lock();
            if state.unsaved() {
                return Err(Error::UnsavedChanges);
            }
            if let Some(prev) = state.markdown_upgrade.take() {
                prev.cancel();
            }
            state.pending_upgrade = None;
            state.lists.clear();
            state.mupdf = None;
            // Everything is saved, and the journal goes with the document.
            if let Some(log) = state.log.as_mut() {
                log.remove();
            }
        }
        self.invalidate_layers();
        Ok(())
    }

    /// Page `page`'s display list, if a view recorded one at its current revision.
    pub fn display_list(&self, page: usize) -> Option<Arc<DisplayList>> {
        self.lock().lists.get(page)
    }

    /// Keeps `list`, recorded from page `page` at `revision`, for every view; a list from an older revision is
    /// dropped.
    pub fn keep_display_list(&self, page: usize, revision: u64, list: Arc<DisplayList>) {
        let mut state = self.lock();
        let current = state.layouts + state.revisions.get(&page).copied().unwrap_or(0);
        if revision == current && state.mupdf.is_some() {
            state.lists.insert(page, list);
        }
    }

    /// Page `page`'s revision: it goes up with every change to the page, and with every layout of a reflowable
    /// document.
    pub fn revision(&self, page: usize) -> u64 {
        let state = self.lock();
        state.layouts + state.revisions.get(&page).copied().unwrap_or(0)
    }

    /// Lays a reflowable document out on `reflow`'s pages (R.28) and returns where the text page `keep` started
    /// with is now (see [`ecclesia_mupdf::Document::reflow`]). Every page changes: the display lists go and every
    /// revision goes up, so views draw the pages again. A document with fixed pages is left as it is, and `keep`
    /// comes back unchanged.
    ///
    /// # Errors
    ///
    /// Waking failed, or MuPDF can't lay the document out.
    pub fn reflow(&self, reflow: Reflow, keep: Option<usize>) -> Result<Option<usize>> {
        let style = self.lock().reflow_style.clone();
        self.reflow_with_style(reflow, &style, keep)
    }

    /// Lays a reflowable document out on `reflow`'s pages with `style` (document CSS + optional user CSS/font),
    /// returning where the text page `keep` started with is now. Markdown files stay fixed ISO A4 paper and
    /// re-render when `reflow.font_size` or `style` changes. Other fixed-layout documents are left untouched.
    ///
    /// # Errors
    ///
    /// Waking failed, or MuPDF can't style or lay the document out.
    pub fn reflow_with_style(
        &self,
        reflow: Reflow,
        style: &ReflowStyle,
        keep: Option<usize>,
    ) -> Result<Option<usize>> {
        if !self.is_editable() && crate::markdown_pdf::is_markdown_path(&self.path) {
            let target_size = crate::markdown_pdf::clamp_markdown_font_size(reflow.font_size);
            let (progressive, self_weak) = {
                let mut state = self.lock();
                let current_size = state
                    .reflow
                    .map_or(crate::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT, |r| {
                        crate::markdown_pdf::clamp_markdown_font_size(r.font_size)
                    });
                if (current_size - target_size).abs() < f32::EPSILON && state.reflow_style == *style
                {
                    return Ok(keep);
                }
                if let Some(prev) = state.markdown_upgrade.take() {
                    prev.cancel();
                }
                state.pending_upgrade = None;
                (state.progressive_markdown, state.self_weak.clone())
            };
            let markdown = fs::read_to_string(&self.path)?;
            let (reopened, pending_upgrade, next_upgrade) = if let Some(cached) =
                crate::markdown_pdf::try_cached_markdown_pdf_source(&markdown, target_size, style)
            {
                (cached.open_mupdf()?, None, None)
            } else if progressive
                && self_weak.strong_count() > 0
                && crate::markdown_pdf::should_use_progressive_preview(&markdown)
            {
                let preview = crate::markdown_pdf::render_markdown_preview_with_style(
                    &markdown,
                    target_size,
                    style,
                )?;
                let doc =
                    ecclesia_mupdf::Document::from_bytes(&preview.preview_pdf, "markdown.pdf")?;
                if preview.chunks_count > 1 {
                    let upgrade = MarkdownUpgrade::new();
                    let pending = PendingMarkdownUpgrade {
                        markdown,
                        font_size: target_size,
                        style: style.clone(),
                        chunk0_raw_pdf: preview.chunk0_raw_pdf,
                        upgrade: Arc::clone(&upgrade),
                    };
                    (doc, Some(pending), Some(upgrade))
                } else {
                    (doc, None, None)
                }
            } else {
                let source = crate::markdown_pdf::render_markdown_source_with_style(
                    &markdown,
                    target_size,
                    style,
                )?;
                (source.open_mupdf()?, None, None)
            };
            let pages = reopened.page_count()?;
            let mut reopened = reopened;
            let shared = self.mupdf()?;
            // Preserve strict lock ordering (MuPDF mutex before `self.state`) and drop the
            // swapped-out MuPDF handle outside both locks.
            let (swapped, prev_upgrade) = {
                let mut mupdf = shared.lock().expect("document lock poisoned");
                let mut state = self.lock();
                let active_same = state
                    .mupdf
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &shared));
                if active_same {
                    std::mem::swap(&mut *mupdf, &mut reopened);
                }
                state.reflow = Some(Reflow {
                    font_size: target_size,
                    ..reflow
                });
                state.reflow_style = style.clone();
                let prev = state.markdown_upgrade.take();
                if active_same {
                    state.markdown_upgrade = next_upgrade;
                }
                state.pending_upgrade = None;
                state.all_pages_changed();
                (active_same, prev)
            };
            if let Some(prev) = prev_upgrade {
                prev.cancel();
            }
            drop(reopened);
            if let Some(pending) = pending_upgrade {
                if swapped {
                    spawn_markdown_upgrade(self_weak, pending);
                } else {
                    pending.upgrade.cancel();
                }
            }
            return Ok(keep.map(|page| page.min(pages.saturating_sub(1))));
        }

        {
            let state = self.lock();
            if state.reflow == Some(reflow) && state.reflow_style == *style {
                return Ok(keep);
            }
        }
        let mupdf = self.mupdf()?;
        let mut mupdf = mupdf.lock().expect("document lock poisoned");
        if !mupdf.is_reflowable()? {
            return Ok(keep);
        }
        mupdf.set_reflow_style(style)?;
        let kept = mupdf.reflow(reflow, keep)?;
        let mut state = self.lock();
        state.reflow = Some(reflow);
        state.reflow_style = style.clone();
        state.all_pages_changed();
        Ok(kept)
    }

    /// Page `page` changed: its revision goes up and its display list goes.
    pub fn page_changed(&self, page: usize) {
        self.lock().page_changed(page);
    }

    /// Whether this document is encrypted and still awaiting a password to open.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.lock().locked
    }

    /// Attempts to unlock a password-protected PDF with `password`.
    ///
    /// Returns `Ok(true)` when the password is accepted (or the document is already unlocked) and
    /// `Ok(false)` when `password` is rejected, leaving the document cleanly locked.
    ///
    /// # Errors
    ///
    /// Returns an error if the PDF cannot be reopened from disk or an internal lock is poisoned.
    pub fn unlock(&self, password: &str) -> Result<bool> {
        let _edit = self.lock_edit()?;
        let (locked, id, shared) = {
            let state = self.lock();
            (state.locked, state.id.clone(), state.mupdf.clone())
        };
        if !locked {
            return Ok(true);
        }
        let mut fresh = ecclesia_mupdf::Document::open_pdf(&self.path)?;
        if !fresh.authenticate_password(password) {
            return Ok(false);
        }
        let deferred_recovery = self.log_path.as_deref().and_then(|log| recovery(log, &id));
        // Preserve strict lock ordering (MuPDF mutex before `self.state`) and drop any swapped-out
        // MuPDF handle outside both locks.
        let mut replaced = None;
        match shared {
            Some(shared) => {
                let mut mupdf = lock_mupdf(&shared)?;
                let mut state = self.lock();
                if state
                    .mupdf
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &shared))
                {
                    std::mem::swap(&mut *mupdf, &mut fresh);
                    replaced = Some(fresh);
                } else {
                    state.mupdf = Some(Arc::new(Mutex::new(fresh)));
                }
                Self::finish_unlock(&mut state, password, deferred_recovery);
            }
            None => {
                let mut state = self.lock();
                if let Some(woken) = state.mupdf.clone() {
                    drop(state);
                    let mut mupdf = lock_mupdf(&woken)?;
                    let mut state = self.lock();
                    if state
                        .mupdf
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &woken))
                    {
                        std::mem::swap(&mut *mupdf, &mut fresh);
                        replaced = Some(fresh);
                    } else {
                        state.mupdf = Some(Arc::new(Mutex::new(fresh)));
                    }
                    Self::finish_unlock(&mut state, password, deferred_recovery);
                } else {
                    state.mupdf = Some(Arc::new(Mutex::new(fresh)));
                    Self::finish_unlock(&mut state, password, deferred_recovery);
                }
            }
        }
        drop(replaced);
        self.invalidate_layers();
        Ok(true)
    }

    fn finish_unlock(state: &mut State, password: &str, deferred_recovery: Option<oplog::Read>) {
        state.locked = false;
        state.auth_password = Some(password.to_owned());
        state.recovery = deferred_recovery;
        state.all_pages_changed();
        state.edits += 1;
    }

    /// Whether it can be edited: it is an unlocked PDF.
    #[must_use]
    pub fn is_editable(&self) -> bool {
        self.log_path.is_some() && !self.is_locked()
    }

    /// A number that goes up with every edit applied, undone, redone or recovered, and with every change to which
    /// annotations are hidden: a view of what edits change (the outline, the pages) reads it again when it moves.
    pub fn edits(&self) -> u64 {
        self.lock().edits
    }

    /// The ids of the annotations the views leave out (A.19); empty when they draw them all.
    pub fn hidden_annotations(&self) -> Arc<[String]> {
        Arc::clone(&self.lock().hidden)
    }

    /// Has the views leave out the annotations whose ids are `ids` (none, when empty), and returns whether that
    /// changed anything: then every page is drawn again. The file is not changed.
    pub fn hide_annotations(&self, mut ids: Vec<String>) -> bool {
        ids.sort_unstable();
        ids.dedup();
        let mut state = self.lock();
        if *state.hidden == *ids {
            return false;
        }
        state.hidden = ids.into();
        state.all_pages_changed();
        state.edits += 1;
        true
    }

    /// The link to (`x`, `y`), in page points, on page `page` (counting from zero) at `zoom` (1 is 100 %; `None` keeps
    /// the reader's), as an outline entry takes it (B.1, B.4): `#page=4&zoom=150,72,92`.
    ///
    /// # Errors
    ///
    /// The document doesn't wake, or MuPDF can't make the link.
    pub fn link_uri(&self, page: usize, x: f32, y: f32, zoom: Option<f32>) -> Result<String> {
        let shared = self.mupdf()?;
        let mupdf = shared.lock().expect("document lock poisoned");
        Ok(mupdf.link_uri(page, ecclesia_mupdf::PagePoint { x, y }, zoom)?)
    }

    /// Applies `operation` as one step of undo, logged before it counts. An operation without changes does nothing.
    ///
    /// # Errors
    ///
    /// [`Error::PasswordRequired`] while an encrypted PDF is locked; [`Error::ReadOnly`] for a
    /// document that isn't a PDF; MuPDF couldn't make a change, or the log couldn't be written.
    /// Either way nothing changed.
    pub fn apply(&self, operation: &Operation) -> Result<()> {
        if self.is_locked() {
            return Err(Error::PasswordRequired);
        }
        if !self.is_editable() {
            return Err(Error::ReadOnly);
        }
        if operation.changes.is_empty() {
            return Ok(());
        }
        let _edit = self.lock_edit()?;
        if self.is_locked() {
            return Err(Error::PasswordRequired);
        }
        let shared = self.mupdf()?;
        // Apply to MuPDF under its lock, then release the MuPDF lock immediately before logging
        // so background render workers never block on oplog serialization or dispatch.
        {
            let mut mupdf = lock_mupdf(&shared)?;
            operation.apply(&mut mupdf)?;
        }
        let logged = {
            let mut state = self.lock();
            match state.log.as_mut() {
                Some(log) => match log.operation(operation) {
                    Ok(()) => {
                        // A new log replaced the earlier run's.
                        state.recovery = None;
                        state.pages_changed(&operation.pages());
                        state.edits += 1;
                        Ok(())
                    }
                    Err(err) => Err(Error::from(err)),
                },
                None => Err(Error::ReadOnly),
            }
        };
        if let Err(err) = logged {
            // An edit the log can't recover isn't kept.
            if let Ok(mut mupdf) = lock_mupdf(&shared) {
                let _ = mupdf.undo();
            }
            return Err(err);
        }
        if self.operation_invalidates_layers(operation) {
            self.invalidate_layers();
        }
        Ok(())
    }

    /// Takes back the last operation; `false` when there is none.
    ///
    /// # Errors
    ///
    /// [`Error::PasswordRequired`] while locked; MuPDF couldn't undo it, or the log couldn't be
    /// written (then it stays done).
    pub fn undo(&self) -> Result<bool> {
        self.step(Direction::Back)
    }

    /// Does the last undone operation again; `false` when there is none.
    ///
    /// # Errors
    ///
    /// [`Error::PasswordRequired`] while locked; MuPDF couldn't redo it, or the log couldn't be
    /// written (then it stays undone).
    pub fn redo(&self) -> Result<bool> {
        self.step(Direction::Forward)
    }

    fn step(&self, direction: Direction) -> Result<bool> {
        let _edit = self.lock_edit()?;
        let pages = {
            let state = self.lock();
            if state.locked {
                return Err(Error::PasswordRequired);
            }
            let Some(log) = state.log.as_ref() else {
                return Ok(false);
            };
            let undo = log.history().state();
            match direction {
                Direction::Back if undo.can_undo() => log.history().undo_pages().clone(),
                Direction::Forward if undo.can_redo() => log.history().redo_pages().clone(),
                Direction::Back | Direction::Forward => return Ok(false),
            }
        };
        let shared = self.mupdf()?;
        {
            let mut mupdf = lock_mupdf(&shared)?;
            match direction {
                Direction::Back => mupdf.undo()?,
                Direction::Forward => mupdf.redo()?,
            }
        }
        let logged = {
            let mut state = self.lock();
            let Some(log) = state.log.as_mut() else {
                return Ok(false);
            };
            let res = match direction {
                Direction::Back => log.undo(),
                Direction::Forward => log.redo(),
            };
            match res {
                Ok(()) => {
                    state.pages_changed(&pages);
                    state.edits += 1;
                    Ok(())
                }
                Err(err) => Err(Error::from(err)),
            }
        };
        if let Err(err) = logged {
            if let Ok(mut mupdf) = lock_mupdf(&shared) {
                let _ = match direction {
                    Direction::Back => mupdf.redo(),
                    Direction::Forward => mupdf.undo(),
                };
            }
            return Err(err);
        }
        self.invalidate_layers();
        Ok(true)
    }

    /// Where the document is in its undo history.
    pub fn undo_state(&self) -> UndoState {
        self.lock()
            .log
            .as_ref()
            .map(|log| log.history().state())
            .unwrap_or_default()
    }

    /// Whether it has changes not yet saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.lock().unsaved()
    }

    /// Writes its edits over its file (K.15): beside it first, read back, then moved over it. Undo goes on working
    /// after a save, except when the file had to be rewritten whole (a file MuPDF repaired): then the document is
    /// opened again from the new file and its history starts there.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ExternalConflict`] if another program modified the file on disk since it was opened,
    /// reloaded, or last saved (leaving the disk file and recovery log untouched). Also returns an error if the
    /// file couldn't be written or verified (the old one stays as it was), or the log couldn't record the save.
    pub fn save(&self) -> Result<()> {
        self.save_with_mode(SaveConflictMode::CheckExternal)
    }

    /// Writes its edits over its file like [`Document::save`], overwriting any external on-disk modification and
    /// refreshing the recorded [`DiskVersion`].
    ///
    /// # Errors
    ///
    /// The file couldn't be written or verified (the old one stays as it was), or the log couldn't record the
    /// save.
    pub fn save_force(&self) -> Result<()> {
        self.save_with_mode(SaveConflictMode::ForceOverwrite)
    }

    fn save_with_mode(&self, mode: SaveConflictMode) -> Result<()> {
        let _edit = self.lock_edit()?;
        let (shared, disk_version, auth_password) = {
            let state = self.lock();
            if state.locked {
                return Err(Error::PasswordRequired);
            }
            let Some(shared) = state.mupdf.clone() else {
                return Ok(()); // Hibernating: nothing is unsaved.
            };
            if !state.unsaved() {
                return Ok(());
            }
            (
                shared,
                state.disk_version.clone(),
                state.auth_password.clone(),
            )
        };
        if mode == SaveConflictMode::CheckExternal
            && let Some(ref ver) = disk_version
            && !ver.is_unchanged_on_disk(&self.path)?
        {
            return Err(Error::ExternalConflict(self.path.clone()));
        }
        // Flush any queued oplog records before modifying the PDF on disk (outside the MuPDF lock).
        {
            let state = self.lock();
            if let Some(log) = state.log.as_ref() {
                log.flush()?;
            }
        }
        let save = {
            let mut mupdf = lock_mupdf(&shared)?;
            let save = crate::save::replace(&mut mupdf, &self.path)?;
            if matches!(save, Save::Rewritten) {
                // The log's operations apply to bytes the new file no longer starts with: reopen it.
                let mut reopened = ecclesia_mupdf::Document::open_pdf(&self.path)?;
                if reopened.needs_password()
                    && !auth_password
                        .as_deref()
                        .is_some_and(|pw| reopened.authenticate_password(pw))
                {
                    return Err(Error::PasswordRequired);
                }
                *mupdf = reopened;
            }
            save
        };
        let id = FileId::of(&self.path)?;
        let fresh_disk_version = DiskVersion::of(&self.path).ok();
        {
            let mut state = self.lock();
            state.id = id.clone();
            state.disk_version = fresh_disk_version;
            match save {
                Save::Incremental => {
                    if let Some(log) = state.log.as_mut() {
                        log.saved(id.fingerprint())?;
                        log.flush()?;
                    }
                }
                Save::Rewritten => {
                    if let Some(log) = state.log.as_mut() {
                        log.restart(id.fingerprint());
                    }
                    state.all_pages_changed();
                    state.edits += 1;
                }
            }
        }
        self.invalidate_layers();
        Ok(())
    }

    /// Whether an earlier run left edits to this file that it never saved.
    pub fn is_recoverable(&self) -> bool {
        self.lock().recovery.is_some()
    }

    /// Brings back the edits an earlier run never saved, with their undo history: its log replayed over the file as
    /// the log started. They are unsaved until the next save. Returns the names of the edits the saved file doesn't
    /// have, in the order they were made (A.15's "Recovered changes" bar lists them).
    ///
    /// # Errors
    ///
    /// The file as the log started can't be had back, or the log doesn't replay; the document stays as it was.
    pub fn recover(&self) -> Result<Vec<String>> {
        let _edit = self.lock_edit()?;
        if self.is_locked() {
            return Err(Error::PasswordRequired);
        }
        let (Some(log_path), shared) = (self.log_path.clone(), self.mupdf()?) else {
            return Ok(Vec::new());
        };
        let restored = {
            let mut mupdf = lock_mupdf(&shared)?;
            let mut state = self.lock();
            if state.locked {
                return Err(Error::PasswordRequired);
            }
            let Some(read) = state.recovery.take() else {
                return Ok(Vec::new());
            };
            let mut document =
                replay(&self.path, &log_path, &read, state.auth_password.as_deref())?;
            std::mem::swap(&mut *mupdf, &mut document);
            state.log = Some(Log::resume(log_path, &read)?);
            state.all_pages_changed();
            state.edits += 1;
            read.restored()
        };
        self.invalidate_layers();
        Ok(restored)
    }

    /// Drops every unsaved edit (A.15's Discard): the document is its file as last saved again, its undo history
    /// starts again and its log goes.
    ///
    /// # Errors
    ///
    /// [`Error::PasswordRequired`] while locked, or MuPDF can't open the file again; the document
    /// stays as it was.
    pub fn revert(&self) -> Result<()> {
        if self.is_locked() {
            return Err(Error::PasswordRequired);
        }
        if !self.is_editable() {
            return Ok(());
        }
        let _edit = self.lock_edit()?;
        let (locked, auth_password) = {
            let state = self.lock();
            (state.locked, state.auth_password.clone())
        };
        if locked {
            return Err(Error::PasswordRequired);
        }
        let mut reopened = ecclesia_mupdf::Document::open_pdf(&self.path)?;
        if reopened.needs_password()
            && !auth_password
                .as_deref()
                .is_some_and(|pw| reopened.authenticate_password(pw))
        {
            let mut state = self.lock();
            state.locked = true;
            state.auth_password = None;
            return Err(Error::PasswordRequired);
        }
        let shared = self.mupdf()?;
        {
            let mut mupdf = lock_mupdf(&shared)?;
            let mut state = self.lock();
            if state.locked {
                return Err(Error::PasswordRequired);
            }
            std::mem::swap(&mut *mupdf, &mut reopened);
            let base = state.id.fingerprint();
            state.disk_version = DiskVersion::of(&self.path).ok();
            if let Some(log) = state.log.as_mut() {
                log.restart(base);
            }
            state.recovery = None;
            state.all_pages_changed();
            state.edits += 1;
        }
        drop(reopened);
        self.invalidate_layers();
        Ok(())
    }

    /// Forgets the edits an earlier run never saved: the file stays as it is.
    pub fn discard_recovery(&self) {
        let mut state = self.lock();
        if state.recovery.take().is_some()
            && let Some(log_path) = &self.log_path
            && let Err(err) = fs::remove_file(log_path)
        {
            log::warn!("oplog: can't remove {}: {err}", log_path.display());
        }
    }

    /// Reloads the document in place from its path on disk, replacing the underlying MuPDF handle
    /// when awake and bumping every page revision so open views redraw while keeping the shared
    /// [`Document`] handle alive.
    ///
    /// Works for both PDFs and non-PDFs (such as EPUB and XPS), preserving any active reflow
    /// layout. If the document is currently hibernating, it remains hibernated so waking opens the
    /// updated file on demand.
    ///
    /// # Errors
    ///
    /// Returns an error if the file on disk cannot be read or MuPDF cannot open the updated file;
    /// in that case the currently loaded document is left untouched.
    pub fn reload_from_disk(&self) -> Result<()> {
        let _edit = self.lock_edit()?;
        let new_id = FileId::of(&self.path)?;
        let new_disk_version = DiskVersion::of(&self.path).ok();
        let pdf = is_pdf_file(&self.path)?;
        let (reflow, reflow_style, auth_password) = {
            let state = self.lock();
            (
                state.reflow,
                state.reflow_style.clone(),
                state.auth_password.clone(),
            )
        };
        let mut reopened =
            open_mupdf_with_style(&self.path, pdf, reflow.map(|r| r.font_size), &reflow_style)?;
        let auth = if reopened.needs_password() {
            if auth_password
                .as_deref()
                .is_some_and(|pw| reopened.authenticate_password(pw))
            {
                ReloadAuth::UnlockedWithStoredPassword
            } else {
                ReloadAuth::Locked
            }
        } else {
            ReloadAuth::UnlockedNoPassword
        };
        if auth != ReloadAuth::Locked
            && let Some(reflow) = reflow
            && reopened.is_reflowable()?
        {
            reopened.set_reflow_style(&reflow_style)?;
            reopened.reflow(reflow, None)?;
        }

        // Preserve strict lock ordering (MuPDF mutex before `self.state`) and drop any swapped-out
        // MuPDF handle outside both locks.
        let shared = self.lock().mupdf.clone();
        match shared {
            Some(shared) => {
                let mut mupdf = lock_mupdf(&shared)?;
                let mut state = self.lock();
                if state
                    .mupdf
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &shared))
                {
                    std::mem::swap(&mut *mupdf, &mut reopened);
                }
                Self::finish_reload(&mut state, new_id, new_disk_version, auth);
            }
            None => {
                let mut state = self.lock();
                if let Some(woken) = state.mupdf.clone() {
                    drop(state);
                    let mut mupdf = lock_mupdf(&woken)?;
                    let mut state = self.lock();
                    if state
                        .mupdf
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &woken))
                    {
                        std::mem::swap(&mut *mupdf, &mut reopened);
                    }
                    Self::finish_reload(&mut state, new_id, new_disk_version, auth);
                } else {
                    Self::finish_reload(&mut state, new_id, new_disk_version, auth);
                }
            }
        }
        drop(reopened);
        self.invalidate_layers();
        Ok(())
    }

    /// Applies the metadata, log, lock state, and cache invalidation shared by awake and
    /// hibernating reloads.
    fn finish_reload(
        state: &mut State,
        new_id: FileId,
        new_disk_version: Option<DiskVersion>,
        auth: ReloadAuth,
    ) {
        if let Some(prev) = state.markdown_upgrade.take() {
            prev.cancel();
        }
        state.pending_upgrade = None;
        match auth {
            ReloadAuth::UnlockedNoPassword => {
                state.locked = false;
                state.auth_password = None;
            }
            ReloadAuth::UnlockedWithStoredPassword => {
                state.locked = false;
            }
            ReloadAuth::Locked => {
                state.locked = true;
                state.auth_password = None;
            }
        }
        let fingerprint = new_id.fingerprint();
        state.id = new_id;
        state.disk_version = new_disk_version;
        if let Some(log) = state.log.as_mut() {
            log.restart(fingerprint);
        }
        state.recovery = None;
        state.lists.clear();
        state.all_pages_changed();
        state.edits += 1;
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        if let Ok(state) = self.state.get_mut() {
            if let Some(upgrade) = state.markdown_upgrade.take() {
                upgrade.cancel();
            }
            // A log with nothing unsaved has nothing to recover.
            if !state.unsaved()
                && let Some(log) = state.log.as_mut()
            {
                log.remove();
            }
        }
    }
}

/// Locks a shared MuPDF document, turning a poisoned mutex into an I/O error.
fn lock_mupdf(shared: &SharedMupdf) -> Result<MutexGuard<'_, ecclesia_mupdf::Document>> {
    shared
        .lock()
        .map_err(|_| Error::Io(io::Error::other("document lock poisoned")))
}

/// Which way [`Document::step`] goes through the history.
#[derive(Debug, Clone, Copy)]
enum Direction {
    Back,
    Forward,
}

/// Whether [`Document::save_with_mode`] checks for external disk modifications before writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveConflictMode {
    /// Abort with [`Error::ExternalConflict`] if another program modified the file on disk.
    CheckExternal,
    /// Overwrite the file on disk even if another program modified it.
    ForceOverwrite,
}

/// Authentication outcome after reopening a document from disk in [`Document::reload_from_disk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReloadAuth {
    /// The reloaded file does not require a password.
    UnlockedNoPassword,
    /// The reloaded file is encrypted and authenticated with the stored in-memory password.
    UnlockedWithStoredPassword,
    /// The reloaded file is encrypted and did not authenticate with any stored password.
    Locked,
}

/// Whether the file at `path` is a PDF, by its first bytes.
fn is_pdf_file(path: &Path) -> io::Result<bool> {
    let mut head = Vec::with_capacity(1024);
    File::open(path)?.take(1024).read_to_end(&mut head)?;
    Ok(crate::formats::is_pdf(&head))
}

/// Runs the Stage-2 parallel chunked Markdown compilation on a dedicated background thread and
/// swaps milestone / final PDFs into `doc_weak` without keeping the document alive after close.
fn spawn_markdown_upgrade(doc_weak: Weak<Document>, pending: PendingMarkdownUpgrade) {
    struct FinishOnExit(Option<Arc<MarkdownUpgrade>>);

    impl Drop for FinishOnExit {
        fn drop(&mut self) {
            if let Some(upgrade) = self.0.take() {
                upgrade.finish_without_bump();
            }
        }
    }

    fn apply_pdf(
        doc_weak: &Weak<Document>,
        upgrade: &Arc<MarkdownUpgrade>,
        font_size: f32,
        style: &ReflowStyle,
        pdf_source: crate::markdown_pdf::CachedMarkdownPdf,
        is_final: bool,
    ) -> bool {
        if upgrade.cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(doc) = doc_weak.upgrade() else {
            upgrade.cancel();
            return false;
        };
        let Ok(mut reopened) = pdf_source.open_mupdf() else {
            return false;
        };
        drop(pdf_source);
        let Some(shared) = doc.lock().mupdf.clone() else {
            return false;
        };
        // Preserve strict lock ordering (MuPDF mutex before `doc.state`) and re-validate under
        // both locks so a cancelled upgrade can never overwrite a concurrent reflow or reload.
        {
            let mut mupdf = shared.lock().expect("document lock poisoned");
            let mut state = doc.lock();
            let active_same = !upgrade.cancel.load(Ordering::Acquire)
                && state
                    .markdown_upgrade
                    .as_ref()
                    .is_some_and(|u| Arc::ptr_eq(u, upgrade))
                && state
                    .mupdf
                    .as_ref()
                    .is_some_and(|cur| Arc::ptr_eq(cur, &shared));
            let current_size = state
                .reflow
                .map_or(crate::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT, |r| {
                    crate::markdown_pdf::clamp_markdown_font_size(r.font_size)
                });
            if !active_same
                || (current_size - font_size).abs() >= f32::EPSILON
                || state.reflow_style != *style
            {
                return false;
            }
            std::mem::swap(&mut *mupdf, &mut reopened);
            state.all_pages_changed();
        }
        // Drop the replaced MuPDF handle outside both locks.
        drop(reopened);
        upgrade.bump(is_final);
        true
    }

    let PendingMarkdownUpgrade {
        markdown,
        font_size,
        style,
        chunk0_raw_pdf,
        upgrade,
    } = pending;
    let upgrade_for_err = Arc::clone(&upgrade);
    let spawned = std::thread::Builder::new()
        .name("markdown-upgrade".to_owned())
        .spawn(move || {
            let mut finish_guard = FinishOnExit(Some(Arc::clone(&upgrade)));
            let result = crate::markdown_pdf::render_markdown_full_progressive_source_with_style(
                &markdown,
                font_size,
                &style,
                Some(chunk0_raw_pdf),
                &upgrade.cancel,
                |milestone_pdf| {
                    let _ = apply_pdf(&doc_weak, &upgrade, font_size, &style, milestone_pdf, false);
                },
            );
            match result {
                Ok(Some(full_pdf)) => {
                    if apply_pdf(&doc_weak, &upgrade, font_size, &style, full_pdf, true) {
                        // `apply_pdf` already bumped generation with `done = true`.
                        finish_guard.0 = None;
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    log::warn!("markdown background upgrade failed: {err}");
                }
            }
            // `finish_guard` drops here on normal exit, cancellation, error, or panic unwind.
        });
    if let Err(err) = spawned {
        log::warn!("cannot spawn markdown-upgrade thread: {err}");
        upgrade_for_err.finish_without_bump();
    }
}

/// Opens the file at `path`, applying `font_size` and `style` when rendering Markdown to A4 PDF.
fn open_mupdf_with_style(
    path: &Path,
    pdf: bool,
    font_size: Option<f32>,
    style: &ReflowStyle,
) -> Result<ecclesia_mupdf::Document> {
    if pdf {
        Ok(ecclesia_mupdf::Document::open_pdf(path)?)
    } else if crate::markdown_pdf::is_markdown_path(path) {
        let markdown = fs::read_to_string(path)?;
        let size = font_size.unwrap_or(crate::markdown_pdf::DEFAULT_MARKDOWN_FONT_SIZE_PT);
        let source =
            crate::markdown_pdf::render_markdown_source_with_style(&markdown, size, style)?;
        Ok(source.open_mupdf()?)
    } else {
        Ok(ecclesia_mupdf::Document::open(path)?)
    }
}

/// The unsaved edits the log at `log` holds for the file `id`. A log with nothing unsaved is removed; a log of
/// another version of the file is left, and can't be replayed.
fn recovery(log: &Path, id: &FileId) -> Option<oplog::Read> {
    match oplog::read(log) {
        Ok(Some(read)) if read.history.unsaved() && read.last == id.fingerprint() => Some(read),
        Ok(Some(read)) if read.history.unsaved() => {
            // shortcut: edits to a file changed since are dropped; K.15 step 5 offers "keep both" for this.
            log::warn!(
                "oplog: {} changed since its unsaved edits were logged; they can't be replayed",
                id.path().display()
            );
            None
        }
        Ok(_) => {
            let _ = fs::remove_file(log);
            None
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            log::warn!("oplog: can't read {}: {err}", log.display());
            None
        }
    }
}

/// The document `read` describes: the file at `path` as the log started (its first bytes: every save since was
/// incremental), with every logged operation, undo and redo replayed.
fn replay(
    path: &Path,
    log_path: &Path,
    read: &oplog::Read,
    auth_password: Option<&str>,
) -> Result<ecclesia_mupdf::Document> {
    let base = log_path.with_extension("base.pdf");
    let copied = io::copy(
        &mut File::open(path)?.take(read.base.size),
        &mut File::create(&base)?,
    );
    let document = copied.map_err(Error::from).and_then(|copied| {
        if copied != read.base.size || !FileId::of(&base)?.same_bytes(read.base) {
            return Err(Error::Unverified);
        }
        let mut document = ecclesia_mupdf::Document::open_pdf(&base)?;
        if document.needs_password()
            && !auth_password.is_some_and(|pw| document.authenticate_password(pw))
        {
            return Err(Error::PasswordRequired);
        }
        for record in &read.records {
            match record {
                Record::Operation { operation, .. } => operation.apply(&mut document)?,
                Record::Undo => document.undo()?,
                Record::Redo => document.redo()?,
                Record::Start { .. } | Record::Saved { .. } => {}
            }
        }
        Ok(document)
    });
    // The document goes on reading the copy it opened (its handle allows deleting it).
    let _ = fs::remove_file(&base);
    document
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::{PagePoint, PageRect};

    use super::*;
    use crate::edit::Change;

    fn corpus(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus")
            .join(name)
    }

    /// A copy of a corpus file and a log folder of their own, removed when the test ends.
    struct Scratch {
        dir: PathBuf,
        file: PathBuf,
        logs: PathBuf,
    }

    impl Scratch {
        fn new(test: &str, from: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ecclesia-core-doc-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("scratch folder");
            let file = dir.join(from);
            fs::copy(corpus(from), &file).expect("copy");
            let logs = dir.join("logs");
            Self { dir, file, logs }
        }

        fn open(&self) -> Document {
            Document::open_as(FileId::of(&self.file).expect("id"), &self.file, &self.logs)
                .expect("open")
        }

        fn logs(&self) -> usize {
            fs::read_dir(&self.logs).map_or(0, Iterator::count)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn page_count(document: &Document) -> usize {
        let mupdf = document.mupdf().expect("awake");
        let mupdf = mupdf.lock().expect("lock");
        mupdf.page_count().expect("count")
    }

    fn titles(document: &Document) -> Vec<String> {
        let mupdf = document.mupdf().expect("awake");
        let mupdf = mupdf.lock().expect("lock");
        let outline = mupdf.outline().expect("outline");
        outline.into_iter().map(|item| item.title).collect()
    }

    fn add(document: &Document, title: &str, at: usize) -> Operation {
        let uri = document
            .mupdf()
            .expect("awake")
            .lock()
            .expect("lock")
            .link_uri(1, PagePoint { x: 0.0, y: 0.0 }, None)
            .expect("uri");
        Operation::new(
            "Add outline entry",
            vec![Change::InsertOutlineEntry {
                at: vec![at],
                title: title.into(),
                uri,
            }],
        )
    }

    #[test]
    fn hiding_annotations_redraws_once_and_leaves_the_file() {
        let scratch = Scratch::new("hide", "base14-outline-annot.pdf");
        let document = scratch.open();
        let (edits, revision) = (document.edits(), document.revision(0));
        assert!(document.hide_annotations(vec!["b".into(), "a".into(), "a".into()]));
        assert_eq!(&*document.hidden_annotations(), ["a", "b"]);
        assert_ne!(document.revision(0), revision, "pages are drawn again");
        assert_eq!(document.edits(), edits + 1);
        assert!(
            !document.hide_annotations(vec!["a".into(), "b".into()]),
            "no change"
        );
        assert!(!document.has_unsaved_changes(), "the file is not changed");
        assert!(document.hide_annotations(Vec::new()));
        assert!(document.hidden_annotations().is_empty());
    }

    #[test]
    fn hibernates_only_without_unsaved_changes() {
        let scratch = Scratch::new("hibernate", "base14-outline-annot.pdf");
        let document = scratch.open();
        let pages = page_count(&document);

        document.apply(&add(&document, "New", 0)).expect("apply");
        assert!(matches!(document.hibernate(), Err(Error::UnsavedChanges)));
        assert!(!document.is_hibernating(), "unsaved changes keep it open");

        document.save().expect("save");
        document.hibernate().expect("hibernate");
        assert!(document.is_hibernating());
        assert_eq!(page_count(&document), pages, "a view wakes it");
        assert!(!document.is_hibernating());
        assert_eq!(titles(&document), ["New", "Page one", "Page two"]);
        assert!(
            !document.undo_state().can_undo(),
            "the history starts again"
        );
    }

    #[test]
    fn a_changed_page_drops_its_list_and_refuses_stale_ones() {
        let document = Document::open(&corpus("zlib-manual.pdf")).expect("open");
        let mupdf = document.mupdf().expect("awake");
        let list = Arc::new(
            mupdf
                .lock()
                .expect("lock")
                .load_page(0)
                .expect("page")
                .display_list(None)
                .expect("list"),
        );
        document.keep_display_list(0, 0, Arc::clone(&list));
        assert!(document.display_list(0).is_some());

        document.page_changed(0);
        assert!(document.display_list(0).is_none());
        assert_eq!(document.revision(0), 1);
        document.keep_display_list(0, 0, Arc::clone(&list));
        assert!(
            document.display_list(0).is_none(),
            "recorded before the change"
        );
        document.keep_display_list(0, 1, list);
        assert!(document.display_list(0).is_some());
    }

    #[test]
    fn an_annotation_edit_changes_its_page_and_its_marks() {
        use crate::annot::{self, Annotation, Boxed, Shape, Style};

        let scratch = Scratch::new("marks", "base14-outline-annot.pdf");
        let document = scratch.open();
        let marks = |page| {
            let mupdf = document.mupdf().expect("awake");
            let mupdf = mupdf.lock().expect("lock");
            annot::page_marks(&mupdf, page).expect("marks")
        };
        let before = marks(1);
        let rect = PageRect {
            x0: 10.0,
            y0: 20.0,
            x1: 30.0,
            y1: 40.0,
        };
        let note = Annotation::new(1, Shape::Boxed(Boxed::Note, rect), Style::default(), "Ada");
        let create = Operation::new("Add note", vec![Change::CreateAnnotation(note)]);
        assert_eq!(create.pages(), Pages::These(vec![1]));

        document.apply(&create).expect("apply");
        assert_eq!((document.revision(0), document.revision(1)), (0, 1));
        assert_eq!(marks(1).len(), before.len() + 1, "the new note is marked");
        assert!(document.undo().expect("undo"));
        assert_eq!(document.revision(1), 2, "undo draws it again");
        assert_eq!(marks(1), before);
        assert!(document.redo().expect("redo"));
        assert_eq!(document.revision(1), 3, "and so does redo");
        assert_eq!(document.revision(0), 0, "the other page is untouched");
    }

    #[test]
    fn edits_are_logged_undone_and_saved_over_the_file() {
        let scratch = Scratch::new("save", "base14-outline-annot.pdf");
        let document = scratch.open();
        assert!(document.is_editable());
        assert!(!document.has_unsaved_changes());
        assert_eq!(scratch.logs(), 0, "nothing is written until an edit");

        document.apply(&add(&document, "Added", 2)).expect("apply");
        assert!(document.has_unsaved_changes());
        assert_eq!(document.edits(), 1);
        assert_eq!(scratch.logs(), 1);
        let before = document.id();
        document.save().expect("save");
        assert!(!document.has_unsaved_changes());
        assert_ne!(document.id(), before, "a saved file is a new version");
        let reopened = Document::open(&scratch.file).expect("reopen");
        assert_eq!(titles(&reopened), ["Page one", "Page two", "Added"]);

        // Undo goes on across the save; the saved state is reached again by redo.
        assert!(document.undo().expect("undo"));
        assert!(document.has_unsaved_changes());
        assert_eq!(titles(&document), ["Page one", "Page two"]);
        assert!(document.redo().expect("redo"));
        assert!(!document.has_unsaved_changes());
        assert!(!document.redo().expect("redo"), "nothing more to redo");

        drop(document);
        assert_eq!(scratch.logs(), 0, "a saved document leaves no log");
    }

    #[test]
    fn a_failed_edit_changes_nothing_and_is_not_logged() {
        let scratch = Scratch::new("failed", "base14-outline-annot.pdf");
        let document = scratch.open();
        let delete = Operation::new("Delete", vec![Change::DeleteOutlineEntry { at: vec![9] }]);
        assert!(document.apply(&delete).is_err());
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.edits(), 0);
        assert_eq!(scratch.logs(), 0);
        document
            .apply(&Operation::new("Nothing", Vec::new()))
            .expect("nothing to do");
        assert!(!document.undo_state().can_undo(), "and no step to undo");
    }

    #[test]
    fn unsaved_edits_come_back_after_a_crash() {
        let scratch = Scratch::new("recover", "base14-outline-annot.pdf");
        {
            let document = scratch.open();
            document.apply(&add(&document, "Saved", 0)).expect("apply");
            document.save().expect("save");
            document.apply(&add(&document, "Kept", 0)).expect("apply");
            document.apply(&add(&document, "Undone", 0)).expect("apply");
            assert!(document.undo().expect("undo"));
            // The process dies: nothing more is written.
        }
        let document = scratch.open();
        assert!(document.is_recoverable());
        assert_eq!(titles(&document), ["Saved", "Page one", "Page two"]);
        assert_eq!(
            document.recover().expect("recover"),
            ["Add outline entry"],
            "the edit the saved file lacks; the undone one isn't listed"
        );
        assert!(!document.is_recoverable());
        assert!(document.has_unsaved_changes());
        assert_eq!(titles(&document), ["Kept", "Saved", "Page one", "Page two"]);
        assert_eq!(
            document.undo_state(),
            UndoState {
                position: 2,
                steps: 3
            },
            "the history comes back too"
        );
        assert!(document.redo().expect("redo"));
        assert_eq!(titles(&document)[0], "Undone");
        document.save().expect("save");
        drop(document);

        let document = scratch.open();
        assert!(!document.is_recoverable(), "all of it was saved");
        assert_eq!(titles(&document).len(), 5);
    }

    #[test]
    fn ten_annotations_drawn_before_a_crash_all_come_back() {
        use crate::annot::{Annotation, Boxed, Shape, Style, page_annotations};

        let scratch = Scratch::new("ten", "base14-outline-annot.pdf");
        let count = |document: &Document| {
            let mupdf = document.mupdf().expect("awake");
            let mupdf = mupdf.lock().expect("lock");
            page_annotations(&mupdf, 0).expect("annotations").len()
        };
        let before = count(&scratch.open());
        {
            let document = scratch.open();
            for n in 0..10u8 {
                let at = 20.0 + f32::from(n) * 30.0;
                let note = Annotation::new(
                    0,
                    Shape::Boxed(
                        Boxed::Note,
                        PageRect {
                            x0: at,
                            y0: 40.0,
                            x1: at + 20.0,
                            y1: 60.0,
                        },
                    ),
                    Style::default(),
                    "Ada",
                );
                let operation = Operation::new("Sticky note", vec![Change::CreateAnnotation(note)]);
                document.apply(&operation).expect("apply");
            }
            // The app is killed: nothing is saved.
        }
        let document = scratch.open();
        assert_eq!(count(&document), before, "the file has none of them");
        let restored = document.recover().expect("recover");
        assert_eq!(restored.len(), 10);
        assert_eq!(count(&document), before + 10, "all ten come back");

        document.revert().expect("revert");
        assert_eq!(count(&document), before, "discarded, the file is as it was");
        assert!(!document.has_unsaved_changes());
        assert!(!document.undo_state().can_undo());
        drop(document);
        assert_eq!(scratch.logs(), 0, "and no log is left");
    }

    #[test]
    fn discarded_edits_are_gone() {
        let scratch = Scratch::new("discard", "base14-outline-annot.pdf");
        {
            let document = scratch.open();
            document.apply(&add(&document, "Lost", 0)).expect("apply");
        }
        let document = scratch.open();
        assert!(document.is_recoverable());
        document.discard_recovery();
        assert!(!document.is_recoverable());
        assert_eq!(scratch.logs(), 0);
        assert_eq!(titles(&document), ["Page one", "Page two"]);
    }

    #[test]
    fn only_a_pdf_is_edited() {
        let document = Document::open(&corpus("formats.epub")).expect("open");
        assert!(!document.is_editable());
        let delete = Operation::new("Delete", vec![Change::DeleteOutlineEntry { at: vec![0] }]);
        assert!(matches!(document.apply(&delete), Err(Error::ReadOnly)));
        assert!(!document.undo().expect("undo"));
        document.save().expect("nothing to save");
    }

    #[test]
    fn a_reflow_changes_every_page_and_survives_hibernating() {
        let document = Document::open(&corpus("formats.epub")).expect("open");
        let small = Reflow {
            width: 420.0,
            height: 595.0,
            font_size: 9.0,
        };
        document.reflow(small, None).expect("reflow");
        let pages = page_count(&document);
        let list = Arc::new(
            document
                .mupdf()
                .expect("awake")
                .lock()
                .expect("lock")
                .load_page(1)
                .expect("page")
                .display_list(None)
                .expect("list"),
        );
        let revision = document.revision(1);
        document.keep_display_list(1, revision, Arc::clone(&list));
        assert!(document.display_list(1).is_some());

        let large = Reflow {
            font_size: 18.0,
            ..small
        };
        let kept = document.reflow(large, Some(1)).expect("reflow");
        assert!(kept.is_some_and(|page| page >= 1));
        assert!(document.display_list(1).is_none(), "the old list is gone");
        assert!(document.revision(1) > revision);
        document.keep_display_list(1, revision, list);
        assert!(
            document.display_list(1).is_none(),
            "laid out before the reflow"
        );
        assert!(!document.has_unsaved_changes(), "a layout is no edit");

        let reflowed = page_count(&document);
        assert!(reflowed > pages);
        document.hibernate().expect("hibernate");
        assert_eq!(
            page_count(&document),
            reflowed,
            "laid out the same way on waking"
        );

        // Fixed pages: nothing changes.
        let pdf = Document::open(&corpus("zlib-manual.pdf")).expect("open");
        assert_eq!(pdf.reflow(small, Some(1)).expect("reflow"), Some(1));
        assert_eq!(pdf.revision(1), 0);
    }

    #[test]
    fn opening_markdown_file_renders_fixed_a4_pdf_with_footers_and_live_font_changes() {
        use std::fmt::Write as _;

        use ecclesia_mupdf::{A4_HEIGHT_PT, A4_WIDTH_PT, PageBox, build_reflow_css};

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let dir = TempDir(
            std::env::temp_dir().join(format!("ecclesia-core-md-a4-{}", std::process::id())),
        );
        let _ = fs::remove_dir_all(&dir.0);
        fs::create_dir_all(&dir.0).expect("temp dir");
        let md_path = dir.0.join("notes.md");

        let mut md = String::from("# Architecture Overview\n\n");
        for idx in 1..=55 {
            let _ = writeln!(
                md,
                "## Section {idx}\n\nParagraph {idx} exercises real disk `.md` rendering to fixed ISO A4 PDF pages with centered 1/N footers.\n"
            );
        }
        fs::write(&md_path, &md).expect("write markdown");

        let document = Document::open(&md_path).expect("open markdown");
        assert!(!document.is_editable(), "markdown source is read-only");

        let initial_pages = {
            let shared = document.mupdf().expect("awake");
            let mupdf = shared.lock().expect("lock");
            assert!(
                !mupdf.is_reflowable().expect("is_reflowable"),
                "rendered Markdown PDF must be fixed-layout (not a skinny reflow strip)"
            );
            let total = mupdf.page_count().expect("page count");
            assert!(total >= 2, "expected multi-page A4 document, got {total}");

            for p in 0..total {
                let rect = mupdf.page_box(p, PageBox::Crop).expect("page_box");
                let w = rect.x1 - rect.x0;
                let h = rect.y1 - rect.y0;
                assert!(
                    (w - A4_WIDTH_PT).abs() < 0.5 && (h - A4_HEIGHT_PT).abs() < 0.5,
                    "page {p} must be A4 ({A4_WIDTH_PT}x{A4_HEIGHT_PT}), got {w}x{h}"
                );
            }

            let first_text = mupdf
                .load_page(0)
                .expect("first page")
                .text(None)
                .expect("stext")
                .text()
                .expect("text");
            let last_text = mupdf
                .load_page(total - 1)
                .expect("last page")
                .text(None)
                .expect("stext")
                .text()
                .expect("text");
            assert!(
                first_text.contains(&format!("1/{total}")),
                "first page must have 1/{total} footer: {first_text:?}"
            );
            assert!(
                last_text.contains(&format!("{total}/{total}")),
                "last page must have {total}/{total} footer: {last_text:?}"
            );
            total
        };

        // Window resize alone (same default 12pt font and default style) must not re-render.
        let resized = Reflow {
            width: 300.0,
            height: 400.0,
            font_size: 12.0,
        };
        assert_eq!(
            document
                .reflow_with_style(resized, &ReflowStyle::default(), Some(1))
                .expect("noop resize"),
            Some(1)
        );
        assert_eq!(document.revision(0), 0);

        // Changing font size and font family re-renders the A4 Markdown PDF and bumps revisions.
        let large_reflow = Reflow {
            width: 300.0,
            height: 400.0,
            font_size: 18.0,
        };
        let custom_style = ReflowStyle {
            use_document_css: true,
            user_css: build_reflow_css(Some("Georgia"), None),
            ..ReflowStyle::default()
        };
        let kept = document
            .reflow_with_style(large_reflow, &custom_style, Some(999))
            .expect("apply 18pt font + Georgia");
        let large_pages = page_count(&document);
        assert!(
            large_pages > initial_pages,
            "18pt ({large_pages} pages) should exceed 12pt ({initial_pages} pages)"
        );
        assert_eq!(kept, Some(large_pages - 1), "keep index should clamp");
        assert!(document.revision(0) > 0, "pages must redraw");

        // Survives hibernation + wake and reload_from_disk with the custom font size/style intact.
        document.hibernate().expect("hibernate");
        assert_eq!(
            page_count(&document),
            large_pages,
            "waking from hibernation keeps the configured Markdown font size/style"
        );
        document.reload_from_disk().expect("reload");
        assert_eq!(
            page_count(&document),
            large_pages,
            "reloading from disk keeps the configured Markdown font size/style"
        );
    }

    #[test]
    fn markdown_upgrade_needs_sync_catches_completed_upgrade_before_watcher_attaches() {
        let upgrade = MarkdownUpgrade::new();
        assert!(upgrade.is_running());
        assert!(upgrade.needs_sync(0));

        // Simulate Stage-2 finishing completely before the UI watcher attaches (`seen_gen = 0`).
        upgrade.bump(true);
        assert!(
            !upgrade.is_running(),
            "finished upgrade is no longer running"
        );
        assert!(
            upgrade.needs_sync(0),
            "canvas at gen 0 must still sync the completed gen 1 upgrade"
        );
        assert_eq!(
            upgrade.wait_step(0),
            Some(MarkdownUpgradeStep {
                generation: 1,
                done: true,
            })
        );
        assert!(
            !upgrade.needs_sync(1),
            "canvas already at gen 1 needs no further sync"
        );
        upgrade.cancel();
        assert!(
            !upgrade.needs_sync(0),
            "cancelled upgrade never asks a canvas to sync"
        );
        assert_eq!(upgrade.wait_step(0), None);
    }

    #[test]
    fn markdown_upgrade_waiter_unblocks_when_document_drops() {
        let document = Arc::new(Document::open(&corpus("zlib-manual.pdf")).expect("open"));
        let upgrade = MarkdownUpgrade::new();
        {
            let mut state = document.lock();
            state.markdown_upgrade = Some(Arc::clone(&upgrade));
        }
        let waiter = document
            .markdown_upgrade_waiter()
            .expect("upgrade waiter attached");
        let handle = std::thread::spawn(move || waiter.wait_step(0));
        // Dropping the only strong `Arc<Document>` cancels the upgrade and unblocks the waiter.
        drop(document);
        assert_eq!(handle.join().expect("waiter thread"), None);
        assert!(!upgrade.is_running());
    }

    #[test]
    fn save_detects_external_conflict_and_save_force_overwrites() {
        let scratch = Scratch::new("external-conflict", "base14-outline-annot.pdf");
        let document = scratch.open();

        document
            .apply(&add(&document, "Local edit", 0))
            .expect("apply local edit");
        assert!(document.has_unsaved_changes());
        assert_eq!(scratch.logs(), 1);

        // Flush queued oplog records before snapshotting so we can prove save() leaves the oplog untouched.
        {
            let state = document.lock();
            state
                .log
                .as_ref()
                .expect("oplog")
                .flush()
                .expect("flush oplog");
        }
        let log_file = document.log_path.clone().expect("pdf log path");
        let oplog_before = fs::read(&log_file).expect("read oplog before");

        // Simulate another program modifying the PDF on disk.
        let mut external_bytes = fs::read(&scratch.file).expect("read original pdf");
        external_bytes.extend_from_slice(b"\n% modified externally\n");
        fs::write(&scratch.file, &external_bytes).expect("write external modification");

        let conflict = document.save();
        assert!(
            matches!(conflict, Err(Error::ExternalConflict(ref p)) if p == &scratch.file),
            "expected ExternalConflict, got {conflict:?}"
        );
        assert_eq!(
            fs::read(&scratch.file).expect("read disk after conflict"),
            external_bytes,
            "conflicted save must leave on-disk bytes untouched"
        );
        assert!(
            document.has_unsaved_changes(),
            "conflicted save must keep unsaved state"
        );
        {
            let state = document.lock();
            state
                .log
                .as_ref()
                .expect("oplog")
                .flush()
                .expect("flush oplog after conflict");
        }
        assert_eq!(
            fs::read(&log_file).expect("read oplog after conflict"),
            oplog_before,
            "conflicted save must leave recovery oplog untouched"
        );

        // Explicit force save overwrites disk cleanly and refreshes disk_version.
        document.save_force().expect("force save");
        assert!(!document.has_unsaved_changes());
        let reopened = Document::open(&scratch.file).expect("reopen after force save");
        assert_eq!(titles(&reopened), ["Local edit", "Page one", "Page two"]);

        // Subsequent normal save succeeds because save_force refreshed disk_version.
        document
            .apply(&add(&document, "Follow-up edit", 1))
            .expect("apply follow-up");
        document
            .save()
            .expect("normal save after force save must succeed");
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    fn reload_from_disk_refreshes_disk_version_for_subsequent_saves() {
        let scratch = Scratch::new("reload-disk-version", "base14-outline-annot.pdf");
        let document = scratch.open();

        // Simulate another program updating the PDF on disk before reload.
        let mut updated = fs::read(&scratch.file).expect("read original");
        updated.extend_from_slice(b"\n% externally refreshed\n");
        fs::write(&scratch.file, &updated).expect("write refreshed pdf");

        document.reload_from_disk().expect("reload from disk");
        document
            .apply(&add(&document, "After reload", 0))
            .expect("apply after reload");
        document
            .save()
            .expect("normal save after reload must see refreshed disk_version");
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    fn password_protected_pdf_locks_edits_until_unlocked() {
        use crate::crypto::{
            EncryptionAlgorithm, MetadataEncryption, PdfPermissions, SecurityPolicy, encrypt_pdf,
        };

        let scratch = Scratch::new("password-lock", "base14-outline-annot.pdf");
        let plain_bytes = fs::read(&scratch.file).expect("read plain corpus pdf");
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "right".to_owned(),
            owner_password: "owner-right".to_owned(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let encrypted_bytes = encrypt_pdf(&plain_bytes, &policy).expect("encrypt pdf");
        let encrypted_path = scratch.dir.join("locked.pdf");
        fs::write(&encrypted_path, &encrypted_bytes).expect("write encrypted pdf");

        let document = Document::open(&encrypted_path).expect("open encrypted pdf");
        assert!(document.is_locked(), "encrypted PDF must open locked");
        assert!(
            !document.is_editable(),
            "locked PDF must report is_editable() == false"
        );
        assert!(
            matches!(document.save(), Err(Error::PasswordRequired)),
            "save() must return PasswordRequired while locked"
        );
        assert!(
            matches!(
                document.apply(&Operation::new("Noop", Vec::new())),
                Err(Error::PasswordRequired)
            ),
            "apply() must return PasswordRequired while locked"
        );
        assert!(
            matches!(document.undo(), Err(Error::PasswordRequired)),
            "undo() must return PasswordRequired while locked"
        );
        assert!(
            matches!(document.redo(), Err(Error::PasswordRequired)),
            "redo() must return PasswordRequired while locked"
        );
        assert!(
            matches!(document.revert(), Err(Error::PasswordRequired)),
            "revert() must return PasswordRequired while locked"
        );

        assert!(
            !document.unlock("wrong").expect("wrong password check"),
            "wrong password must return Ok(false)"
        );
        assert!(document.is_locked(), "wrong password must keep PDF locked");

        assert!(
            document.unlock("right").expect("right password unlock"),
            "right password must return Ok(true)"
        );
        assert!(!document.is_locked(), "PDF must be unlocked");
        assert!(document.is_editable(), "unlocked PDF must be editable");
        assert_eq!(
            page_count(&document),
            2,
            "unlocked PDF pages must be readable"
        );

        // Hibernate and wake must preserve authentication transparently.
        document.hibernate().expect("hibernate unlocked pdf");
        assert_eq!(
            page_count(&document),
            2,
            "waking an unlocked PDF must re-authenticate transparently"
        );
        assert!(!document.is_locked());

        // Reloading the same file keeps it unlocked; replacing with a different password re-locks.
        document
            .reload_from_disk()
            .expect("reload same encrypted pdf");
        assert!(!document.is_locked());
        assert_eq!(page_count(&document), 2);

        let rotated_policy = SecurityPolicy {
            user_password: "rotated".to_owned(),
            owner_password: "owner-rotated".to_owned(),
            ..policy
        };
        let rotated_bytes = encrypt_pdf(&plain_bytes, &rotated_policy).expect("encrypt rotated");
        fs::write(&encrypted_path, &rotated_bytes).expect("overwrite with rotated password");
        document
            .reload_from_disk()
            .expect("reload rotated encrypted pdf");
        assert!(
            document.is_locked(),
            "reloading a PDF whose password changed must re-lock it"
        );
        assert!(!document.is_editable());
        assert!(!document.unlock("right").expect("old password rejected"));
        assert!(document.unlock("rotated").expect("new password accepted"));
        assert!(!document.is_locked());
    }
}
