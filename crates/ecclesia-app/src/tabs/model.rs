//! The tabs of a window (R.12), as data: which files are open in which order, which one is shown, the order they were
//! last shown in, and the ones closed lately. No UI or OS types: the strip and the commands work through it.
//!
//! A tab holds no document while it is not shown (W.14's rule, kept from the start): only its path and the page it
//! was left at. Pinned tabs stay together at the start of the strip; the others may be in named groups
//! ([`super::groups`]), whose tabs stay together.

use std::path::{Path, PathBuf};

use super::groups::{Group, GroupColor, GroupId};

/// How many closed tabs can be reopened.
const CLOSED_KEPT: usize = 25;

/// A tab, for as long as the window keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct TabId(pub(super) u64);

/// One tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tab {
    pub(crate) id: TabId,
    pub(crate) path: PathBuf,
    pub(crate) pinned: bool,
    /// Unsaved changes (shown as a dot); set once documents can be edited (K.14, K.15).
    pub(crate) dirty: bool,
    /// The page it was left at, from 0.
    pub(crate) page: usize,
    /// The view it was left in (the canvas's `view` event: zoom, layout, place on the page; R.9). It counts only
    /// while its page is `page`: a later page given alone (a launch's) goes to that page with the canvas's view.
    pub(crate) view: Option<String>,
    /// Its file wasn't there when it was last looked for (restored, or shown): it shows greyed, with "Locate…"
    /// (R.9).
    pub(crate) missing: bool,
    /// The group it is in (R.13); never one for a pinned tab.
    pub(crate) group: Option<GroupId>,
    /// Optional per-tab accent colour chosen from the tab context menu.
    pub(crate) color: Option<GroupColor>,
}

impl Tab {
    /// Its name in the strip: the file's name.
    pub(crate) fn title(&self) -> String {
        file_name(&self.path)
    }
}

/// A closed tab, kept so it can be reopened where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Closed {
    pub(crate) path: PathBuf,
    pub(crate) page: usize,
    pub(crate) view: Option<String>,
    pub(crate) pinned: bool,
    /// Its place in the strip when it was closed.
    pub(crate) index: usize,
}

impl Closed {
    /// Its name: the file's name.
    pub(crate) fn title(&self) -> String {
        file_name(&self.path)
    }
}

/// The order Ctrl+Tab goes through the tabs in (`tab_cycle_order` in `settings.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Cycle {
    /// The order they were last shown in, as Enhanced and most editors do.
    #[default]
    Recent,
    /// Their order in the strip.
    Strip,
}

impl Cycle {
    /// The setting's value, or the default.
    pub(crate) fn parse(id: Option<&str>) -> Self {
        match id {
            Some("strip") => Self::Strip,
            _ => Self::Recent,
        }
    }
}

/// Forward or back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Next,
    Previous,
}

/// The tabs of a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Tabs {
    pub(super) tabs: Vec<Tab>,
    active: Option<TabId>,
    /// Most recently shown first.
    pub(super) recent: Vec<TabId>,
    /// Most recently closed last.
    closed: Vec<Closed>,
    next_id: u64,
    /// The groups that have tabs (R.13).
    pub(super) groups: Vec<Group>,
    pub(super) next_group: u64,
    /// Multi-selected tabs for tiling (V.12).
    pub(super) selected: Vec<TabId>,
}

impl Tabs {
    /// The tabs, in the strip's order.
    pub(crate) fn all(&self) -> &[Tab] {
        &self.tabs
    }

    /// The tab shown, if any.
    pub(crate) fn active(&self) -> Option<&Tab> {
        self.active.and_then(|id| self.get(id))
    }

    /// The tab `id`, while it is open.
    pub(crate) fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// The place in the strip of the tab shown.
    pub(crate) fn active_index(&self) -> Option<usize> {
        self.active.and_then(|id| self.index(id))
    }

