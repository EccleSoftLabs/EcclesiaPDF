//! Which keys run which command (plan K.16): the command table's defaults, with the user's own over them.
//!
//! The user's keys live in `settings.toml`, one table per command they change:
//!
//! ```toml
//! [shortcuts."go.to_page"]
//! keys = ["mod+alt+g"]   # anywhere in the window
//! page_keys = []         # while the pages have the keyboard: none
//! ```
//!
//! A list replaces that command's defaults of the same kind; `[]` unbinds them. A key two commands claim goes to the one
//! the user set, else to the earlier row. Keys that cannot be bound (not a key, or one the platform keeps, such as F11)
//! and names that are no command are reported in the log, never bound. An edit of the file takes effect at once.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use nsh_core::keymap::{Keystroke, apple_keys};
use nsh_core::platform::Os;
use nsh_core::prelude::*;

use crate::commands::{COMMANDS, Command, CommandId};
use crate::settings;

/// The settings table that holds the user's keys.
const SETTINGS_KEY: &str = "shortcuts";

/// Where a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    /// Anywhere in the window, unless a text field uses the key.
    Window,
    /// Only while the pages have the keyboard focus; elsewhere the key goes on to what has it (an arrow key moves
    /// through a list).
    Page,
}

/// One key bound to one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    /// What it runs.
    pub(crate) id: CommandId,
    /// The key, as NSH's keymap writes it (`mod+shift+l`).
    pub(crate) keys: String,
    /// Where it works.
    pub(crate) scope: Scope,
}

/// Why something the user wrote was not bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Problem {
    /// `[shortcuts."name"]` names no command.
    UnknownCommand(String),
    /// A command's entry is not a table of key lists.
    NotKeyLists(&'static str),
    /// A key that is no key, or one the platform keeps for itself.
    BadKey {
        command: &'static str,
        keys: String,
        why: String,
    },
    /// Two commands claim one key; the first keeps it.
    Conflict {
        keys: String,
        kept: &'static str,
        dropped: &'static str,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCommand(name) => write!(f, "no command is named {name:?}"),
            Self::NotKeyLists(name) => write!(
                f,
                "{name:?} should hold `keys` and `page_keys`, lists of keys"
            ),
            Self::BadKey { command, keys, why } => {
                write!(f, "{keys:?} for {command:?} cannot be bound: {why}")
            }
            Self::Conflict {
                keys,
                kept,
                dropped,
            } => write!(f, "{keys:?} runs {kept:?}, not {dropped:?} too"),
        }
    }
}

/// A command's keys of both kinds, the user's where they gave them.
#[derive(Debug, Default)]
struct Chosen {
    keys: Option<Vec<String>>,
    page_keys: Option<Vec<String>>,
}

/// Every key the app binds, and what was not bound.
#[derive(Debug)]
pub(crate) struct Keymap {
    bindings: Vec<Binding>,
    problems: Vec<Problem>,
}

impl Keymap {
    /// Resolves `commands`' default keys with the user's `overrides` (the `shortcuts` table) over them, for `os`, with
    /// Apple's key names (`mod` is Command) or not.
    pub(crate) fn new(
        commands: &[Command],
        overrides: Option<&toml::Table>,
        os: Os,
        apple: bool,
    ) -> Self {
        let mut problems = Vec::new();
        let chosen = overrides.map_or_else(HashMap::new, |table| {
            user_keys(commands, table, &mut problems)
        });
        // The user's commands go first, so their keys win.
        let (users, defaults): (Vec<&Command>, Vec<&Command>) =
            commands.iter().partition(|c| chosen.contains_key(c.name));
        let mut bindings = Vec::new();
        let mut taken: HashMap<Keystroke, &'static str> = HashMap::new();
        for command in users.into_iter().chain(defaults) {
            let user = chosen.get(command.name);
            let window = user.and_then(|u| u.keys.as_deref());
            let page = user.and_then(|u| u.page_keys.as_deref());
            let window = window.map_or_else(|| owned(command.keys), <[String]>::to_vec);
            let page = page.map_or_else(|| owned(command.page_keys), <[String]>::to_vec);
            let wanted = window
                .into_iter()
                .map(|k| (k, Scope::Window))
                .chain(page.into_iter().map(|k| (k, Scope::Page)));
            for (keys, scope) in wanted {
                let stroke = match Keystroke::parse_with(&keys, apple) {
                    Ok(stroke) => stroke,
                    Err(error) => {
                        problems.push(Problem::BadKey {
                            command: command.name,
                            keys,
                            why: error.to_string(),
                        });
                        continue;
                    }
                };
                if let Some(why) = stroke.reserved(os) {
                    problems.push(Problem::BadKey {
                        command: command.name,
                        keys,
                        why: why.to_owned(),
                    });
                    continue;
                }
                match taken.get(&stroke) {
                    // The same key twice for one command (`mod+=` and `mod+plus`) binds once.
                    Some(&kept) if kept == command.name => {}
                    Some(&kept) => problems.push(Problem::Conflict {
                        keys,
                        kept,
                        dropped: command.name,
                    }),
                    None => {
                        taken.insert(stroke, command.name);
                        bindings.push(Binding {
                            id: command.id,
                            keys,
                            scope,
                        });
                    }
                }
            }
        }
        Self { bindings, problems }
    }

    /// Every key bound.
    pub(crate) fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// What the user wrote that was not bound.
    pub(crate) fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The key hints show for `id`: its first window key, else its first page key.
    pub(crate) fn first_keys(&self, id: CommandId) -> Option<&str> {
        let first = |scope| {
            self.bindings
                .iter()
                .find(|b| b.id == id && b.scope == scope)
        };
        first(Scope::Window)
            .or_else(|| first(Scope::Page))
            .map(|b| b.keys.as_str())
    }
}

