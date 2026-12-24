//! Automatic reload when an open document changes on disk outside Ecclesia PDF.
//!
//! Polls the active document's file metadata (and any sibling `.synctex.gz` / `.synctex` sidecar)
//! on a lightweight interval, waits for writers such as `pdflatex`, `xelatex`, `lualatex`, or
//! `typst` to finish writing (`%%EOF` present and metadata settled across consecutive ticks),
//! ignores Ecclesia PDF's own saves, and either reloads silently in place or shows a non-blocking
//! confirmation banner above the pages.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ecclesia_core::shared::registry;
use nsh_base::theme;
use nsh_core::JsonValue;
use nsh_core::prelude::*;

use crate::editing::Editing;
use crate::reading_theme_bar::bar_button;
use crate::settings::{Live, Settings};
use crate::tabs::TabState;

/// `settings.toml` key controlling external file auto-reload behaviour.
pub(crate) const AUTO_RELOAD_MODE: &str = "auto_reload_mode";

/// How often each pane checks its active file's metadata for external modifications.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Number of trailing bytes scanned for the PDF `%%EOF` end-of-file marker.
const PDF_EOF_TAIL_BYTES: u64 = 1024;

/// Maximum consecutive retries after a transient read or lock error before waiting for a newer
/// on-disk modification.
const MAX_RETRIES: u8 = 6;

/// How Ecclesia PDF reacts when an open document changes on disk outside the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AutoReloadMode {
    /// Reload automatically without prompting, preserving page, scroll, zoom, and SyncTeX
    /// (default).
    #[default]
    Silent,
    /// Show a non-blocking banner asking the user to Reload or Ignore.
    Ask,
    /// Do not watch for external file modifications.
    Off,
}

impl AutoReloadMode {
    /// Parses a persisted `settings.toml` value into an [`AutoReloadMode`], defaulting to
    /// [`AutoReloadMode::Silent`].
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value {
            Some("ask") => Self::Ask,
            Some("off") => Self::Off,
            _ => Self::Silent,
        }
    }

    /// Serialized string written to `settings.toml` under [`AUTO_RELOAD_MODE`].
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }

    /// Reads the configured [`AutoReloadMode`] from `settings`.
    pub(crate) fn from_settings(settings: &Settings) -> Self {
        Self::parse(settings.text(AUTO_RELOAD_MODE))
    }
}

/// Lightweight on-disk change fingerprint for the active file and its optional SyncTeX sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
    synctex_len: Option<u64>,
    synctex_modified: Option<SystemTime>,
}

/// Normalizes `path` for case-insensitive lookup in [`WatchBookkeeping::baselines`].
fn baseline_key(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

/// Whether an on-disk stamp matches an internal save initiated by Ecclesia PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveOrigin {
    /// Written by Ecclesia PDF itself.
    Internal,
    /// Modified outside Ecclesia PDF.
    External,
}

/// Whether the watched document currently has unsaved local edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalEditState {
    /// No unsaved edits in memory or in flight.
    Clean,
    /// Unsaved edits exist, so silent reload must prompt instead of discarding them.
    Unsaved,
}

/// Mutable watcher bookkeeping held inside [`AutoReloadState`].
#[derive(Debug, Default)]
struct WatchBookkeeping {
    /// Last resolved path watched in this pane.
    path: Option<PathBuf>,
    /// Last accepted on-disk stamp per open tab (keyed by normalized resolved path) so switching
    /// away from a tab and back never erases external changes made while the tab was hidden.
    baselines: HashMap<PathBuf, FileStamp>,
    /// Candidate new stamp waiting one poll interval to confirm the write has settled.
    pending: Option<FileStamp>,
    /// Stamp that exhausted [`MAX_RETRIES`] consecutive reload failures so polling waits for a
    /// newer disk write without overwriting the tab's accepted baseline.
    exhausted: Option<(PathBuf, FileStamp)>,
    /// Whether a background reload task is currently running for this pane.
    reloading: bool,
    /// Consecutive transient reload errors on the current stamp.
    retries: u8,
}