    /// The first tab of the file at `path`.
    pub(crate) fn find(&self, path: &Path) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|tab| same_file(&tab.path, path))
            .map(|tab| tab.id)
    }

    /// The closed tabs, most recently closed first.
    pub(crate) fn closed(&self) -> impl Iterator<Item = &Closed> {
        self.closed.iter().rev()
    }

    /// Opens `path` in a new tab at the end of the strip and shows it. A file open already gets another tab: the
    /// tab list shows the duplicates.
    pub(crate) fn open(&mut self, path: PathBuf, page: usize) -> TabId {
        let index = self.tabs.len();
        self.insert(index, path, page, false)
    }

    /// Opens `path` in a new tab at the end of the strip, restoring `page` and optional saved `view`, and shows it.
    pub(crate) fn open_with_view(
        &mut self,
        path: PathBuf,
        page: usize,
        view: Option<String>,
    ) -> TabId {
        let id = self.open(path, page);
        if let Some(view) = view {
            self.set_view(id, view);
        }
        id
    }

    /// Shows `files` (a launch, R.11): each in its tab if it has one, else in a new one, at `page` when given
    /// or at its remembered reading position; the last is shown.
    pub(crate) fn launch(
        &mut self,
        files: &[PathBuf],
        page: Option<usize>,
        remembered: impl Fn(&Path) -> Option<(usize, Option<String>)>,
    ) {
        for path in files {
            match self.find(path) {
                Some(id) => {
                    if let Some(page) = page {
                        self.set_page(id, page);
                    }
                    self.activate(id);
                }
                None => match page {
                    Some(p) => {
                        self.open_with_view(path.clone(), p, None);
                    }
                    None => match remembered(path) {
                        Some((p, v)) => {
                            self.open_with_view(path.clone(), p, v);
                        }
                        None => {
                            self.open(path.clone(), 0);
                        }
                    },
                },
            }
        }
    }

    /// Puts back a tab of a saved session (R.9) at the end of the pinned tabs or the others, in `group` (one
    /// [`Tabs::restore_group`] made), and shows it.
    pub(crate) fn restore(
        &mut self,
        path: PathBuf,
        page: usize,
        pinned: bool,
        missing: bool,
        group: Option<GroupId>,
    ) -> TabId {
        let id = self.insert(self.tabs.len(), path, page, pinned);
        if let Some(tab) = self.tab_mut(id) {
            tab.missing = missing;
            tab.group = group.filter(|_| !pinned);
        }
        id
    }

    /// Puts back a closed tab of a saved session, as the one closed last.
    pub(crate) fn remember_closed(&mut self, closed: Closed) {
        self.closed.push(closed);
        if self.closed.len() > CLOSED_KEPT {
            self.closed.remove(0);
        }
    }

    /// Notes whether the tab `id`'s file is there.
    pub(crate) fn set_missing(&mut self, id: TabId, missing: bool) {
        if let Some(tab) = self.tab_mut(id) {
            tab.missing = missing;
        }
    }

    /// Gives the tab `id` the file at `path` ("Locate…" found where a missing file went).
    pub(crate) fn relocate(&mut self, id: TabId, path: PathBuf) {
        if let Some(tab) = self.tab_mut(id) {
            tab.path = path;
            tab.missing = false;
        }
    }

    /// Shows the tab `id`, opening its group if it was collapsed.
    pub(crate) fn activate(&mut self, id: TabId) {
        let Some(group) = self.get(id).map(|tab| tab.group) else {
            return;
        };
        if let Some(group) = group.and_then(|group| self.groups.iter_mut().find(|g| g.id == group))
        {
            group.collapsed = false;
        }
        self.active = Some(id);
        self.recent.retain(|&other| other != id);
        self.recent.insert(0, id);
    }

    /// Closes the tab `id`, keeping it to reopen. Closing the tab shown shows the one shown before it.
    pub(crate) fn close(&mut self, id: TabId) {
        if let Some(closed) = self.take(id) {
            self.remember_closed(closed);
        }
    }

    /// Takes every tab out, the one shown last: a closing pane's, for its neighbour (V.6). Their groups go.
    pub(crate) fn take_all(&mut self) -> Vec<Closed> {
        let shown = self.active_index();
        let mut taken: Vec<Closed> = self
            .tabs
            .drain(..)
            .enumerate()
            .map(|(index, tab)| Closed {
                path: tab.path,
                page: tab.page,
                view: tab.view,
                pinned: tab.pinned,
                index,
            })
            .collect();
        if let Some(shown) = shown {
            let tab = taken.remove(shown);
            taken.push(tab);
        }
        self.active = None;
        self.recent.clear();
        self.groups.clear();
        self.selected.clear();
        taken
    }

    /// Adds a tab taken from another pane (V.3) at the end of the strip, at its page and in its view, and shows it.
    pub(crate) fn adopt(&mut self, tab: Closed) -> TabId {
        let id = self.insert(self.tabs.len(), tab.path, tab.page, tab.pinned);
        if let Some(view) = tab.view {
            self.set_view(id, view);
        }
        id
    }

    /// Takes the tab `id` out, as it is (to close it, or to move it to another pane: V.3). Taking the tab shown
    /// shows the one shown before it.
    pub(crate) fn take(&mut self, id: TabId) -> Option<Closed> {
        let index = self.index(id)?;
        let tab = self.tabs.remove(index);
        let taken = Closed {
            path: tab.path,
            page: tab.page,
            view: tab.view,
            pinned: tab.pinned,
            index,
        };
        self.recent.retain(|&other| other != id);
        self.selected.retain(|&other| other != id);
        self.prune_groups();
        if self.active == Some(id) {
            self.active = None;
            // The tab shown before, unless a collapsed group hides it and another tab is in view.
            let next = self
                .recent
                .iter()
                .copied()
                .find(|&other| !self.hidden(other))
                .or_else(|| self.recent.first().copied());
            if let Some(next) = next {
                self.activate(next);
            }
        }
        Some(taken)
    }

    /// Closes every tab but `id` and the pinned ones.
    pub(crate) fn close_others(&mut self, id: TabId) {
        let doomed: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != id && !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        self.close_all(&doomed, id);
    }

    /// Closes the tabs after `id` in the strip, except pinned ones.
    pub(crate) fn close_to_the_right(&mut self, id: TabId) {
        let Some(index) = self.index(id) else {
            return;
        };
        let doomed: Vec<TabId> = self.tabs[index + 1..]
            .iter()
            .filter(|tab| !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        self.close_all(&doomed, id);
    }

    /// Closes the tabs before `id` in the strip, except pinned ones.
    pub(crate) fn close_to_the_left(&mut self, id: TabId) {
        let Some(index) = self.index(id) else {
            return;
        };
        let doomed: Vec<TabId> = self.tabs[..index]
            .iter()
            .filter(|tab| !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        self.close_all(&doomed, id);
    }

    /// Closes all unpinned tabs; if every remaining tab is pinned, closes all of them.
    pub(crate) fn close_all_tabs(&mut self) {
        let mut doomed: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        if doomed.is_empty() {
            doomed = self.tabs.iter().map(|tab| tab.id).collect();
        }
        for id in doomed {
            self.close(id);
        }
    }

    /// Whether there is at least one unpinned tab other than `id` to close.
    pub(crate) fn can_close_others(&self, id: TabId) -> bool {
        self.tabs.iter().any(|tab| tab.id != id && !tab.pinned)
    }

    /// Whether there is at least one unpinned tab to the right of `id` to close.
    pub(crate) fn can_close_right(&self, id: TabId) -> bool {
        self.index(id)
            .is_some_and(|index| self.tabs[index + 1..].iter().any(|tab| !tab.pinned))
    }

    /// Whether there is at least one unpinned tab to the left of `id` to close.
    pub(crate) fn can_close_left(&self, id: TabId) -> bool {
        self.index(id)
            .is_some_and(|index| self.tabs[..index].iter().any(|tab| !tab.pinned))
    }

    /// Sets or clears a custom accent colour on the tab `id`.
    pub(crate) fn set_tab_color(&mut self, id: TabId, color: Option<GroupColor>) {
        if let Some(tab) = self.tab_mut(id) {
            tab.color = color;
        }
    }

    /// Marks every open tab whose path satisfies `matches` as having unsaved changes (`dirty`) or
    /// clean, returning `true` when at least one tab's dirty flag changed.
    pub(crate) fn set_dirty_matching(
        &mut self,
        mut matches: impl FnMut(&Path) -> bool,
        dirty: bool,
    ) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            if matches(&tab.path) && tab.dirty != dirty {
                tab.dirty = dirty;
                changed = true;
            }
        }
        changed
    }

    /// Closes every tab of a file but `keep`.
    pub(crate) fn close_duplicates_of(&mut self, keep: TabId) {
        let Some(path) = self.get(keep).map(|tab| tab.path.clone()) else {
            return;
        };
        let doomed: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != keep && same_file(&tab.path, &path))
            .map(|tab| tab.id)
            .collect();
        self.close_all(&doomed, keep);
    }

    /// Reopens the tab closed last, where it was, and shows it.
    pub(crate) fn reopen_closed(&mut self) -> Option<TabId> {
        let closed = self.closed.pop()?;
        let index = closed.index.min(self.tabs.len());
        let id = self.insert(index, closed.path, closed.page, closed.pinned);
        if let Some(view) = closed.view {
            self.set_view(id, view);
        }
        Some(id)
    }

    /// Reopens the closed tab of `path` closed last (a row of the tab list).
    pub(crate) fn reopen(&mut self, path: &Path) -> Option<TabId> {
        let at = self.closed.iter().rposition(|closed| closed.path == path)?;
        let closed = self.closed.remove(at);
        self.closed.push(closed);
        self.reopen_closed()
    }

    /// Moves the tab `id` to `index` in the strip, kept among the pinned tabs or the others, as it is. Put between
    /// two tabs of a group it joins the group; put away from the rest of its own group it leaves it.
    pub(crate) fn move_to(&mut self, id: TabId, index: usize) {
        let Some(from) = self.index(id) else {
            return;
        };
        let mut tab = self.tabs.remove(from);
        let pinned = self.pinned_count();
        let index = if tab.pinned {
            index.min(pinned)
        } else {
            index.clamp(pinned, self.tabs.len())
        };
        let beside = |group: GroupId| {
            let before = index.checked_sub(1).and_then(|at| self.tabs.get(at));
            let after = self.tabs.get(index);
            [before, after]
                .into_iter()
                .flatten()
                .any(|tab| tab.group == Some(group))
        };
        tab.group = match (self.group_at(index), tab.group) {
            (Some(slot), _) => Some(slot),
            (None, Some(own))
                if self.tabs.iter().any(|other| other.group == Some(own)) && !beside(own) =>
            {
                None
            }
            (None, own) => own,
        };
        self.tabs.insert(index, tab);
        self.prune_groups();
    }

    /// Moves the tab `id` one place along the strip, in or out of a group at its edge ([`Tabs::step_tab`]).
    pub(crate) fn move_by(&mut self, id: TabId, step: Step) {
        self.step_tab(id, step == Step::Next);
    }

    /// Pins or unpins the tab `id`: pinned, it goes to the end of the pinned tabs; unpinned, to the start of the
    /// others.
    pub(crate) fn set_pinned(&mut self, id: TabId, pinned: bool) {
        let Some(index) = self.index(id) else {
            return;
        };
        if self.tabs[index].pinned == pinned {
            return;
        }
        let mut tab = self.tabs.remove(index);
        tab.pinned = pinned;
        tab.group = None;
        let at = self.pinned_count();
        self.tabs.insert(at, tab);
        self.prune_groups();
    }

    /// Notes the page the tab `id` shows.
    pub(crate) fn set_page(&mut self, id: TabId, page: usize) {
        if let Some(tab) = self.tab_mut(id) {
            tab.page = page;
        }
    }

    /// Notes the view the tab `id` shows (R.9).
    pub(crate) fn set_view(&mut self, id: TabId, view: String) {
        if let Some(tab) = self.tab_mut(id) {
            tab.view = Some(view);
        }
    }

    /// The tab Ctrl+Tab (`Next`) or Ctrl+Shift+Tab goes to from the one shown, in `cycle` order, passing the tabs
    /// collapsed groups hide.
    pub(crate) fn cycle(&self, cycle: Cycle, step: Step) -> Option<TabId> {
        let mut order: Vec<TabId> = match cycle {
            Cycle::Recent => self.recent.clone(),
            Cycle::Strip => self.tabs.iter().map(|tab| tab.id).collect(),
        };
        order.retain(|&id| Some(id) == self.active || !self.hidden(id));
        let len = order.len();
        if len < 2 {
            return None;
        }
        let at = self
            .active
            .and_then(|active| order.iter().position(|&id| id == active))
            .unwrap_or(0);
        let to = match step {
            Step::Next => (at + 1) % len,
            Step::Previous => (at + len - 1) % len,
        };
        Some(order[to])
    }

    /// Whether `id` is currently multi-selected (V.12).
    pub(crate) fn is_selected(&self, id: TabId) -> bool {
        self.selected.contains(&id)
    }

    /// Toggles `id` in the multi-selection list (V.12).
    pub(crate) fn toggle_selected(&mut self, id: TabId) {
        if self.get(id).is_none() {
            return;
        }
        if let Some(pos) = self.selected.iter().position(|&other| other == id) {
            self.selected.remove(pos);
        } else {
            self.selected.push(id);
        }
    }

    /// Browser-style `Ctrl+Click` multi-selection: when starting a new selection on a tab other than
    /// the active one, includes the active tab first so two tabs are immediately selected.
    pub(crate) fn ctrl_toggle_selected(&mut self, id: TabId) {
        if self.get(id).is_none() {
            return;
        }
        if self.selected.is_empty()
            && let Some(active) = self.active
            && active != id
        {
            self.selected.push(active);
        }
        self.toggle_selected(id);
    }

    /// Browser-style `Shift+Click` range selection: selects every tab from the active tab (or the
    /// first selected tab) through `id` inclusive in strip order.
    pub(crate) fn select_range_to(&mut self, id: TabId) {
        let Some(end) = self.index_of(id) else {
            return;
        };
        let anchor = self
            .selected
            .first()
            .copied()
            .or(self.active)
            .and_then(|tab_id| self.index_of(tab_id))
            .unwrap_or(end);
        let (lo, hi) = if anchor <= end {
            (anchor, end)
        } else {
            (end, anchor)
        };
        self.selected = self.tabs[lo..=hi].iter().map(|tab| tab.id).collect();
    }

    /// The currently multi-selected tab ids in selection order (V.12).
    pub(crate) fn selected_ids(&self) -> &[TabId] {
        &self.selected
    }

    /// The currently multi-selected tab ids ordered left-to-right as they appear in the strip.
    pub(crate) fn selected_in_strip_order(&self) -> Vec<TabId> {
        self.tabs
            .iter()
            .filter(|tab| self.selected.contains(&tab.id))
            .map(|tab| tab.id)
            .collect()
    }

    /// The tab ids targeted by a context-menu action on `clicked`: all multi-selected tabs in strip
    /// order when `clicked` is part of a 2+ tab selection, otherwise just `[clicked]`.
    pub(crate) fn target_ids_for(&self, clicked: TabId) -> Vec<TabId> {
        if self.is_selected(clicked) && self.selected.len() >= 2 {
            self.selected_in_strip_order()
        } else if self.get(clicked).is_some() {
            vec![clicked]
        } else {
            Vec::new()
        }
    }

    /// The tab ids targeted by a command-palette workspace transfer: all multi-selected tabs in
    /// strip order when 2+ tabs are selected, otherwise the active tab.
    pub(crate) fn selected_or_active_ids(&self) -> Vec<TabId> {
        if self.selected.len() >= 2 {
            self.selected_in_strip_order()
        } else if let Some(active) = self.active {
            vec![active]
        } else {
            Vec::new()
        }
    }

    /// Takes every tab in `ids` out in the order given, clearing multi-selection when moving a
    /// batch of two or more tabs.
    pub(crate) fn take_many(&mut self, ids: &[TabId]) -> Vec<Closed> {
        let mut taken = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some(closed) = self.take(id) {
                taken.push(closed);
            }
        }
        if ids.len() >= 2 {
            self.clear_selected();
        }
        taken
    }

    /// Returns non-destructive copies of every existing, non-missing tab in `ids` in the order given.
    pub(crate) fn copy_many(&self, ids: &[TabId]) -> Vec<Closed> {
        ids.iter()
            .filter_map(|&id| {
                let tab = self.get(id).filter(|tab| !tab.missing)?;
                Some(Closed {
                    path: tab.path.clone(),
                    page: tab.page,
                    view: tab.view.clone(),
                    pinned: false,
                    index: 0,
                })
            })
            .collect()
    }

    /// Clears multi-selection (V.12).
    pub(crate) fn clear_selected(&mut self) {
        self.selected.clear();
    }

    /// The files open in more than one tab, each with its tabs in strip order.
    pub(crate) fn duplicates(&self) -> Vec<Vec<TabId>> {
        let mut groups: Vec<Vec<&Tab>> = Vec::new();
        for tab in &self.tabs {
            match groups
                .iter_mut()
                .find(|group| same_file(&group[0].path, &tab.path))
            {
                Some(group) => group.push(tab),
                None => groups.push(vec![tab]),
            }
        }
        groups
            .into_iter()
            .filter(|group| group.len() > 1)
            .map(|group| group.into_iter().map(|tab| tab.id).collect())
            .collect()
    }

    fn insert(&mut self, index: usize, path: PathBuf, page: usize, pinned: bool) -> TabId {
        self.next_id += 1;
        let id = TabId(self.next_id);
        let index = if pinned {
            index.min(self.pinned_count())
        } else {
            index.clamp(self.pinned_count(), self.tabs.len())
        };
        let group = if pinned { None } else { self.group_at(index) };
        self.tabs.insert(
            index,
            Tab {
                id,
                path,
                pinned,
                dirty: false,
                page,
                view: None,
                missing: false,
                group,
                color: None,
            },
        );
        self.activate(id);
        id
    }

    /// Closes `doomed`, then shows `shown` (the tab the command was for).
    fn close_all(&mut self, doomed: &[TabId], shown: TabId) {
        for &id in doomed {
            self.close(id);
        }
        self.activate(shown);
    }

    /// The position of the tab `id` in the strip, while it is open.
    pub(crate) fn index_of(&self, id: TabId) -> Option<usize> {
        self.index(id)
    }

    /// Clamps a target strip index for tab `id` to its valid pinned or unpinned section.
    pub(crate) fn clamped_target_index(&self, id: TabId, index: usize) -> Option<usize> {
        let tab = self.get(id)?;
        let pinned = self.pinned_count();
        let last = self.tabs.len().saturating_sub(1);
        if tab.pinned {
            Some(index.min(pinned.saturating_sub(1)))
        } else {
            Some(index.clamp(pinned, last))
        }
    }

    pub(super) fn index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    pub(super) fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned).count()
    }
}