/// The app's keys for the settings now. They are resolved again only when the user's keys change, which also logs
/// their problems once.
pub(crate) fn current() -> Arc<Keymap> {
    static CACHE: Mutex<Option<(Option<toml::Table>, Arc<Keymap>)>> = Mutex::new(None);
    let overrides = settings::shared().table(SETTINGS_KEY).cloned();
    let mut cache = CACHE.lock().expect("keymap lock poisoned");
    match &*cache {
        Some((seen, keymap)) if *seen == overrides => return Arc::clone(keymap),
        _ => {}
    }
    let os = try_os().unwrap_or(Os::Windows);
    let apple = try_apple_keys().unwrap_or_else(|| apple_keys(os, false));
    let keymap = Arc::new(Keymap::new(COMMANDS, overrides.as_ref(), os, apple));
    for problem in keymap.problems() {
        log::warn!("settings.toml [{SETTINGS_KEY}]: {problem}");
    }
    *cache = Some((overrides, Arc::clone(&keymap)));
    keymap
}

/// Returns whether the user has a custom override for `command_name` in `[shortcuts]`.
pub(crate) fn is_user_customized(settings: &settings::Settings, command_name: &str) -> bool {
    settings
        .table(SETTINGS_KEY)
        .is_some_and(|table| table.contains_key(command_name))
}

/// Assigns a single shortcut `key` (or unbinds when `key` is `None`) for `command_name` in
/// `settings.toml`'s `[shortcuts]` table.
pub(crate) fn set_command_shortcut(
    settings: &mut settings::Settings,
    command_name: &str,
    scope: Scope,
    key: Option<&str>,
) {
    let mut root = settings.table(SETTINGS_KEY).cloned().unwrap_or_default();
    let mut entry = toml::Table::new();
    let window_list: Vec<toml::Value> = match (scope, key) {
        (Scope::Window, Some(k)) => vec![toml::Value::String(k.to_owned())],
        _ => Vec::new(),
    };
    let page_list: Vec<toml::Value> = match (scope, key) {
        (Scope::Page, Some(k)) => vec![toml::Value::String(k.to_owned())],
        _ => Vec::new(),
    };
    entry.insert("keys".to_owned(), toml::Value::Array(window_list));
    entry.insert("page_keys".to_owned(), toml::Value::Array(page_list));
    root.insert(command_name.to_owned(), toml::Value::Table(entry));
    settings.set_value(SETTINGS_KEY, Some(toml::Value::Table(root)));
}

/// Assigns `key` at `scope` to `command_name` in `settings.toml`'s `[shortcuts]` table,
/// first removing any conflicting binding of the same keystroke from every other command
/// (both user-customized commands and factory-default commands) so `Keymap::new` produces
/// zero conflicts.
pub(crate) fn assign_command_shortcut(
    settings: &mut settings::Settings,
    command_name: &str,
    scope: Scope,
    key: &str,
) {
    let os = try_os().unwrap_or(Os::Windows);
    let apple = try_apple_keys().unwrap_or_else(|| apple_keys(os, false));
    assign_command_shortcut_with(settings, COMMANDS, command_name, scope, key, apple);
}

fn assign_command_shortcut_with(
    settings: &mut settings::Settings,
    commands: &[Command],
    command_name: &str,
    scope: Scope,
    key: &str,
    apple: bool,
) {
    let mut root = settings.table(SETTINGS_KEY).cloned().unwrap_or_default();
    if let Ok(wanted) = Keystroke::parse_with(key, apple) {
        for cmd in commands {
            if cmd.name == command_name {
                continue;
            }
            let existing_entry = root.get(cmd.name).and_then(toml::Value::as_table);
            let win_keys = existing_entry
                .and_then(|t| t.get("keys"))
                .and_then(strings)
                .unwrap_or_else(|| owned(cmd.keys));
            let page_keys = existing_entry
                .and_then(|t| t.get("page_keys"))
                .and_then(strings)
                .unwrap_or_else(|| owned(cmd.page_keys));

            let filtered_win: Vec<String> = win_keys
                .iter()
                .filter(|k| Keystroke::parse_with(k, apple).ok() != Some(wanted))
                .cloned()
                .collect();
            let filtered_page: Vec<String> = page_keys
                .iter()
                .filter(|k| Keystroke::parse_with(k, apple).ok() != Some(wanted))
                .cloned()
                .collect();

            let win_changed = filtered_win.len() != win_keys.len();
            let page_changed = filtered_page.len() != page_keys.len();
            if win_changed || page_changed {
                let mut entry = existing_entry.cloned().unwrap_or_default();
                if win_changed {
                    entry.insert(
                        "keys".to_owned(),
                        toml::Value::Array(
                            filtered_win.into_iter().map(toml::Value::String).collect(),
                        ),
                    );
                }
                if page_changed {
                    entry.insert(
                        "page_keys".to_owned(),
                        toml::Value::Array(
                            filtered_page.into_iter().map(toml::Value::String).collect(),
                        ),
                    );
                }
                root.insert(cmd.name.to_owned(), toml::Value::Table(entry));
            }
        }
    }

    let mut entry = toml::Table::new();
    let window_list: Vec<toml::Value> = match scope {
        Scope::Window => vec![toml::Value::String(key.to_owned())],
        Scope::Page => Vec::new(),
    };
    let page_list: Vec<toml::Value> = match scope {
        Scope::Page => vec![toml::Value::String(key.to_owned())],
        Scope::Window => Vec::new(),
    };
    entry.insert("keys".to_owned(), toml::Value::Array(window_list));
    entry.insert("page_keys".to_owned(), toml::Value::Array(page_list));
    root.insert(command_name.to_owned(), toml::Value::Table(entry));
    settings.set_value(SETTINGS_KEY, Some(toml::Value::Table(root)));
}

