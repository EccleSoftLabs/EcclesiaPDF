//! Recent and pinned files (plan R.10): every file shown, with the page it was left at, kept in the library (K.20).
//! The home page (F.17) lists the pinned files and the latest ones, each with its cover, "Pin" and "Remove", and
//! "Clear", and its search box finds any of them; the tab list (Ctrl+Shift+A) searches all of them too.
//!
//! The window keeps the list in a signal and changes it at once, and the library's writer saves each change behind
//! it, so a click never waits on the disk. The list is read from the library the first time a view shows it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ecclesia_store::recent::{self, RECENT_KEPT, RecentFile};
use ecclesia_store::workspaces;
use nsh_core::element::desktop::on_app_quit;
use nsh_core::prelude::*;

use crate::settings::Live;
use crate::tabs::TabState;

/// How long the shown page must stay put before it is saved: the reader is turning pages meanwhile.
const SAVE_DELAY: Duration = Duration::from_secs(1);

/// The window's recent list.
#[derive(Clone, Copy)]
pub(crate) struct RecentState {
    /// The list, once read.
    files: Signal<Option<Vec<RecentFile>>>,
    /// Normalized path keys explicitly removed/cleared in this session so open tabs don't re-seed
    /// them until the user explicitly opens or views them again.
    dismissed: Stored<HashSet<String>>,
}

impl std::fmt::Debug for RecentState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecentState").finish_non_exhaustive()
    }
}

impl RecentState {
    /// The list, not read yet.
    pub(crate) fn new() -> Self {
        Self {
            files: signal(None),
            dismissed: stored(HashSet::new()),
        }
    }

    /// Reads the list from the library, the first time it is needed: a view calls it as it is made.
    /// Also backfills any files currently open in any workspace (including inactive workspaces)
    /// that have not yet been recorded in `recent`, so books opened in other workspaces always
    /// appear on the Home page.
    pub(crate) fn load(self) {
        if untracked(|| self.files.with(Option::is_some)) {
            return;
        }
        let (mut files, workspace_tabs) = crate::library::store()
            .map(|store| {
                let loaded = match store.read(recent::load) {
                    Ok(files) => files,
                    Err(err) => {
                        log::warn!("recent: can't read the list: {err}");
                        Vec::new()
                    }
                };
                let open_tabs = match store.read(workspaces::all_open_tabs) {
                    Ok(tabs) => tabs,
                    Err(err) => {
                        log::warn!("recent: can't read workspace tabs: {err}");
                        Vec::new()
                    }
                };
                (loaded, open_tabs)
            })
            .unwrap_or_default();

        let base_seen = now();
        let seeded = merge_missing_workspace_tabs(&mut files, &workspace_tabs, base_seen);
        if !seeded.is_empty() {
            save(move |tx| {
                for (path, page, seen) in seeded {
                    recent::seed_missing(tx, &path, page, seen)?;
                }
                Ok(())
            });
        }
        self.files.set(Some(files));
    }

    /// The list: pinned files first, then the most recently shown.
    pub(crate) fn files(self) -> Vec<RecentFile> {
        self.files.get().unwrap_or_default()
    }

    /// Pins or unpins `path`.
    pub(crate) fn set_pinned(self, path: PathBuf, pinned: bool) {
        self.change(|files| pin(files, &path, pinned));
        save(move |tx| recent::set_pinned(tx, &path, pinned));
    }

    /// Marks `path` completed or active on the home library.
    pub(crate) fn set_completed(self, path: PathBuf, completed: bool) {
        self.change(|files| {
            for file in files.iter_mut().filter(|file| same_path(&file.path, &path)) {
                file.completed = completed;
            }
        });
        save(move |tx| recent::set_completed(tx, &path, completed));
    }

    /// Takes `path` off the list.
    pub(crate) fn remove(self, path: PathBuf) {
        self.dismissed.with(|set| {
            set.insert(path_key(&path));
        });
        self.change(|files| files.retain(|file| !same_path(&file.path, &path)));
        save(move |tx| recent::remove(tx, &path));
    }