/// A path's last part, or the whole path when it has none.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
}

/// Whether two paths name one file. shortcut: compares the paths as written, ignoring case (Windows); the
/// registry's `FileId` (K.5) is the real identity, to use once tabs hold one.
fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_moved_to_another_pane_keeps_its_page_and_view() {
        let (mut from, ids) = tabs(&["a", "b", "c"]);
        from.set_page(ids[1], 9);
        from.set_view(ids[1], r#"{"page":9,"zoom":2}"#.to_owned());
        from.activate(ids[1]);
        let taken = from.take(ids[1]).expect("the tab");
        assert_eq!(titles(&from), ["a.pdf", "c.pdf"]);
        assert!(from.closed().next().is_none(), "moved, not closed");
        assert_eq!(from.active().map(Tab::title).as_deref(), Some("c.pdf"));
        let (mut to, _) = tabs(&["x"]);
        let id = to.adopt(taken);
        let tab = to.active().expect("shown");
        assert_eq!(tab.id, id);
        assert_eq!((tab.title(), tab.page), ("b.pdf".to_owned(), 9));
        assert_eq!(tab.view.as_deref(), Some(r#"{"page":9,"zoom":2}"#));
    }

    #[test]
    fn a_closing_pane_gives_up_every_tab_the_shown_one_last() {
        let (mut from, ids) = tabs(&["a", "b", "c"]);
        from.activate(ids[0]);
        let taken: Vec<String> = from.take_all().iter().map(Closed::title).collect();
        assert_eq!(taken, ["b.pdf", "c.pdf", "a.pdf"]);
        assert!(from.all().is_empty() && from.active().is_none());
    }

    fn tabs(names: &[&str]) -> (Tabs, Vec<TabId>) {
        let mut tabs = Tabs::default();
        let ids = names
            .iter()
            .map(|name| tabs.open(PathBuf::from(format!("C:/docs/{name}.pdf")), 0))
            .collect();
        (tabs, ids)
    }

    fn titles(tabs: &Tabs) -> Vec<String> {
        tabs.all().iter().map(Tab::title).collect()
    }

    #[test]
    fn closing_shows_the_tab_shown_before_and_reopening_puts_it_back() {
        let (mut tabs, ids) = tabs(&["a", "b", "c"]);
        tabs.activate(ids[0]);
        tabs.activate(ids[2]);
        tabs.set_page(ids[2], 41);
        tabs.close(ids[2]);
        assert_eq!(tabs.active().map(|tab| tab.id), Some(ids[0]));
        let back = tabs.reopen_closed().expect("a closed tab");
        assert_eq!(titles(&tabs), ["a.pdf", "b.pdf", "c.pdf"]);
        assert_eq!(
            tabs.active().map(|tab| (tab.id, tab.page)),
            Some((back, 41))
        );
        assert!(tabs.reopen_closed().is_none());
    }

    #[test]
    fn close_others_and_to_the_right_spare_pinned_tabs() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        tabs.set_pinned(ids[3], true);
        assert_eq!(titles(&tabs), ["d.pdf", "a.pdf", "b.pdf", "c.pdf"]);
        tabs.close_to_the_right(ids[0]);
        assert_eq!(titles(&tabs), ["d.pdf", "a.pdf"]);
        let (mut tabs, ids) = self::tabs(&["a", "b", "c"]);
        tabs.set_pinned(ids[0], true);
        tabs.close_others(ids[2]);
        assert_eq!(titles(&tabs), ["a.pdf", "c.pdf"]);
        assert_eq!(tabs.active().map(|tab| tab.id), Some(ids[2]));
    }

    #[test]
    fn tabs_move_within_their_group() {
        let (mut tabs, ids) = tabs(&["a", "b", "c"]);
        tabs.set_pinned(ids[2], true);
        tabs.move_to(ids[0], 0);
        assert_eq!(
            titles(&tabs),
            ["c.pdf", "a.pdf", "b.pdf"],
            "not before a pinned tab"
        );
        tabs.move_by(ids[0], Step::Next);
        assert_eq!(titles(&tabs), ["c.pdf", "b.pdf", "a.pdf"]);
        tabs.move_to(ids[2], 9);
        assert_eq!(
            titles(&tabs),
            ["c.pdf", "b.pdf", "a.pdf"],
            "pinned stays pinned"
        );
        tabs.set_pinned(ids[2], false);
        tabs.move_to(ids[2], 9);
        assert_eq!(titles(&tabs), ["b.pdf", "a.pdf", "c.pdf"]);
    }

    #[test]
    fn ctrl_tab_follows_recent_use_or_the_strip() {
        let (mut tabs, ids) = tabs(&["a", "b", "c"]);
        tabs.activate(ids[0]);
        // Shown last: a, then c, then b.
        assert_eq!(tabs.cycle(Cycle::Recent, Step::Next), Some(ids[2]));
        assert_eq!(tabs.cycle(Cycle::Recent, Step::Previous), Some(ids[1]));
        assert_eq!(tabs.cycle(Cycle::Strip, Step::Next), Some(ids[1]));
        assert_eq!(tabs.cycle(Cycle::Strip, Step::Previous), Some(ids[2]));
        let (one, _) = self::tabs(&["a"]);
        assert_eq!(one.cycle(Cycle::Recent, Step::Next), None);
    }

    #[test]
    fn duplicates_are_found_and_closed() {
        let (mut tabs, ids) = tabs(&["Report", "notes", "report"]);
        assert_eq!(tabs.duplicates(), vec![vec![ids[0], ids[2]]]);
        tabs.close_duplicates_of(ids[2]);
        assert_eq!(titles(&tabs), ["notes.pdf", "report.pdf"]);
    }

    #[test]
    fn a_closed_tab_is_reopened_by_its_path_and_the_list_is_bounded() {
        let (mut tabs, ids) = tabs(&["a", "b"]);
        tabs.close(ids[0]);
        tabs.close(ids[1]);
        assert!(tabs.active().is_none());
        assert_eq!(
            tabs.closed().map(Closed::title).collect::<Vec<_>>(),
            ["b.pdf", "a.pdf"]
        );
        tabs.reopen(Path::new("C:/docs/a.pdf"))
            .expect("a is closed");
        assert_eq!(titles(&tabs), ["a.pdf"]);
        for i in 0..40 {
            let id = tabs.open(PathBuf::from(format!("{i}.pdf")), 0);
            tabs.close(id);
        }
        assert_eq!(tabs.closed().count(), CLOSED_KEPT);
    }

    #[test]
    fn a_launch_shows_its_files_in_their_tabs_or_new_ones() {
        let mut tabs = Tabs::default();
        let a = tabs.open(PathBuf::from("a.pdf"), 5);
        tabs.open(PathBuf::from("b.pdf"), 0);
        tabs.launch(&[PathBuf::from("a.pdf")], None, |_| None);
        assert_eq!(tabs.active().map(|tab| (tab.id, tab.page)), Some((a, 5)));
        tabs.launch(
            &[PathBuf::from("c.pdf"), PathBuf::from("a.pdf")],
            Some(2),
            |_| None,
        );
        assert_eq!(tabs.all().len(), 3);
        assert_eq!(tabs.active().map(|tab| (tab.id, tab.page)), Some((a, 2)));
        assert_eq!(
            tabs.get(tabs.find(Path::new("c.pdf")).expect("c"))
                .map(|tab| tab.page),
            Some(2)
        );
    }

    #[test]
    fn a_launch_restores_remembered_position_unless_explicit_page_overrides() {
        let mut tabs = Tabs::default();
        let saved_view = r#"{"page":14,"across":0.0,"down":0.5,"fit":"width","zoom":1.25,"layout":"single","paged":false,"rtl":false,"rotation":0}"#;
        let lookup = |p: &Path| {
            if p == Path::new("book.pdf") || p == Path::new("manual.pdf") {
                Some((14, Some(saved_view.to_owned())))
            } else {
                None
            }
        };

        // Without explicit --page, launch restores remembered page and full SavedView JSON.
        tabs.launch(&[PathBuf::from("book.pdf")], None, lookup);
        let book = tabs.active().expect("book tab");
        assert_eq!(book.page, 14);
        assert_eq!(book.view.as_deref(), Some(saved_view));

        // With explicit --page, launch overrides remembered position and starts without stale view.
        tabs.launch(&[PathBuf::from("manual.pdf")], Some(3), lookup);
        let manual = tabs.active().expect("manual tab");
        assert_eq!(manual.page, 3);
        assert_eq!(manual.view, None);
    }

    #[test]
    fn close_to_the_left_spares_pinned_tabs_and_reports_availability() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        tabs.set_pinned(ids[0], true);
        assert!(!tabs.can_close_left(ids[1]));
        assert!(tabs.can_close_left(ids[2]));
        assert!(tabs.can_close_right(ids[2]));
        assert!(tabs.can_close_others(ids[2]));
        tabs.close_to_the_left(ids[2]);
        assert_eq!(titles(&tabs), ["a.pdf", "c.pdf", "d.pdf"]);
        assert_eq!(tabs.active().map(|tab| tab.id), Some(ids[2]));
        assert!(!tabs.can_close_left(ids[2]));
    }

    #[test]
    fn close_all_tabs_spares_pinned_first_then_closes_remaining() {
        let (mut tabs, ids) = tabs(&["a", "b", "c"]);
        tabs.set_pinned(ids[0], true);
        tabs.close_all_tabs();
        assert_eq!(titles(&tabs), ["a.pdf"]);
        tabs.close_all_tabs();
        assert!(tabs.all().is_empty());
        assert!(tabs.active().is_none());
    }

    #[test]
    fn set_tab_color_updates_and_clears_custom_color() {
        let (mut tabs, ids) = tabs(&["a", "b"]);
        assert_eq!(tabs.get(ids[0]).and_then(|t| t.color), None);
        tabs.set_tab_color(ids[0], Some(GroupColor::Blue));
        assert_eq!(
            tabs.get(ids[0]).and_then(|t| t.color),
            Some(GroupColor::Blue)
        );
        assert_eq!(tabs.get(ids[1]).and_then(|t| t.color), None);
        tabs.set_tab_color(ids[0], None);
        assert_eq!(tabs.get(ids[0]).and_then(|t| t.color), None);
    }

    #[test]
    fn move_to_reorders_left_to_right_and_right_to_left() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        tabs.move_to(ids[0], 2);
        assert_eq!(titles(&tabs), ["b.pdf", "c.pdf", "a.pdf", "d.pdf"]);
        assert_eq!(tabs.index_of(ids[0]), Some(2));

        tabs.move_to(ids[3], 0);
        assert_eq!(titles(&tabs), ["d.pdf", "b.pdf", "c.pdf", "a.pdf"]);
        assert_eq!(tabs.index_of(ids[3]), Some(0));

        tabs.move_to(ids[3], 3);
        assert_eq!(titles(&tabs), ["b.pdf", "c.pdf", "a.pdf", "d.pdf"]);
        assert_eq!(tabs.index_of(ids[3]), Some(3));
    }

    #[test]
    fn move_to_reorders_within_pinned_and_clamps_unpinned_sections() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d", "e"]);
        tabs.set_pinned(ids[0], true);
        tabs.set_pinned(ids[1], true);
        assert_eq!(titles(&tabs), ["a.pdf", "b.pdf", "c.pdf", "d.pdf", "e.pdf"]);

        // Pinned tabs reorder among themselves and never spill into the unpinned section.
        tabs.move_to(ids[0], 1);
        assert_eq!(titles(&tabs), ["b.pdf", "a.pdf", "c.pdf", "d.pdf", "e.pdf"]);
        tabs.move_to(ids[1], 10);
        assert_eq!(titles(&tabs), ["a.pdf", "b.pdf", "c.pdf", "d.pdf", "e.pdf"]);
        assert_eq!(tabs.clamped_target_index(ids[1], 10), Some(1));

        // Unpinned tabs never cross into the pinned section and clamp at the strip end.
        tabs.move_to(ids[4], 0);
        assert_eq!(titles(&tabs), ["a.pdf", "b.pdf", "e.pdf", "c.pdf", "d.pdf"]);
        assert_eq!(tabs.index_of(ids[4]), Some(2));
        assert_eq!(tabs.clamped_target_index(ids[4], 0), Some(2));
        assert_eq!(tabs.clamped_target_index(ids[4], 99), Some(4));
        assert_eq!(tabs.clamped_target_index(TabId(999), 0), None);
    }

    #[test]
    fn move_to_respects_group_membership_across_boundaries() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        let group = tabs.new_group(ids[1]).expect("group");
        tabs.step_tab(ids[2], false);
        assert_eq!(tabs.get(ids[1]).and_then(|t| t.group), Some(group));
        assert_eq!(tabs.get(ids[2]).and_then(|t| t.group), Some(group));

        // Dragging an ungrouped tab between two members of a group joins that group.
        tabs.move_to(ids[0], 1);
        assert_eq!(titles(&tabs), ["b.pdf", "a.pdf", "c.pdf", "d.pdf"]);
        assert_eq!(tabs.get(ids[0]).and_then(|t| t.group), Some(group));

        // Reordering within the group keeps membership.
        tabs.move_to(ids[1], 2);
        assert_eq!(titles(&tabs), ["a.pdf", "c.pdf", "b.pdf", "d.pdf"]);
        assert_eq!(tabs.get(ids[1]).and_then(|t| t.group), Some(group));

        // Dragging a grouped tab past an ungrouped tab leaves the group so remaining members stay contiguous.
        tabs.move_to(ids[0], 3);
        assert_eq!(titles(&tabs), ["c.pdf", "b.pdf", "d.pdf", "a.pdf"]);
        assert_eq!(tabs.get(ids[0]).and_then(|t| t.group), None);
        assert_eq!(tabs.get(ids[1]).and_then(|t| t.group), Some(group));
        assert_eq!(tabs.get(ids[2]).and_then(|t| t.group), Some(group));
    }

    #[test]
    fn ctrl_and_shift_selection_select_multiple_tabs_for_split() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        tabs.activate(ids[0]);
        assert!(tabs.selected_ids().is_empty());

        // Ctrl+Click on another tab automatically includes the active tab first.
        tabs.ctrl_toggle_selected(ids[2]);
        assert_eq!(tabs.selected_ids(), &[ids[0], ids[2]]);

        // Ctrl+Click again deselects that tab.
        tabs.ctrl_toggle_selected(ids[2]);
        assert_eq!(tabs.selected_ids(), &[ids[0]]);

        // Shift+Click selects the contiguous range from the anchor to the clicked tab.
        tabs.select_range_to(ids[3]);
        assert_eq!(tabs.selected_ids(), &[ids[0], ids[1], ids[2], ids[3]]);
    }

    #[test]
    fn target_ids_for_and_take_many_move_all_selected_tabs_in_strip_order() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d", "e"]);
        tabs.set_page(ids[0], 3);
        tabs.set_page(ids[2], 7);
        tabs.set_page(ids[4], 11);
        tabs.activate(ids[4]);

        // Ctrl+Click out of strip order: active (e), then c, then a.
        tabs.ctrl_toggle_selected(ids[2]);
        tabs.ctrl_toggle_selected(ids[0]);
        assert_eq!(tabs.selected_ids(), &[ids[4], ids[2], ids[0]]);

        // Right-clicking any selected tab targets all selected tabs in strip order (a, c, e).
        assert_eq!(tabs.target_ids_for(ids[2]), vec![ids[0], ids[2], ids[4]]);
        assert_eq!(tabs.selected_or_active_ids(), vec![ids[0], ids[2], ids[4]]);

        // Right-clicking an unselected tab targets only that single tab.
        assert_eq!(tabs.target_ids_for(ids[1]), vec![ids[1]]);

        // Taking all selected tabs preserves order and pages, clears selection, and leaves b & d.
        let targets = tabs.target_ids_for(ids[2]);
        let moved = tabs.take_many(&targets);
        let moved_pages: Vec<_> = moved.iter().map(|t| (t.title(), t.page)).collect();
        assert_eq!(
            moved_pages,
            vec![
                ("a.pdf".to_owned(), 3),
                ("c.pdf".to_owned(), 7),
                ("e.pdf".to_owned(), 11),
            ]
        );
        assert!(tabs.selected_ids().is_empty());
        assert_eq!(titles(&tabs), ["b.pdf", "d.pdf"]);
        assert!(tabs.active().is_some());
    }

    #[test]
    fn shift_range_selection_and_copy_many_preserve_strip_order() {
        let (mut tabs, ids) = tabs(&["a", "b", "c", "d"]);
        tabs.activate(ids[3]);
        tabs.set_page(ids[1], 2);
        tabs.set_page(ids[2], 4);
        tabs.set_page(ids[3], 6);

        // Backwards Shift+Click from d to b selects b, c, d in strip order.
        tabs.select_range_to(ids[1]);
        assert_eq!(tabs.target_ids_for(ids[1]), vec![ids[1], ids[2], ids[3]]);

        let copies = tabs.copy_many(&tabs.selected_or_active_ids());
        let copied_pages: Vec<_> = copies.iter().map(|t| (t.title(), t.page)).collect();
        assert_eq!(
            copied_pages,
            vec![
                ("b.pdf".to_owned(), 2),
                ("c.pdf".to_owned(), 4),
                ("d.pdf".to_owned(), 6),
            ]
        );
        // Originals remain intact.
        assert_eq!(titles(&tabs), ["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
    }

    #[test]
    fn set_dirty_matching_reports_whether_any_tab_changed() {
        let (mut tabs, ids) = tabs(&["a", "b"]);
        let is_a = |path: &Path| path == Path::new("C:/docs/a.pdf");

        assert!(tabs.set_dirty_matching(is_a, true));
        assert!(tabs.get(ids[0]).is_some_and(|tab| tab.dirty));
        assert!(tabs.get(ids[1]).is_some_and(|tab| !tab.dirty));

        // Marking an already-dirty tab dirty again must report no change.
        assert!(!tabs.set_dirty_matching(is_a, true));

        // A predicate matching no tab reports no change.
        assert!(!tabs.set_dirty_matching(|path| path == Path::new("C:/docs/z.pdf"), true));

        // Clearing back to clean reports a change once, then no change when repeated.
        assert!(tabs.set_dirty_matching(is_a, false));
        assert!(tabs.get(ids[0]).is_some_and(|tab| !tab.dirty));
        assert!(!tabs.set_dirty_matching(is_a, false));
    }
}