/// Chooses the appropriate [`Scope`] for a newly assigned shortcut string.
///
/// Unmodified and Shift-only keys that edit text (letters, digits, punctuation, Space, Enter,
/// arrows, Backspace, Delete, etc.) are scoped to [`Scope::Page`] so they never hijack typing
/// in Find, Settings, or dialog inputs; modifier chords (`Ctrl`/`Cmd`/`Alt`) and function keys
/// (`F1`–`F24`) are scoped to [`Scope::Window`].
pub(crate) fn preferred_scope(candidate: &str) -> Scope {
    let os = try_os().unwrap_or(Os::Windows);
    let apple = try_apple_keys().unwrap_or_else(|| apple_keys(os, false));
    preferred_scope_with(candidate, apple)
}

fn preferred_scope_with(candidate: &str, apple: bool) -> Scope {
    match Keystroke::parse_with(candidate, apple) {
        Ok(stroke)
            if !stroke.modifiers.ctrl
                && !stroke.modifiers.alt
                && !stroke.modifiers.cmd
                && stroke.edits_text() =>
        {
            Scope::Page
        }
        _ => Scope::Window,
    }
}

/// Removes any user override for `command_name`, restoring its factory default shortcut(s).
pub(crate) fn reset_command_shortcut(settings: &mut settings::Settings, command_name: &str) {
    let Some(mut root) = settings.table(SETTINGS_KEY).cloned() else {
        return;
    };
    if root.remove(command_name).is_none() {
        return;
    }
    let next = (!root.is_empty()).then_some(toml::Value::Table(root));
    settings.set_value(SETTINGS_KEY, next);
}

/// Returns the label localization key of another command that already claims `candidate`, if any.
pub(crate) fn conflict_for(
    keymap: &Keymap,
    command_id: CommandId,
    candidate: &str,
) -> Option<&'static str> {
    let os = try_os().unwrap_or(Os::Windows);
    let apple = try_apple_keys().unwrap_or_else(|| apple_keys(os, false));
    let wanted = Keystroke::parse_with(candidate, apple).ok()?;
    let existing = keymap.bindings().iter().find(|b| {
        b.id != command_id && Keystroke::parse_with(&b.keys, apple).ok() == Some(wanted)
    })?;
    COMMANDS
        .iter()
        .find(|c| c.id == existing.id)
        .map(|c| c.label)
}

/// Validates whether `candidate` is a legal, non-reserved keybinding on the current OS.
pub(crate) fn validate_shortcut(candidate: &str) -> Result<(), String> {
    let os = try_os().unwrap_or(Os::Windows);
    let apple = try_apple_keys().unwrap_or_else(|| apple_keys(os, false));
    let stroke = Keystroke::parse_with(candidate, apple).map_err(|e| e.to_string())?;
    if let Some(why) = stroke.reserved(os) {
        return Err(why.to_owned());
    }
    Ok(())
}

/// Converts a live NSH [`KeyEvent`] into a canonical keymap string (e.g. `"mod+shift+k"`, `"f7"`,
/// `"alt+left"`), returning `None` for bare modifier presses or unsupported keys.
pub(crate) fn key_event_to_shortcut(ev: &KeyEvent) -> Option<String> {
    let raw_key = ev.key.as_str();
    if matches!(
        raw_key,
        "" | "Unidentified"
            | "Control"
            | "Shift"
            | "Alt"
            | "Meta"
            | "OS"
            | "Super"
            | "AltGraph"
            | "CapsLock"
            | "NumLock"
            | "ScrollLock"
            | "Dead"
            | "Process"
    ) {
        return None;
    }

    let key_part = canonical_key_name(raw_key, ev.code.as_str())?;
    let apple =
        try_apple_keys().unwrap_or_else(|| apple_keys(try_os().unwrap_or(Os::Windows), false));
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if apple {
        if ev.modifiers.cmd {
            parts.push("mod".to_owned());
        }
        if ev.modifiers.ctrl {
            parts.push("ctrl".to_owned());
        }
    } else {
        if ev.modifiers.ctrl {
            parts.push("mod".to_owned());
        }
        if ev.modifiers.cmd {
            parts.push("cmd".to_owned());
        }
    }
    if ev.modifiers.alt {
        parts.push("alt".to_owned());
    }
    if ev.modifiers.shift {
        parts.push("shift".to_owned());
    }
    parts.push(key_part);
    Some(parts.join("+"))
}