    /// Takes every unpinned file off the list.
    pub(crate) fn clear(self) {
        self.change(|files| {
            self.dismissed.with(|set| {
                for file in files.iter().filter(|file| !file.pinned) {
                    set.insert(path_key(&file.path));
                }
            });
            files.retain(|file| file.pinned);
        });
        save(recent::clear);
    }

    /// Immediately ensures every open tab in `places` (from any pane or workspace) is present on
    /// the Home page's recent list without waiting for the active-tab debounce or overwriting
    /// existing entries' timestamps/metadata.
    pub(crate) fn note_opened(self, places: &[(PathBuf, usize)]) {
        if places.is_empty() {
            return;
        }
        let candidates: Vec<(PathBuf, usize)> = self.dismissed.with(|dismissed| {
            places
                .iter()
                .filter(|(path, _)| !dismissed.contains(&path_key(path)))
                .cloned()
                .collect()
        });
        if candidates.is_empty() {
            return;
        }
        let base_seen = now();
        let mut to_seed: Vec<(PathBuf, usize, i64)> = Vec::new();
        let loaded = untracked(|| self.files.with(Option::is_some));
        if loaded {
            self.change(|files| {
                to_seed = merge_missing_workspace_tabs(files, &candidates, base_seen);
            });
        } else {
            for (offset, (path, page)) in candidates.into_iter().enumerate() {
                to_seed.push((path, page, base_seen.saturating_sub(offset as i64)));
            }
        }
        if !to_seed.is_empty() {
            save(move |tx| {
                for (path, page, seen) in to_seed {
                    recent::seed_missing(tx, &path, page, seen)?;
                }
                Ok(())
            });
        }
    }

    /// Returns the remembered `(page, view_json)` for `path` when the setting is enabled and a
    /// reading position has been recorded.
    pub(crate) fn remembered_position(
        self,
        live: Live,
        path: &Path,
    ) -> Option<(usize, Option<String>)> {
        if !untracked(|| live.read(crate::reading::remember_reading_position)) {
            return None;
        }
        if let Some(found) = self.files.with_untracked(|files| {
            files.as_ref().and_then(|list| {
                list.iter()
                    .find(|file| same_path(&file.path, path))
                    .map(|file| (file.page, file.view.clone()))
            })
        }) {
            return Some(found);
        }
        crate::library::store()?
            .read(|conn| recent::load_position(conn, path))
            .ok()
            .flatten()
    }

    /// Immediately updates the in-memory recent list and persists `path`'s reading position to
    /// SQLite without incrementing `open_count`. When remembering reading position is disabled,
    /// still updates `seen` and `total_pages` for Home recents without overwriting stored `view`.
    pub(crate) fn save_position_now(
        self,
        live: Live,
        path: PathBuf,
        page: usize,
        total: usize,
        view: Option<String>,
    ) {
        let remember = untracked(|| live.read(crate::reading::remember_reading_position));
        let view = remember.then_some(view).flatten();
        self.dismissed.with(|set| {
            set.remove(&path_key(&path));
        });
        let seen = now();
        self.change(|files| {
            visit(files, &path, page, total, view.clone(), seen, false);
        });
        save(move |tx| recent::save_position(tx, &path, page, total, view.as_deref(), seen, false));
    }

    /// Changes the list in the window, if it has been read (otherwise the library has the change when it is).
    fn change(self, f: impl FnOnce(&mut Vec<RecentFile>)) {
        self.files.update(|files| {
            if let Some(files) = files {
                f(files);
            }
        });
    }
}