impl WatchBookkeeping {
    /// Drops baseline entries for tabs that are no longer open in this pane.
    fn prune_baselines(&mut self, open_paths: &[PathBuf]) {
        let open_keys: HashSet<PathBuf> = open_paths
            .iter()
            .filter(|path| !ecclesia_core::markdown_pdf::is_markdown_path(path))
            .map(|path| baseline_key(&crate::expdf::resolve_open_path_cached(path)))
            .collect();
        self.baselines.retain(|key, _| open_keys.contains(key));
    }

    /// Updates active tab bookkeeping when the pane switches to `resolved`.
    ///
    /// Records an initial baseline only when `resolved` has no entry yet; never overwrites an
    /// existing tab's baseline when switching back to a previously viewed tab.
    fn on_shown(&mut self, resolved: Option<&Path>, open_paths: &[PathBuf]) -> bool {
        self.prune_baselines(open_paths);
        if self.path.as_deref() == resolved {
            return false;
        }
        self.path = resolved.map(Path::to_path_buf);
        if let Some(path) = resolved {
            let key = baseline_key(path);
            if let Entry::Vacant(slot) = self.baselines.entry(key)
                && let Some(stamp) = read_stamp(path)
            {
                slot.insert(stamp);
            }
        }
        self.pending = None;
        self.retries = 0;
        self.exhausted = None;
        true
    }

    /// Evaluates one poll tick for `resolved` against its recorded per-tab baseline.
    fn evaluate_poll(
        &mut self,
        resolved: &Path,
        current_stamp: FileStamp,
        mode: AutoReloadMode,
        origin: SaveOrigin,
        edits: LocalEditState,
        open_paths: &[PathBuf],
    ) -> PollAction {
        self.prune_baselines(open_paths);
        let key = baseline_key(resolved);
        if self.path.as_deref() != Some(resolved) {
            self.path = Some(resolved.to_path_buf());
            self.baselines.entry(key).or_insert(current_stamp);
            self.pending = None;
            self.retries = 0;
            self.exhausted = None;
            return PollAction::ClearPrompt;
        }
        let baseline = match self.baselines.entry(key.clone()) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(slot) => {
                slot.insert(current_stamp);
                self.pending = None;
                return PollAction::None;
            }
        };
        if current_stamp == baseline {
            self.pending = None;
            self.retries = 0;
            self.exhausted = None;
            return PollAction::None;
        }
        if self
            .exhausted
            .as_ref()
            .is_some_and(|(exhausted_key, stamp)| *exhausted_key == key && *stamp == current_stamp)
        {
            return PollAction::None;
        }
        let same_synctex = baseline.synctex_len == current_stamp.synctex_len
            && baseline.synctex_modified == current_stamp.synctex_modified;
        if same_synctex && origin == SaveOrigin::Internal {
            self.baselines.insert(key, current_stamp);
            self.pending = None;
            self.retries = 0;
            self.exhausted = None;
            return PollAction::None;
        }
        if self.pending != Some(current_stamp) {
            self.pending = Some(current_stamp);
            return PollAction::None;
        }
        // Stamp remained stable across two consecutive ticks: verify the file is completely
        // written before reloading or prompting.
        if !is_pdf_write_complete(resolved) {
            return PollAction::None;
        }
        self.pending = None;
        if mode == AutoReloadMode::Silent && edits == LocalEditState::Clean {
            PollAction::Reload {
                target_stamp: current_stamp,
            }
        } else {
            PollAction::Prompt
        }
    }

    /// Records a successfully completed reload for `resolved`.
    fn record_reload_succeeded(&mut self, resolved: &Path, fresh: FileStamp) {
        let key = baseline_key(resolved);
        self.baselines.insert(key.clone(), fresh);
        if self.path.as_deref() == Some(resolved) {
            self.retries = 0;
            self.pending = None;
        }
        if self
            .exhausted
            .as_ref()
            .is_some_and(|(exhausted_key, _)| *exhausted_key == key)
        {
            self.exhausted = None;
        }
    }

    /// Records an explicit user dismissal of the reload prompt for `resolved`.
    fn record_dismissed(&mut self, resolved: &Path, fresh: FileStamp) {
        let key = baseline_key(resolved);
        self.baselines.insert(key.clone(), fresh);
        self.pending = None;
        self.retries = 0;
        if self
            .exhausted
            .as_ref()
            .is_some_and(|(exhausted_key, _)| *exhausted_key == key)
        {
            self.exhausted = None;
        }
    }

    /// Tracks transient reload failures so the next poll tick retries up to [`MAX_RETRIES`] times.
    fn record_reload_failed(&mut self, resolved: &Path, target_stamp: Option<FileStamp>) {
        if self.path.as_deref() != Some(resolved) {
            return;
        }
        self.pending = None;
        if self.retries < MAX_RETRIES {
            self.retries += 1;
        } else if let Some(stamp) = target_stamp {
            self.exhausted = Some((baseline_key(resolved), stamp));
        }
    }
}