/// Normalizes a DOM logical key + physical code into NSH `Keystroke::parse` spelling.
fn canonical_key_name(key: &str, code: &str) -> Option<String> {
    // Prefer physical DOM `code` for Latin letters, digits, numpad keys, and US punctuation so
    // shifted strokes like `Ctrl+Shift+1` or `Ctrl+Shift+/` produce `mod+shift+1` / `mod+shift+/`.
    if let Some(rest) = code.strip_prefix("Key")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_alphabetic()
    {
        return Some(rest.to_ascii_lowercase());
    }
    if let Some(rest) = code.strip_prefix("Digit")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        return Some(rest.to_owned());
    }
    if let Some(rest) = code.strip_prefix("Numpad")
        && rest.len() == 1
        && rest.as_bytes()[0].is_ascii_digit()
    {
        return Some(rest.to_owned());
    }
    match code {
        "Minus" | "NumpadSubtract" => return Some("-".to_owned()),
        "Equal" => return Some("=".to_owned()),
        "NumpadAdd" => return Some("plus".to_owned()),
        "NumpadDecimal" => return Some(".".to_owned()),
        "NumpadDivide" => return Some("/".to_owned()),
        "NumpadEnter" => return Some("enter".to_owned()),
        // NSH's `Keystroke::parse_with` has no standalone `*` key (it requires `shift+8`).
        "NumpadMultiply" => return None,
        "BracketLeft" => return Some("[".to_owned()),
        "BracketRight" => return Some("]".to_owned()),
        "Backslash" => return Some("\\".to_owned()),
        "Semicolon" => return Some(";".to_owned()),
        "Quote" => return Some("'".to_owned()),
        "Backquote" => return Some("`".to_owned()),
        "Comma" => return Some(",".to_owned()),
        "Period" => return Some(".".to_owned()),
        "Slash" => return Some("/".to_owned()),
        "Space" => return Some("space".to_owned()),
        _ => {}
    }

    let named = match key {
        " " => "space",
        "+" => "plus",
        "Enter" => "enter",
        "Escape" => "escape",
        "Tab" => "tab",
        "Backspace" => "backspace",
        "Delete" => "delete",
        "Insert" => "insert",
        "ArrowUp" | "Up" => "up",
        "ArrowDown" | "Down" => "down",
        "ArrowLeft" | "Left" => "left",
        "ArrowRight" | "Right" => "right",
        "Home" => "home",
        "End" => "end",
        "PageUp" => "pageup",
        "PageDown" => "pagedown",
        other => {
            if let Some(num) = other.strip_prefix('F').or_else(|| other.strip_prefix('f'))
                && let Ok(n) = num.parse::<u8>()
                && (1..=24).contains(&n)
            {
                return Some(format!("f{n}"));
            }
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next())
                && ch.is_ascii_graphic()
            {
                let lowered = ch.to_ascii_lowercase().to_string();
                // Reject shifted punctuation (e.g. `*`, `!`, `?`) that NSH `Keystroke::parse_with`
                // cannot represent without an unshifted base key.
                if Keystroke::parse_with(&lowered, false).is_ok() {
                    return Some(lowered);
                }
            }
            return None;
        }
    };
    Some(named.to_owned())
}

fn owned(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|&k| k.to_owned()).collect()
}

/// The user's key lists by command name; entries that are not are reported.
fn user_keys(
    commands: &[Command],
    table: &toml::Table,
    problems: &mut Vec<Problem>,
) -> HashMap<&'static str, Chosen> {
    let mut chosen = HashMap::new();
    for (name, entry) in table {
        let Some(command) = commands.iter().find(|c| c.name == name) else {
            problems.push(Problem::UnknownCommand(name.clone()));
            continue;
        };
        let lists = entry.as_table().and_then(|entry| {
            let list = |field| match entry.get(field) {
                None => Some(None),
                Some(value) => strings(value).map(Some),
            };
            let known = entry.keys().all(|k| k == "keys" || k == "page_keys");
            known.then_some(())?;
            Some(Chosen {
                keys: list("keys")?,
                page_keys: list("page_keys")?,
            })
        });
        match lists {
            Some(lists) => {
                chosen.insert(command.name, lists);
            }
            None => problems.push(Problem::NotKeyLists(command.name)),
        }
    }
    chosen
}