/// Keeps the list as tabs are opened and shown: any file opened in any pane or workspace is seeded
/// immediately so background/multi-file/cross-workspace tabs always appear on Home, and the shown
/// file's exact page, total page count, and view state are saved a second after they last change
/// (and flushed on quit).
pub(crate) fn keep(state: RecentState, tabs: TabState, live: Live) {
    effect(move || {
        let places = tabs.open_places();
        state.note_opened(&places);
    });
    let pending = stored(None::<Spawned<()>>);
    let latest = stored(None::<(PathBuf, usize, usize, Option<String>)>);
    effect(move || {
        let Some((path, page, total, view)) = tabs.shown_reading_state() else {
            if let Some(task) = pending.replace(None) {
                task.cancel();
            }
            latest.replace(None);
            return;
        };
        latest.replace(Some((path.clone(), page, total, view.clone())));
        if let Some(task) = pending.replace(None) {
            task.cancel();
        }
        pending.replace(Some(set_timeout(SAVE_DELAY, move || {
            latest.replace(None);
            state.save_position_now(live, path, page, total, view);
        })));
    });
    on_app_quit(move || {
        if let Some(task) = pending.replace(None) {
            task.cancel();
        }
        if let Some((path, page, total, view)) = latest.replace(None) {
            let remember = untracked(|| live.read(crate::reading::remember_reading_position));
            let view = remember.then_some(view).flatten();
            let seen = now();
            save(move |tx| {
                recent::save_position(tx, &path, page, total, view.as_deref(), seen, false)
            });
        }
        if let Some(Err(err)) = crate::library::store().map(ecclesia_store::Store::flush) {
            log::warn!("recent: the list wasn't saved: {err}");
        }
        async {}
    });
}