/// Per-pane watcher state for external file modifications and reload confirmation prompts.
#[derive(Clone, Copy)]
pub(crate) struct AutoReloadState {
    tabs: TabState,
    editing: Editing,
    live: Live,
    /// Resolved path awaiting user confirmation in [`autoreload_bar`], if any.
    prompt: Signal<Option<PathBuf>>,
    watch: Stored<WatchBookkeeping>,
}

impl AutoReloadState {
    /// Starts watching `tabs`' active document for external disk changes while the current
    /// component lives.
    pub(crate) fn new(tabs: TabState, editing: Editing, live: Live, canvas: ElementRef) -> Self {
        let state = Self {
            tabs,
            editing,
            live,
            prompt: signal(None),
            watch: stored(WatchBookkeeping::default()),
        };
        // Whenever the shown tab changes, immediately record the new file's baseline stamp and
        // clear any stale confirmation banner from the previous tab.
        effect(move || {
            let shown = tabs.shown_path();
            untracked(|| state.on_shown_changed(shown.as_deref()));
        });
        set_interval(POLL_INTERVAL, move || {
            state.poll_tick(canvas);
        });
        state
    }

    /// The resolved path currently awaiting confirmation in the banner, if any (tracked).
    pub(crate) fn pending_prompt(self) -> Option<PathBuf> {
        self.prompt.get()
    }

    /// Whether a reload confirmation banner is currently shown for this pane (tracked).
    pub(crate) fn has_prompt(self) -> bool {
        self.prompt.with(Option::is_some)
    }

    /// Confirms the pending banner prompt and reloads the modified file from disk.
    pub(crate) fn confirm_reload(self, canvas: ElementRef) {
        if let Some(resolved) = self.prompt.get_untracked() {
            self.trigger_reload(resolved, canvas);
        }
    }

    /// Dismisses the confirmation banner without reloading this version of the file.
    pub(crate) fn dismiss(self) {
        let dismissed = self.prompt.get_untracked();
        self.prompt.set(None);
        if let Some(resolved) = dismissed
            && let Some(fresh) = read_stamp(&resolved)
        {
            self.watch.with(|watch| {
                watch.record_dismissed(&resolved, fresh);
            });
        }
    }

    /// Reloads `resolved` in place on a background thread and notifies views and `canvas`.
    pub(crate) fn trigger_reload(self, resolved: PathBuf, canvas: ElementRef) {
        self.trigger_reload_inner(resolved, canvas, None);
    }

    fn trigger_reload_inner(
        self,
        resolved: PathBuf,
        canvas: ElementRef,
        target_stamp: Option<FileStamp>,
    ) {
        self.prompt.set(None);
        let already_reloading = self.watch.with(|watch| {
            if watch.reloading {
                true
            } else {
                watch.reloading = true;
                false
            }
        });
        if already_reloading {
            return;
        }
        let target = resolved.clone();
        spawn(async move {
            let outcome = blocking(move || registry().reload(&target)).await;
            self.watch.with(|watch| {
                watch.reloading = false;
            });
            match outcome {
                Ok(Ok(_reloaded)) => {
                    if let Some(fresh) = read_stamp(&resolved) {
                        self.watch.with(|watch| {
                            watch.record_reload_succeeded(&resolved, fresh);
                        });
                    } else {
                        self.watch.with(|watch| {
                            if watch.path.as_deref() == Some(resolved.as_path()) {
                                watch.retries = 0;
                            }
                        });
                    }
                    self.editing.on_external_reload(&resolved);
                    canvas.command("reload", JsonValue::Null);
                }
                Ok(Err(err)) => {
                    log::warn!("autoreload: cannot reload {}: {err}", resolved.display());
                    self.watch.with(|watch| {
                        watch.record_reload_failed(&resolved, target_stamp);
                    });
                }
                Err(err) => {
                    log::warn!(
                        "autoreload: reload task failed for {}: {err}",
                        resolved.display()
                    );
                    self.watch.with(|watch| {
                        watch.record_reload_failed(&resolved, target_stamp);
                    });
                }
            }
        });
    }