/// `value` as a list of strings, if it is one.
fn strings(value: &toml::Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(overrides: &str) -> Keymap {
        let table: toml::Table = overrides.parse().expect("valid toml");
        Keymap::new(COMMANDS, Some(&table), Os::Windows, false)
    }

    fn runs(keymap: &Keymap, keys: &str) -> Option<CommandId> {
        keymap
            .bindings()
            .iter()
            .find(|b| b.keys == keys)
            .map(|b| b.id)
    }

    #[test]
    fn the_defaults_bind_with_no_problem_on_any_platform() {
        for (os, apple) in [(Os::Windows, false), (Os::MacOs, true), (Os::Linux, false)] {
            let keymap = Keymap::new(COMMANDS, None, os, apple);
            assert_eq!(keymap.problems(), [], "{os:?}");
            let defaults: usize = COMMANDS
                .iter()
                .map(|c| c.keys.len() + c.page_keys.len())
                .sum();
            assert_eq!(keymap.bindings().len(), defaults, "{os:?}");
        }
    }

    #[test]
    fn a_users_key_wins_over_a_default_and_an_empty_list_unbinds() {
        let keymap = keymap(
            r#"
            ["go.to_page"]
            keys = ["mod+k"]
            page_keys = []
            "#,
        );
        assert_eq!(runs(&keymap, "mod+k"), Some(CommandId::GoToPage));
        assert_eq!(runs(&keymap, "mod+g"), None);
        assert_eq!(runs(&keymap, "g"), None);
        assert_eq!(
            runs(&keymap, "mod+shift+p"),
            Some(CommandId::OpenPalette),
            "the palette keeps its other key"
        );
        assert_eq!(
            keymap.problems(),
            [Problem::Conflict {
                keys: "mod+k".into(),
                kept: "go.to_page",
                dropped: "palette.open",
            }]
        );
        assert_eq!(
            keymap.first_keys(CommandId::OpenPalette),
            Some("mod+shift+p")
        );
    }

    #[test]
    fn a_command_without_window_keys_shows_its_page_key() {
        let keymap = keymap("");
        assert_eq!(keymap.first_keys(CommandId::LeaveModes), Some("escape"));
        assert_eq!(keymap.first_keys(CommandId::GoToPage), Some("mod+g"));
    }

    #[test]
    fn what_cannot_be_bound_is_reported_not_bound() {
        let keymap = keymap(
            r#"
            ["view.sidebar"]
            keys = ["f11", "mod+nokey", "f12"]
            ["no.such_command"]
            keys = ["mod+alt+shift+9"]
            ["view.inspector"]
            keys = "mod+i"
            ["view.theme"]
            key = ["t"]
            "#,
        );
        assert_eq!(runs(&keymap, "f12"), Some(CommandId::ToggleSidebar));
        assert_eq!(runs(&keymap, "f11"), None);
        assert_eq!(runs(&keymap, "mod+alt+shift+9"), None);
        assert_eq!(runs(&keymap, "mod+alt+b"), Some(CommandId::ToggleInspector));
        let problems = keymap.problems();
        assert_eq!(problems.len(), 5, "{problems:?}");
        assert!(problems.contains(&Problem::UnknownCommand("no.such_command".into())));
        assert!(problems.contains(&Problem::NotKeyLists("view.inspector")));
        assert!(problems.contains(&Problem::NotKeyLists("view.theme")));
        let bad: Vec<&str> = problems
            .iter()
            .filter_map(|p| match p {
                Problem::BadKey { keys, .. } => Some(keys.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(bad, ["f11", "mod+nokey"]);
    }

    #[test]
    fn no_two_commands_claim_the_same_scope_and_keystroke_on_any_platform() {
        use std::collections::HashSet;

        for (os, apple) in [(Os::Windows, false), (Os::MacOs, true), (Os::Linux, false)] {
            let keymap = Keymap::new(COMMANDS, None, os, apple);
            assert_eq!(keymap.problems(), [], "{os:?}");
            let mut by_scope: HashSet<(Scope, Keystroke)> = HashSet::new();
            let mut global: HashSet<Keystroke> = HashSet::new();
            for binding in keymap.bindings() {
                let stroke = Keystroke::parse_with(&binding.keys, apple)
                    .expect("default keystroke parses cleanly");
                assert!(
                    by_scope.insert((binding.scope, stroke)),
                    "duplicate ({:?}, {:?}) on {os:?}",
                    binding.scope,
                    binding.keys
                );
                assert!(
                    global.insert(stroke),
                    "cross-scope duplicate {:?} on {os:?}",
                    binding.keys
                );
            }
        }
    }

    #[test]
    fn sumatrapdf_enhanced_shortcuts_resolve_to_expected_commands() {
        use ecclesia_features::modes::Mode;

        use crate::bookmarks::BookmarkAction;
        use crate::find::FindAction;
        use crate::outline::OutlineAction;
        use crate::panes::PaneAction;
        use crate::tabs::{Action as TabAction, Step};

        let expected: &[(&str, Scope, CommandId)] = &[
            // Navigation & scrolling
            ("down", Scope::Page, CommandId::Canvas("lineDown")),
            ("j", Scope::Page, CommandId::Canvas("lineDown")),
            ("up", Scope::Page, CommandId::Canvas("lineUp")),
            ("k", Scope::Page, CommandId::Canvas("lineUp")),
            ("left", Scope::Page, CommandId::Canvas("stepLeft")),
            ("h", Scope::Page, CommandId::Canvas("stepLeft")),
            ("shift+left", Scope::Page, CommandId::Canvas("stepLeft")),
            ("right", Scope::Page, CommandId::Canvas("stepRight")),
            ("l", Scope::Page, CommandId::Canvas("stepRight")),
            ("shift+right", Scope::Page, CommandId::Canvas("stepRight")),
            ("pagedown", Scope::Window, CommandId::Canvas("screenDown")),
            ("enter", Scope::Page, CommandId::Canvas("screenDown")),
            ("n", Scope::Page, CommandId::Canvas("screenDown")),
            ("mod+down", Scope::Page, CommandId::Canvas("screenDown")),
            ("shift+down", Scope::Page, CommandId::Canvas("screenDown")),
            ("space", Scope::Page, CommandId::Canvas("autoScrollPause")),
            ("pageup", Scope::Window, CommandId::Canvas("screenUp")),
            ("shift+space", Scope::Page, CommandId::Canvas("screenUp")),
            ("shift+enter", Scope::Page, CommandId::Canvas("screenUp")),
            ("p", Scope::Page, CommandId::Canvas("screenUp")),
            ("mod+up", Scope::Page, CommandId::Canvas("screenUp")),
            ("shift+up", Scope::Page, CommandId::Canvas("screenUp")),
            ("mod+home", Scope::Window, CommandId::Canvas("firstPage")),
            ("home", Scope::Page, CommandId::Canvas("firstPage")),
            ("mod+end", Scope::Window, CommandId::Canvas("lastPage")),
            ("end", Scope::Page, CommandId::Canvas("lastPage")),
            ("mod+g", Scope::Window, CommandId::GoToPage),
            ("g", Scope::Page, CommandId::GoToPage),
            ("shift+g", Scope::Page, CommandId::GoToPage),
            ("alt+left", Scope::Window, CommandId::Canvas("historyBack")),
            ("backspace", Scope::Page, CommandId::Canvas("historyBack")),
            (
                "alt+right",
                Scope::Window,
                CommandId::Canvas("historyForward"),
            ),
            (
                "shift+backspace",
                Scope::Page,
                CommandId::Canvas("historyForward"),
            ),
            // Zoom & fit
            ("mod+plus", Scope::Window, CommandId::Canvas("zoomIn")),
            ("mod+=", Scope::Window, CommandId::Canvas("zoomIn")),
            ("plus", Scope::Page, CommandId::Canvas("zoomIn")),
            ("=", Scope::Page, CommandId::Canvas("zoomIn")),
            ("shift+plus", Scope::Page, CommandId::Canvas("zoomIn")),
            ("mod+minus", Scope::Window, CommandId::Canvas("zoomOut")),
            ("minus", Scope::Page, CommandId::Canvas("zoomOut")),
            ("mod+0", Scope::Window, CommandId::Canvas("fitPage")),
            ("z", Scope::Page, CommandId::Canvas("toggleZoom")),
            ("mod+1", Scope::Window, CommandId::Canvas("actualSize")),
            ("mod+2", Scope::Window, CommandId::Canvas("fitWidth")),
            ("mod+3", Scope::Window, CommandId::Canvas("fitHeight")),
            ("mod+4", Scope::Window, CommandId::Canvas("zoomToSelection")),
            ("mod+y", Scope::Window, CommandId::CustomZoom),
            // Layout, view & presentation
            ("mod+6", Scope::Window, CommandId::Canvas("layoutSingle")),
            ("mod+7", Scope::Window, CommandId::Canvas("layoutFacing")),
            ("mod+8", Scope::Window, CommandId::Canvas("layoutBook")),
            ("c", Scope::Page, CommandId::Canvas("toggleContinuous")),
            (
                "mod+shift+minus",
                Scope::Window,
                CommandId::Canvas("rotateAnticlockwise"),
            ),
            ("[", Scope::Page, CommandId::Canvas("rotateAnticlockwise")),
            (
                "mod+shift+plus",
                Scope::Window,
                CommandId::Canvas("rotateClockwise"),
            ),
            ("]", Scope::Page, CommandId::Canvas("rotateClockwise")),
            ("mod+shift+l", Scope::Window, CommandId::ToggleFullScreen),
            ("f", Scope::Page, CommandId::ToggleFullScreen),
            ("f5", Scope::Window, CommandId::Mode(Mode::Present)),
            ("mod+l", Scope::Window, CommandId::Mode(Mode::Present)),
            ("shift+f11", Scope::Window, CommandId::Mode(Mode::Present)),
            ("b", Scope::Page, CommandId::PresentBlankBlack),
            (".", Scope::Page, CommandId::PresentBlankBlack),
            ("w", Scope::Page, CommandId::PresentBlankWhite),
            ("f7", Scope::Window, CommandId::Canvas("toggleFocus")),
            ("f8", Scope::Window, CommandId::ToggleToolbar),
            ("f9", Scope::Window, CommandId::ToggleMenuBar),
            ("f12", Scope::Window, CommandId::ToggleSidebar),
            ("shift+f12", Scope::Window, CommandId::ToggleOutline),
            ("mod+alt+b", Scope::Window, CommandId::ToggleInspector),
            ("shift+i", Scope::Page, CommandId::ToggleDocumentColors),
            (
                "mod+shift+h",
                Scope::Window,
                CommandId::Canvas("toggleAutoScroll"),
            ),
            ("escape", Scope::Page, CommandId::LeaveModes),
            (
                "f6",
                Scope::Window,
                CommandId::Pane(PaneAction::Cycle(Step::Next)),
            ),
            (
                "shift+f6",
                Scope::Window,
                CommandId::Pane(PaneAction::Cycle(Step::Previous)),
            ),
            // Files & tabs
            ("mod+o", Scope::Window, CommandId::OpenFile),
            (
                "mod+shift+right",
                Scope::Window,
                CommandId::OpenNextInFolder,
            ),
            ("mod+shift+left", Scope::Window, CommandId::OpenPrevInFolder),
            ("f2", Scope::Page, CommandId::RenameFile),
            ("mod+s", Scope::Window, CommandId::Save),
            ("mod+shift+s", Scope::Window, CommandId::SaveAs),
            ("mod+r", Scope::Window, CommandId::ReloadDocument),
            ("mod+d", Scope::Window, CommandId::DocumentProperties),
            ("alt+enter", Scope::Window, CommandId::DocumentProperties),
            ("mod+shift+n", Scope::Window, CommandId::NewWindow),
            ("mod+p", Scope::Window, CommandId::Print),
            ("mod+w", Scope::Window, CommandId::Tab(TabAction::Close)),
            ("mod+f4", Scope::Window, CommandId::Tab(TabAction::Close)),
            (
                "mod+shift+t",
                Scope::Window,
                CommandId::Tab(TabAction::ReopenClosed),
            ),
            (
                "ctrl+tab",
                Scope::Window,
                CommandId::Tab(TabAction::Cycle(Step::Next)),
            ),
            (
                "ctrl+pagedown",
                Scope::Window,
                CommandId::Tab(TabAction::Cycle(Step::Next)),
            ),
            (
                "ctrl+shift+tab",
                Scope::Window,
                CommandId::Tab(TabAction::Cycle(Step::Previous)),
            ),
            (
                "ctrl+pageup",
                Scope::Window,
                CommandId::Tab(TabAction::Cycle(Step::Previous)),
            ),
            (
                "ctrl+shift+pageup",
                Scope::Window,
                CommandId::Tab(TabAction::Move(Step::Previous)),
            ),
            (
                "ctrl+shift+pagedown",
                Scope::Window,
                CommandId::Tab(TabAction::Move(Step::Next)),
            ),
            // Search, bookmarks, palette & help
            ("mod+f", Scope::Window, CommandId::Find(FindAction::Open)),
            ("/", Scope::Page, CommandId::Find(FindAction::Open)),
            ("f3", Scope::Window, CommandId::Find(FindAction::Next)),
            ("mod+f3", Scope::Window, CommandId::Find(FindAction::Next)),
            (
                "shift+f3",
                Scope::Window,
                CommandId::Find(FindAction::Previous),
            ),
            (
                "mod+shift+f3",
                Scope::Window,
                CommandId::Find(FindAction::Previous),
            ),
            (
                "mod+b",
                Scope::Window,
                CommandId::Outline(OutlineAction::Add),
            ),
            (
                "mod+alt+d",
                Scope::Window,
                CommandId::Bookmark(BookmarkAction::Add),
            ),
            ("mod+k", Scope::Window, CommandId::OpenPalette),
            ("mod+shift+p", Scope::Window, CommandId::OpenPalette),
            ("mod+,", Scope::Window, CommandId::OpenSettings),
            ("f1", Scope::Window, CommandId::ReplayGuide),
            ("shift+/", Scope::Page, CommandId::ReplayGuide),
            // Annotations, editing & dictionary
            ("a", Scope::Page, CommandId::Canvas("highlight")),
            ("u", Scope::Page, CommandId::Canvas("underline")),
            ("shift+u", Scope::Page, CommandId::Canvas("squiggly")),
            ("q", Scope::Page, CommandId::Canvas("squiggly")),
            ("x", Scope::Page, CommandId::Canvas("strikeOut")),
            ("s", Scope::Page, CommandId::Canvas("strikeOut")),
            ("delete", Scope::Page, CommandId::DeleteAnnotations),
            ("mod+delete", Scope::Page, CommandId::DeleteAnnotations),
            ("mod+z", Scope::Window, CommandId::Undo),
            ("mod+shift+z", Scope::Window, CommandId::Redo),
            ("mod+c", Scope::Window, CommandId::Canvas("copy")),
            ("mod+insert", Scope::Window, CommandId::Canvas("copy")),
            ("mod+a", Scope::Window, CommandId::Canvas("selectAll")),
            ("mod+x", Scope::Window, CommandId::CutAnnotations),
            ("mod+v", Scope::Window, CommandId::PasteAnnotations),
            ("d", Scope::Page, CommandId::Dictionary),
            ("shift+d", Scope::Page, CommandId::Dictionary),
        ];

        for (os, apple) in [(Os::Windows, false), (Os::MacOs, true), (Os::Linux, false)] {
            let keymap = Keymap::new(COMMANDS, None, os, apple);
            for &(key, scope, id) in expected {
                let wanted =
                    Keystroke::parse_with(key, apple).expect("expected shortcut parses cleanly");
                let resolved = keymap
                    .bindings()
                    .iter()
                    .find(|b| Keystroke::parse_with(&b.keys, apple).ok() == Some(wanted));
                let binding = resolved
                    .unwrap_or_else(|| panic!("shortcut {key:?} should be bound on {os:?}"));
                assert_eq!(binding.id, id, "shortcut {key:?} on {os:?}");
                assert_eq!(binding.scope, scope, "scope for {key:?} on {os:?}");
            }
        }
    }

    #[test]
    fn primary_shortcuts_stay_first_when_aliases_are_present() {
        use ecclesia_features::modes::Mode;

        use crate::find::FindAction;
        use crate::tabs::Action as TabAction;

        let keymap = keymap("");
        assert_eq!(keymap.first_keys(CommandId::OpenPalette), Some("mod+k"));
        assert_eq!(keymap.first_keys(CommandId::ToggleSidebar), Some("f12"));
        assert_eq!(
            keymap.first_keys(CommandId::ToggleInspector),
            Some("mod+alt+b")
        );
        assert_eq!(keymap.first_keys(CommandId::OpenSettings), Some("mod+,"));
        assert_eq!(keymap.first_keys(CommandId::Redo), Some("mod+shift+z"));
        assert_eq!(
            keymap.first_keys(CommandId::Find(FindAction::Open)),
            Some("mod+f")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Find(FindAction::Next)),
            Some("f3")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Find(FindAction::Previous)),
            Some("shift+f3")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Canvas("zoomIn")),
            Some("mod+plus")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Canvas("zoomOut")),
            Some("mod+minus")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Canvas("fitPage")),
            Some("mod+0")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Canvas("screenDown")),
            Some("pagedown")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Canvas("screenUp")),
            Some("pageup")
        );
        assert_eq!(
            keymap.first_keys(CommandId::Mode(Mode::Present)),
            Some("f5")
        );
        assert_eq!(keymap.first_keys(CommandId::ReplayGuide), Some("f1"));
        assert_eq!(
            keymap.first_keys(CommandId::Tab(TabAction::Close)),
            Some("mod+w")
        );
    }

    #[test]
    fn user_override_replaces_aliases_cleanly() {
        let keymap = keymap(
            r#"
            ["view.zoom_in"]
            page_keys = []
            "#,
        );
        assert_eq!(runs(&keymap, "mod+plus"), Some(CommandId::Canvas("zoomIn")));
        assert_eq!(runs(&keymap, "plus"), None);
        assert_eq!(runs(&keymap, "shift+plus"), None);
        assert_eq!(keymap.problems(), []);
    }

    #[test]
    fn auto_scroll_speed_and_page_shortcuts_yield_to_text_inputs() {
        for (os, apple) in [(Os::Windows, false), (Os::MacOs, true), (Os::Linux, false)] {
            let keymap = Keymap::new(COMMANDS, None, os, apple);
            for (keys, id) in [
                ("alt+plus", CommandId::Canvas("autoScrollFaster")),
                ("alt+shift+plus", CommandId::Canvas("autoScrollFaster")),
                ("alt+minus", CommandId::Canvas("autoScrollSlower")),
            ] {
                let wanted = Keystroke::parse_with(keys, apple).expect("valid auto-scroll key");
                let found = keymap
                    .bindings()
                    .iter()
                    .find(|b| Keystroke::parse_with(&b.keys, apple).ok() == Some(wanted));
                let binding = found.unwrap_or_else(|| panic!("{keys:?} bound on {os:?}"));
                assert_eq!(binding.id, id, "{keys:?} on {os:?}");
                assert_eq!(binding.scope, Scope::Page, "{keys:?} on {os:?}");
            }

            // Every page-scoped keystroke except `mod+shift+b` (`BlockSelect`) and `f2`
            // (`RenameFile`) is classified by NSH as `edits_text() == true`, so `When::Auto`
            // yields automatically while a text input such as the Find bar has focus; `PageKeyState`
            // additionally unmounts page keys whenever dialogs, sidebars, or Home are active.
            for binding in keymap.bindings().iter().filter(|b| b.scope == Scope::Page) {
                if matches!(binding.id, CommandId::BlockSelect | CommandId::RenameFile) {
                    continue;
                }
                let stroke =
                    Keystroke::parse_with(&binding.keys, apple).expect("default page key parses");
                assert!(
                    stroke.edits_text(),
                    "page shortcut {:?} ({:?}) would fire inside text inputs on {os:?}",
                    binding.keys,
                    binding.id
                );
            }
        }
    }

    #[test]
    fn canonical_key_name_maps_numpad_plus_and_rejects_shifted_punctuation() {
        assert_eq!(
            canonical_key_name("+", "NumpadAdd").as_deref(),
            Some("plus")
        );
        assert_eq!(canonical_key_name("+", "").as_deref(), Some("plus"));
        assert_eq!(
            canonical_key_name("-", "NumpadSubtract").as_deref(),
            Some("-")
        );
        assert_eq!(
            canonical_key_name(".", "NumpadDecimal").as_deref(),
            Some(".")
        );
        assert_eq!(
            canonical_key_name("/", "NumpadDivide").as_deref(),
            Some("/")
        );
        assert_eq!(
            canonical_key_name("Enter", "NumpadEnter").as_deref(),
            Some("enter")
        );
        for d in 0..=9 {
            let code = format!("Numpad{d}");
            let digit = d.to_string();
            assert_eq!(
                canonical_key_name(&digit, &code).as_deref(),
                Some(digit.as_str())
            );
        }
        assert_eq!(canonical_key_name("*", "NumpadMultiply"), None);
        assert_eq!(canonical_key_name("*", ""), None);
        assert_eq!(canonical_key_name("?", ""), None);
        assert_eq!(canonical_key_name("!", ""), None);
    }

    #[test]
    fn preferred_scope_keeps_unmodified_and_shift_text_keys_page_scoped() {
        assert_eq!(preferred_scope_with("g", false), Scope::Page);
        assert_eq!(preferred_scope_with("shift+g", false), Scope::Page);
        assert_eq!(preferred_scope_with("space", false), Scope::Page);
        assert_eq!(preferred_scope_with("plus", false), Scope::Page);
        assert_eq!(preferred_scope_with("f7", false), Scope::Window);
        assert_eq!(preferred_scope_with("shift+f3", false), Scope::Window);
        assert_eq!(preferred_scope_with("mod+k", false), Scope::Window);
        assert_eq!(preferred_scope_with("mod+c", false), Scope::Window);
        assert_eq!(preferred_scope_with("alt+left", false), Scope::Window);
    }

    #[test]
    fn assign_command_shortcut_steals_default_and_custom_keys_without_conflicts() {
        let mut settings = settings::Settings::default();

        // 1. Steal a default shortcut (`mod+k`, owned by `palette.open`) for `go.to_page`.
        assign_command_shortcut_with(
            &mut settings,
            COMMANDS,
            "go.to_page",
            Scope::Window,
            "mod+k",
            false,
        );
        let km = Keymap::new(COMMANDS, settings.table(SETTINGS_KEY), Os::Windows, false);
        assert_eq!(
            km.problems(),
            [],
            "stealing default key must produce zero conflicts"
        );
        assert_eq!(runs(&km, "mod+k"), Some(CommandId::GoToPage));
        assert_eq!(
            runs(&km, "mod+shift+p"),
            Some(CommandId::OpenPalette),
            "previous default owner retains its remaining alias"
        );

        // 2. Steal that same user-customized `mod+k` from `go.to_page` for `view.sidebar`.
        assign_command_shortcut_with(
            &mut settings,
            COMMANDS,
            "view.sidebar",
            Scope::Window,
            "mod+k",
            false,
        );
        let km2 = Keymap::new(COMMANDS, settings.table(SETTINGS_KEY), Os::Windows, false);
        assert_eq!(
            km2.problems(),
            [],
            "stealing custom key must produce zero conflicts"
        );
        assert_eq!(runs(&km2, "mod+k"), Some(CommandId::ToggleSidebar));
        assert!(
            !km2.bindings().iter().any(|b| b.id == CommandId::GoToPage),
            "prior custom owner is cleanly unbound"
        );

        // 3. Steal an aliased default (`mod+plus`, which collides with `mod+=` on `view.zoom_in`).
        assign_command_shortcut_with(
            &mut settings,
            COMMANDS,
            "view.inspector",
            Scope::Window,
            "mod+plus",
            false,
        );
        let km3 = Keymap::new(COMMANDS, settings.table(SETTINGS_KEY), Os::Windows, false);
        assert_eq!(
            km3.problems(),
            [],
            "stealing aliased default key must unbind both aliases cleanly"
        );
        assert_eq!(runs(&km3, "mod+plus"), Some(CommandId::ToggleInspector));
        assert_eq!(runs(&km3, "mod+="), None);
    }
}