/// Hands a change to the library's writer.
fn save(
    change: impl FnOnce(&ecclesia_store::rusqlite::Transaction<'_>) -> ecclesia_store::Result<()>
    + Send
    + 'static,
) {
    let Some(store) = crate::library::store() else {
        return;
    };
    let _ = store.write(move |tx| {
        let result = change(tx);
        if let Err(err) = &result {
            log::warn!("recent: can't save the list: {err}");
        }
        result
    });
}

/// Seconds since 1970.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

fn path_key(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().to_ascii_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Appends any workspace tab not already in `files` (preserving existing entries untouched), sorts
/// and trims to [`RECENT_KEPT`], and returns the newly seeded `(path, page, seen)` tuples.
fn merge_missing_workspace_tabs(
    files: &mut Vec<RecentFile>,
    workspace_tabs: &[(PathBuf, usize)],
    base_seen: i64,
) -> Vec<(PathBuf, usize, i64)> {
    let mut existing: HashSet<String> = files.iter().map(|f| path_key(&f.path)).collect();
    let mut seeded = Vec::new();
    for (path, page) in workspace_tabs {
        let key = path_key(path);
        if existing.insert(key) {
            let seen = base_seen.saturating_sub(i64::try_from(seeded.len()).unwrap_or(0));
            files.push(RecentFile {
                path: path.clone(),
                page: *page,
                seen,
                pinned: false,
                total_pages: 0,
                open_count: 1,
                completed: false,
                view: None,
            });
            seeded.push((path.clone(), *page, seen));
        }
    }
    if !seeded.is_empty() {
        sort(files);
        let mut unpinned = 0;
        files.retain(|file| {
            let protected = file.pinned || file.completed;
            unpinned += usize::from(!protected);
            protected || unpinned <= RECENT_KEPT
        });
    }
    seeded
}

/// `files` with `path` shown at `seen` and left at `page` of `total_pages` with optional `view`:
/// the library's [`recent::save_position`], in the window.
fn visit(
    files: &mut Vec<RecentFile>,
    path: &Path,
    page: usize,
    total_pages: usize,
    view: Option<String>,
    seen: i64,
    bump_open_count: bool,
) {
    let existing = files.iter().find(|file| same_path(&file.path, path));
    let pinned = existing.is_some_and(|file| file.pinned);
    let prev_total = existing.map_or(0, |file| file.total_pages);
    let open_count = existing.map_or(1, |file| {
        if bump_open_count {
            file.open_count.saturating_add(1)
        } else {
            file.open_count
        }
    });
    let completed = existing.is_some_and(|file| file.completed);
    let view = view.or_else(|| existing.and_then(|file| file.view.clone()));
    let total_pages = if total_pages > 0 {
        total_pages
    } else {
        prev_total
    };
    files.retain(|file| !same_path(&file.path, path));
    files.push(RecentFile {
        path: path.to_path_buf(),
        page,
        seen,
        pinned,
        total_pages,
        open_count,
        completed,
        view,
    });
    sort(files);
    let mut unpinned = 0;
    files.retain(|file| {
        let protected = file.pinned || file.completed;
        unpinned += usize::from(!protected);
        protected || unpinned <= RECENT_KEPT
    });
}

/// `files` with `path` pinned or not.
fn pin(files: &mut [RecentFile], path: &Path, pinned: bool) {
    for file in files.iter_mut().filter(|file| same_path(&file.path, path)) {
        file.pinned = pinned;
    }
    sort(files);
}

/// The library's order: pinned first, then the newest.
fn sort(files: &mut [RecentFile]) {
    files.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.seen.cmp(&a.seen)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, seen: i64, pinned: bool) -> RecentFile {
        RecentFile {
            path: PathBuf::from(format!("{name}.pdf")),
            page: 0,
            seen,
            pinned,
            total_pages: 0,
            open_count: 1,
            completed: false,
            view: None,
        }
    }

    fn names(files: &[RecentFile]) -> String {
        files
            .iter()
            .map(|file| {
                file.path
                    .to_string_lossy()
                    .trim_end_matches(".pdf")
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_window_keeps_the_list_in_the_library_order() {
        let mut files = vec![file("p", 1, true), file("b", 5, false), file("a", 3, false)];
        visit(
            &mut files,
            Path::new("a.pdf"),
            9,
            0,
            Some(r#"{"page":9}"#.to_owned()),
            10,
            false,
        );
        assert_eq!(names(&files), "p a b");
        assert_eq!(files[1].page, 9);
        assert_eq!(files[1].view.as_deref(), Some(r#"{"page":9}"#));
        assert_eq!(files[1].open_count, 1);
        // A pinned file shown again stays pinned.
        visit(&mut files, Path::new("p.pdf"), 2, 120, None, 11, false);
        assert!(files[0].pinned);
        assert_eq!(files[0].total_pages, 120);
        pin(&mut files, Path::new("b.pdf"), true);
        assert_eq!(names(&files), "p b a");
        pin(&mut files, Path::new("p.pdf"), false);
        assert_eq!(names(&files), "b p a");
    }

    #[test]
    fn the_window_keeps_as_many_files_as_the_library() {
        let mut files = Vec::new();
        for n in 0..RECENT_KEPT + 2 {
            visit(
                &mut files,
                Path::new(&n.to_string()),
                0,
                0,
                None,
                i64::try_from(n).expect("small"),
                false,
            );
        }
        assert_eq!(files.len(), RECENT_KEPT);
        assert_eq!(files[0].path, PathBuf::from((RECENT_KEPT + 1).to_string()));
    }

    #[test]
    fn workspace_tabs_not_in_recent_are_merged_without_overwriting_existing() {
        let mut files = vec![file("a", 50, true), file("b", 40, false)];
        let ws_tabs = vec![
            (PathBuf::from("b.pdf"), 12),
            (PathBuf::from("other_ws_book.pdf"), 7),
        ];
        let seeded = merge_missing_workspace_tabs(&mut files, &ws_tabs, 100);
        assert_eq!(seeded.len(), 1);
        assert_eq!(seeded[0].0, PathBuf::from("other_ws_book.pdf"));
        assert_eq!(seeded[0].1, 7);
        // Existing `b.pdf` keeps its original seen=40 and page=0; new book from other workspace is present.
        assert_eq!(names(&files), "a other_ws_book b");
        assert_eq!(files[1].page, 7);
        assert_eq!(files[2].seen, 40);
    }
}