    fn open_tab_paths(self) -> Vec<PathBuf> {
        untracked(|| {
            self.tabs
                .open_places()
                .into_iter()
                .map(|(path, _)| path)
                .collect()
        })
    }

    fn on_shown_changed(self, shown: Option<&Path>) {
        // Native Markdown tabs manage their own buffer and reload lifecycle; skip PDF watcher state.
        let shown = shown.filter(|path| !ecclesia_core::markdown_pdf::is_markdown_path(path));
        let resolved = shown.map(crate::expdf::resolve_open_path);
        let open_paths = self.open_tab_paths();
        let changed = self
            .watch
            .with(|watch| watch.on_shown(resolved.as_deref(), &open_paths));
        if changed && self.prompt.with_untracked(Option::is_some) {
            self.prompt.set(None);
        }
    }

    fn poll_tick(self, canvas: ElementRef) {
        let mode = untracked(|| self.live.read(AutoReloadMode::from_settings));
        if mode == AutoReloadMode::Off {
            if self.prompt.with_untracked(Option::is_some) {
                self.prompt.set(None);
            }
            self.watch.with(|watch| {
                watch.baselines.clear();
                watch.pending = None;
                watch.retries = 0;
                watch.exhausted = None;
            });
            return;
        }
        let Some(shown) = untracked(|| self.tabs.shown_path()) else {
            self.watch.with(|watch| {
                watch.path = None;
                watch.baselines.clear();
                watch.pending = None;
                watch.retries = 0;
                watch.exhausted = None;
            });
            return;
        };
        let open_paths = self.open_tab_paths();
        if ecclesia_core::markdown_pdf::is_markdown_path(&shown) {
            if self.prompt.with_untracked(Option::is_some) {
                self.prompt.set(None);
            }
            self.watch.with(|watch| {
                watch.prune_baselines(&open_paths);
                watch.path = None;
                watch.pending = None;
                watch.retries = 0;
                watch.exhausted = None;
            });
            return;
        }
        let resolved = crate::expdf::resolve_open_path(&shown);
        if self.watch.with(|watch| watch.reloading) {
            return;
        }
        let Some(current_stamp) = read_stamp(&resolved) else {
            return;
        };
        let origin = if self
            .editing
            .was_recently_saved(&resolved, current_stamp.modified)
        {
            SaveOrigin::Internal
        } else {
            SaveOrigin::External
        };
        let edits = if self.editing.has_unsaved_changes(&resolved) {
            LocalEditState::Unsaved
        } else {
            LocalEditState::Clean
        };

        let decision = self.watch.with(|watch| {
            watch.evaluate_poll(&resolved, current_stamp, mode, origin, edits, &open_paths)
        });

        match decision {
            PollAction::None => {}
            PollAction::ClearPrompt => {
                if self.prompt.with_untracked(Option::is_some) {
                    self.prompt.set(None);
                }
            }
            PollAction::Reload { target_stamp } => {
                self.trigger_reload_inner(resolved, canvas, Some(target_stamp));
            }
            PollAction::Prompt => {
                if self
                    .prompt
                    .with_untracked(|existing| existing.as_deref() != Some(resolved.as_path()))
                {
                    self.prompt.set(Some(resolved));
                }
            }
        }
    }
}

/// Outcome of a single watcher poll tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PollAction {
    None,
    ClearPrompt,
    Reload { target_stamp: FileStamp },
    Prompt,
}

/// Non-blocking confirmation banner rendered above the pages when the active document changed on
/// disk and requires confirmation (either [`AutoReloadMode::Ask`] or unsaved local edits exist).
pub(crate) fn autoreload_bar(state: AutoReloadState, canvas: ElementRef) -> impl IntoElement {
    let message = move || {
        let Some(path) = state.pending_prompt() else {
            return String::new();
        };
        let _ = state.editing.revision();
        let name = file_name(&path);
        if state.editing.has_unsaved_changes(&path) {
            t!("autoreload.banner_unsaved", name = name)
        } else {
            t!("autoreload.banner", name = name)
        }
    };
    view()
        .label(t!("autoreload.label"))
        .min_h(px(40.0))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py(px(6.0))
        .bg(move || theme().accent)
        .border_b_1()
        .border_b_color(move || theme().border)
        .child(
            text(message)
                .flex_1()
                .number_of_lines(2u32)
                .text_size(px(13.0))
                .text_color(move || theme().accent_foreground),
        )
        .child(bar_button("autoreload.ignore", false, move || {
            state.dismiss()
        }))
        .child(bar_button("autoreload.reload", true, move || {
            state.confirm_reload(canvas)
        }))
}

/// Returns whether the file at `path` looks completely written on disk.
///
/// For `.pdf` files, verifies that `len > 0` and that the trailing 1024 bytes contain `b"%%EOF"`,
/// preventing partial reloads mid-compile from `pdflatex`, `xelatex`, `lualatex`, or `typst`. For
/// non-PDF formats, verifies that `len > 0`.
pub(crate) fn is_pdf_write_complete(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let len = meta.len();
    if len == 0 {
        return false;
    }
    if !is_pdf_extension(path) {
        return true;
    }
    let start = len.saturating_sub(PDF_EOF_TAIL_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let tail_len = usize::try_from(len - start).unwrap_or(1024);
    let mut tail = Vec::with_capacity(tail_len);
    if file.read_to_end(&mut tail).is_err() {
        return false;
    }
    tail.windows(b"%%EOF".len())
        .any(|window| window == b"%%EOF")
}

/// Reads the current [`FileStamp`] for `path` and any sibling SyncTeX file.
fn read_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let (synctex_len, synctex_modified) = if is_pdf_extension(path) {
        synctex_stamp(path).map_or((None, None), |(len, time)| (Some(len), Some(time)))
    } else {
        (None, None)
    };
    Some(FileStamp {
        len: meta.len(),
        modified,
        synctex_len,
        synctex_modified,
    })
}

/// Reads the size and modified time of a sibling `.synctex.gz` or `.synctex` file if present.
fn synctex_stamp(pdf_path: &Path) -> Option<(u64, SystemTime)> {
    for ext in ["synctex.gz", "synctex"] {
        let candidate = pdf_path.with_extension(ext);
        if let Ok(meta) = fs::metadata(&candidate)
            && let Ok(modified) = meta.modified()
        {
            return Some((meta.len(), modified));
        }
    }
    None
}

/// Whether `path` carries a `.pdf` extension (case-insensitive).
fn is_pdf_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// Display name of `path` for the reload confirmation banner.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_reload_mode_round_trips_and_defaults_to_silent() {
        assert_eq!(AutoReloadMode::default(), AutoReloadMode::Silent);
        assert_eq!(AutoReloadMode::parse(None), AutoReloadMode::Silent);
        assert_eq!(
            AutoReloadMode::parse(Some("unknown")),
            AutoReloadMode::Silent
        );
        for mode in [
            AutoReloadMode::Silent,
            AutoReloadMode::Ask,
            AutoReloadMode::Off,
        ] {
            assert_eq!(
                AutoReloadMode::parse(Some(mode.as_str())),
                mode,
                "round-trip for {mode:?}"
            );
        }

        let mut settings = Settings::default();
        assert_eq!(
            AutoReloadMode::from_settings(&settings),
            AutoReloadMode::Silent
        );
        settings.set_text(AUTO_RELOAD_MODE, Some("ask"));
        assert_eq!(
            AutoReloadMode::from_settings(&settings),
            AutoReloadMode::Ask
        );
        settings.set_text(AUTO_RELOAD_MODE, Some("off"));
        assert_eq!(
            AutoReloadMode::from_settings(&settings),
            AutoReloadMode::Off
        );
    }

    #[test]
    fn pdf_write_completion_rejects_empty_or_truncated_and_accepts_eof() {
        let dir =
            std::env::temp_dir().join(format!("ecclesiapdf-autoreload-eof-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        let pdf = dir.join("paper.pdf");
        assert!(!is_pdf_write_complete(&pdf), "missing file is incomplete");

        fs::write(&pdf, b"").expect("write empty");
        assert!(!is_pdf_write_complete(&pdf), "empty PDF is incomplete");

        fs::write(&pdf, b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n")
            .expect("write partial");
        assert!(
            !is_pdf_write_complete(&pdf),
            "truncated PDF without %%EOF is incomplete"
        );

        fs::write(
            &pdf,
            b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n",
        )
        .expect("write complete");
        assert!(
            is_pdf_write_complete(&pdf),
            "PDF ending with %%EOF is complete"
        );

        let epub = dir.join("book.epub");
        fs::write(&epub, b"").expect("write empty epub");
        assert!(!is_pdf_write_complete(&epub), "empty non-PDF is incomplete");
        fs::write(&epub, b"PK\x03\x04content").expect("write non-empty epub");
        assert!(
            is_pdf_write_complete(&epub),
            "non-empty non-PDF is complete"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_tab_external_modification_is_detected_after_switching_back() {
        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf-autoreload-hidden-tab-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        let tab_a = dir.join("tab_a.pdf");
        let tab_b = dir.join("tab_b.pdf");
        fs::write(
            &tab_a,
            b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n",
        )
        .expect("write tab_a");
        fs::write(
            &tab_b,
            b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n",
        )
        .expect("write tab_b");
        let open_tabs = vec![tab_a.clone(), tab_b.clone()];

        let mut watch = WatchBookkeeping::default();

        // 1. Show Tab A and confirm steady-state polling does not trigger reload.
        assert!(watch.on_shown(Some(&tab_a), &open_tabs));
        let stamp_a_initial = read_stamp(&tab_a).expect("initial stamp A");
        assert_eq!(
            watch.evaluate_poll(
                &tab_a,
                stamp_a_initial,
                AutoReloadMode::Silent,
                SaveOrigin::External,
                LocalEditState::Clean,
                &open_tabs,
            ),
            PollAction::None
        );

        // 2. Switch away to Tab B.
        assert!(watch.on_shown(Some(&tab_b), &open_tabs));
        let stamp_b = read_stamp(&tab_b).expect("stamp B");
        assert_eq!(
            watch.evaluate_poll(
                &tab_b,
                stamp_b,
                AutoReloadMode::Silent,
                SaveOrigin::External,
                LocalEditState::Clean,
                &open_tabs,
            ),
            PollAction::None
        );

        // 3. Modify Tab A on disk while Tab A is hidden.
        fs::write(
            &tab_a,
            b"%PDF-1.7\n% externally recompiled while hidden\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n",
        )
        .expect("modify tab_a while hidden");
        let stamp_a_modified = read_stamp(&tab_a).expect("modified stamp A");
        assert_ne!(stamp_a_modified, stamp_a_initial);

        // 4. Switch back to Tab A: baseline must NOT be reset to the modified stamp.
        assert!(watch.on_shown(Some(&tab_a), &open_tabs));

        // Tick 1 observes the changed stamp and marks it pending to verify write settlement.
        assert_eq!(
            watch.evaluate_poll(
                &tab_a,
                stamp_a_modified,
                AutoReloadMode::Silent,
                SaveOrigin::External,
                LocalEditState::Clean,
                &open_tabs,
            ),
            PollAction::None
        );
        // Tick 2 confirms the write settled with %%EOF and triggers reload.
        assert_eq!(
            watch.evaluate_poll(
                &tab_a,
                stamp_a_modified,
                AutoReloadMode::Silent,
                SaveOrigin::External,
                LocalEditState::Clean,
                &open_tabs,
            ),
            PollAction::Reload {
                target_stamp: stamp_a_modified,
            },
            "external change made while Tab A was hidden must be detected after switching back"
        );

        // Explicit dismiss updates the baseline so subsequent polls stay quiet.
        watch.record_dismissed(&tab_a, stamp_a_modified);
        assert_eq!(
            watch.evaluate_poll(
                &tab_a,
                stamp_a_modified,
                AutoReloadMode::Silent,
                SaveOrigin::External,
                LocalEditState::Clean,
                &open_tabs,
            ),
            PollAction::None
        );

        // Closing Tab B prunes its baseline entry.
        watch.prune_baselines(std::slice::from_ref(&tab_a));
        assert!(watch.baselines.contains_key(&baseline_key(&tab_a)));
        assert!(!watch.baselines.contains_key(&baseline_key(&tab_b)));

        let _ = fs::remove_dir_all(&dir);
    }
}
