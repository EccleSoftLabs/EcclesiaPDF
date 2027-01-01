//! Structured release-notes parser, embedded Ecclesia PDF release history, and the
//! What's New standalone window / modal reader.
//!
//! Parses Markdown release notes into clean intro paragraphs, optional callout notices, and
//! categorized items (`Breaking`, `Features`, `Improvements`, `Fixes`, `Other`). Features render
//! in a balanced two-column card grid while other categories render as clean bulleted rows,
//! styled through [`crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme`] and `nsh-ui`.

use nsh_base::{button as base_button, theme};
use nsh_core::LineHeight;
use nsh_core::desktop::{WindowAttributes, WindowKind};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{OpenChange, WindowRef, current_window, open_window};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use nsh_ui::{BadgeVariant, ButtonVariant, IconName};

use crate::list_dialog::{DialogPlacement, dismissible_dialog};
use crate::settings::Live;

/// Default width of the standalone What's New desktop window, in logical pixels.
const WHATS_NEW_WIDTH: f32 = 640.0;
/// Default height of the standalone What's New desktop window, in logical pixels.
const WHATS_NEW_HEIGHT: f32 = 680.0;
/// Minimum resizable width of the standalone What's New window, in logical pixels.
const WHATS_NEW_MIN_WIDTH: f32 = 480.0;
/// Minimum resizable height of the standalone What's New window, in logical pixels.
const WHATS_NEW_MIN_HEIGHT: f32 = 420.0;

/// Crisp monochrome external-link icon (`currentColor`) for footer links to GitHub Releases.
const EXTERNAL_LINK_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"#;

/// Semantic kind of a release-notes section, governing badge color and card vs. list layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReleaseCategoryKind {
    /// Breaking changes, upgrade steps, or migration notes.
    Breaking,
    /// New user-facing features and highlights (rendered as a 2-column card grid).
    Features,
    /// Performance, polish, and behavioral improvements.
    Improvements,
    /// Bug fixes and security fixes.
    Fixes,
    /// Any other section heading preserved verbatim.
    Other,
}

/// One parsed release-note entry, with an optional bold lead-in label separated from its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseNoteItem {
    /// Optional lead-in title extracted from `**Label**: body` or `**Label** body`.
    pub(crate) label: Option<String>,
    /// Cleaned user-facing description with inline Markdown syntax removed.
    pub(crate) body: String,
}

/// A categorized group of release-note items under one section heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseCategory {
    /// Semantic kind inferred from the heading text.
    pub(crate) kind: ReleaseCategoryKind,
    /// Display title preserved from the Markdown heading.
    pub(crate) title: String,
    /// Parsed items in document order.
    pub(crate) items: Vec<ReleaseNoteItem>,
}

/// Structured representation of one release's Markdown notes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ParsedReleaseNotes {
    /// Narrative introduction paragraphs appearing before the first section heading.
    pub(crate) intro: Vec<String>,
    /// Optional prominent notice callout (`> [!NOTE]`, `> [!IMPORTANT]`, `> [!WARNING]`, etc.).
    pub(crate) notice: Option<String>,
    /// Non-empty categorized sections of changes.
    pub(crate) categories: Vec<ReleaseCategory>,
}

impl ParsedReleaseNotes {
    /// Total number of change items across all categories.
    #[must_use]
    pub(crate) fn item_count(&self) -> usize {
        self.categories.iter().map(|cat| cat.items.len()).sum()
    }
}

/// One versioned release entry shown in the What's New reader and changelog list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseEntry {
    /// Semantic version without leading `v` (e.g. `"0.1.1"`).
    pub(crate) version: String,
    /// Release publication date (`YYYY-MM-DD`).
    pub(crate) date: String,
    /// Canonical GitHub release page URL.
    pub(crate) url: String,
    /// Parsed structured notes for this version.
    pub(crate) notes: ParsedReleaseNotes,
}

/// Classifies a Markdown section heading into its [`ReleaseCategoryKind`].
fn classify_category(heading: &str) -> ReleaseCategoryKind {
    let normalized = heading
        .trim()
        .trim_end_matches([':', '\u{FF1A}'])
        .trim()
        .to_lowercase();
    match normalized.as_str() {
        "breaking"
        | "breaking changes"
        | "upgrading"
        | "migration"
        | "تغييرات جذرية"
        | "الترقية" => ReleaseCategoryKind::Breaking,
        "features"
        | "new"
        | "added"
        | "highlights"
        | "what's new"
        | "new features"
        | "الميزات"
        | "جديد"
        | "الميزات الجديدة" => ReleaseCategoryKind::Features,
        "improvements" | "changed" | "enhancements" | "performance" | "polish" | "تحسينات"
        | "الأداء" => ReleaseCategoryKind::Improvements,
        "bug fixes" | "fixes" | "fixed" | "security" | "إصلاحات" | "إصلاحات الأخطاء" => {
            ReleaseCategoryKind::Fixes
        }
        _ => ReleaseCategoryKind::Other,
    }
}

/// Strips inline Markdown links (`[label](url)` -> `label`), paired bold markers (`**...**`,
/// `__...__`), and paired inline code ticks (`` `code` `` -> `code`) so UI text never displays raw
/// Markdown syntax.
fn clean_inline_markdown(raw: &str) -> String {
    let no_links = strip_markdown_links(raw);
    let no_bold = strip_paired_double_delimiters(&no_links, "**");
    let no_under = strip_paired_double_delimiters(&no_bold, "__");
    let no_code = strip_paired_char(&no_under, '`');
    collapse_whitespace(&no_code)
}

/// Replaces Markdown links `[label](url)` (and image links `![alt](url)`) with `label` / `alt`.
fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_bracket) = rest.find('[') {
        let prefix = &rest[..open_bracket];
        let after_open = &rest[open_bracket + 1..];
        let Some(close_bracket) = after_open.find(']') else {
            out.push_str(rest);
            return out;
        };
        let label = &after_open[..close_bracket];
        let after_bracket = &after_open[close_bracket + 1..];
        if let Some(after_paren) = after_bracket.strip_prefix('(') {
            // Find matching closing ')' allowing balanced parentheses inside URLs.
            let mut depth = 1usize;
            let mut close_paren = None;
            for (idx, ch) in after_paren.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close_paren = Some(idx);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = close_paren {
                out.push_str(prefix.strip_suffix('!').unwrap_or(prefix));
                out.push_str(label);
                rest = &after_paren[end + 1..];
                continue;
            }
        }
        out.push_str(prefix);
        out.push('[');
        out.push_str(label);
        out.push(']');
        rest = after_bracket;
    }
    out.push_str(rest);
    out
}

/// Unwraps paired two-character Markdown delimiters (`**` or `__`), preserving unmatched markers.
fn strip_paired_double_delimiters(input: &str, delim: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        let after_open = &rest[start + delim.len()..];
        let Some(end) = after_open.find(delim) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..start]);
        out.push_str(&after_open[..end]);
        rest = &after_open[end + delim.len()..];
    }
    out.push_str(rest);
    out
}

/// Unwraps paired single-character inline code backticks, preserving unmatched backticks.
fn strip_paired_char(input: &str, delim: char) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        let after_open = &rest[start + delim.len_utf8()..];
        let Some(end) = after_open.find(delim) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..start]);
        out.push_str(&after_open[..end]);
        rest = &after_open[end + delim.len_utf8()..];
    }
    out.push_str(rest);
    out
}

/// Normalizes runs of whitespace to single ASCII spaces and trims leading/trailing whitespace.
fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

/// Parses one bullet line (with continuation lines already merged) into a [`ReleaseNoteItem`].
///
/// Extracts a leading bold label from `**Bold title**: description`, `**Bold title:** description`,
/// or `**Bold title** description` while leaving mid-sentence bold phrases inline.
fn parse_bullet_item(raw: &str) -> ReleaseNoteItem {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("**")
        && let Some(end) = rest.find("**")
    {
        let raw_label = rest[..end].trim();
        let after = &rest[end + 2..];
        let label_has_colon = raw_label.ends_with(':') || raw_label.ends_with('\u{FF1A}');
        let after_body = if let Some(body) = after
            .strip_prefix(':')
            .or_else(|| after.strip_prefix('\u{FF1A}'))
        {
            Some(body)
        } else if label_has_colon {
            Some(after)
        } else if after.starts_with(char::is_whitespace) {
            let trimmed_after = after.trim_start();
            Some(
                trimmed_after
                    .strip_prefix("- ")
                    .or_else(|| trimmed_after.strip_prefix(": "))
                    .unwrap_or(trimmed_after),
            )
        } else {
            None
        };

        if let Some(body_raw) = after_body {
            let label_clean =
                clean_inline_markdown(raw_label.trim_end_matches([':', '\u{FF1A}']).trim());
            let body_clean = clean_inline_markdown(body_raw);
            if !label_clean.is_empty() && !body_clean.is_empty() {
                return ReleaseNoteItem {
                    label: Some(label_clean),
                    body: body_clean,
                };
            }
        }
    }

    ReleaseNoteItem {
        label: None,
        body: clean_inline_markdown(trimmed),
    }
}

/// Checks whether `trimmed` starts a GitHub-style blockquote alert (`> [!NOTE]`, `> [!IMPORTANT]`,
/// `> [!WARNING]`, `> [!CAUTION]`, `> [!TIP]`), returning any remainder on the same line.
fn parse_alert_header(trimmed: &str) -> Option<&str> {
    let after_quote = trimmed.strip_prefix('>')?.trim_start();
    let after_open = after_quote.strip_prefix("[!")?;
    let close = after_open.find(']')?;
    let tag = after_open[..close].trim();
    if matches!(
        tag.to_ascii_uppercase().as_str(),
        "NOTE" | "IMPORTANT" | "WARNING" | "CAUTION" | "TIP"
    ) {
        Some(after_open[close + 1..].trim())
    } else {
        None
    }
}

/// Strips a `## `, `### `, or `#### ` Markdown section heading prefix.
fn parse_section_heading(trimmed: &str) -> Option<&str> {
    let title = trimmed
        .strip_prefix("#### ")
        .or_else(|| trimmed.strip_prefix("### "))
        .or_else(|| trimmed.strip_prefix("## "))?;
    let clean = title.trim().trim_end_matches('#').trim();
    (!clean.is_empty()).then_some(clean)
}

/// Parses Markdown release notes into intro paragraphs, optional callout notice, and categorized
/// release items ready for [`release_reader_view`].
#[must_use]
pub(crate) fn parse_release_notes(markdown: &str) -> ParsedReleaseNotes {
    let mut parsed = ParsedReleaseNotes::default();
    let mut paragraph = String::new();
    let mut active_bullet: Option<String> = None;
    let mut active_notice: Option<String> = None;

    let flush_notice = |active_notice: &mut Option<String>, parsed: &mut ParsedReleaseNotes| {
        if let Some(raw) = active_notice.take() {
            let cleaned = clean_inline_markdown(&raw);
            if !cleaned.is_empty() && parsed.notice.is_none() {
                parsed.notice = Some(cleaned);
            }
        }
    };

    let flush_bullet = |active_bullet: &mut Option<String>, parsed: &mut ParsedReleaseNotes| {
        if let Some(raw) = active_bullet.take() {
            let item = parse_bullet_item(&raw);
            if item.label.is_none() && item.body.is_empty() {
                return;
            }
            if parsed.categories.is_empty() {
                parsed.categories.push(ReleaseCategory {
                    kind: ReleaseCategoryKind::Other,
                    title: String::new(),
                    items: Vec::new(),
                });
            }
            if let Some(last) = parsed.categories.last_mut() {
                last.items.push(item);
            }
        }
    };

    let flush_paragraph = |paragraph: &mut String, parsed: &mut ParsedReleaseNotes| {
        let raw = std::mem::take(paragraph);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let standalone_bold = trimmed
            .strip_prefix("**")
            .and_then(|s| s.strip_suffix("**"))
            .filter(|inner| !inner.contains("**"));
        if let Some(inner) = standalone_bold
            && parsed.notice.is_none()
            && parsed.categories.is_empty()
        {
            let cleaned = clean_inline_markdown(inner);
            if !cleaned.is_empty() {
                parsed.notice = Some(cleaned);
                return;
            }
        }
        if parsed.categories.is_empty() {
            let cleaned = clean_inline_markdown(trimmed);
            if !cleaned.is_empty() {
                parsed.intro.push(cleaned);
            }
        } else {
            let item = parse_bullet_item(trimmed);
            if (item.label.is_some() || !item.body.is_empty())
                && let Some(last) = parsed.categories.last_mut()
            {
                last.items.push(item);
            }
        }
    };

    for line in markdown.lines() {
        let trimmed = line.trim();

        // Strip redundant top-level `# Release ...` headings.
        if trimmed.starts_with("# ") {
            flush_notice(&mut active_notice, &mut parsed);
            flush_bullet(&mut active_bullet, &mut parsed);
            flush_paragraph(&mut paragraph, &mut parsed);
            continue;
        }

        // Section headings (`##`, `###`, `####`).
        if let Some(heading) = parse_section_heading(trimmed) {
            flush_notice(&mut active_notice, &mut parsed);
            flush_bullet(&mut active_bullet, &mut parsed);
            flush_paragraph(&mut paragraph, &mut parsed);
            parsed.categories.push(ReleaseCategory {
                kind: classify_category(heading),
                title: clean_inline_markdown(heading),
                items: Vec::new(),
            });
            continue;
        }

        // GitHub blockquote callout notices (`> [!NOTE]`, `> [!IMPORTANT]`, `> [!WARNING]`).
        if let Some(rest) = parse_alert_header(trimmed) {
            flush_notice(&mut active_notice, &mut parsed);
            flush_bullet(&mut active_bullet, &mut parsed);
            flush_paragraph(&mut paragraph, &mut parsed);
            active_notice = Some(rest.to_owned());
            continue;
        }
        if let Some(notice_buf) = active_notice.as_mut() {
            if let Some(after_quote) = trimmed.strip_prefix('>') {
                let piece = after_quote.trim();
                if !piece.is_empty() {
                    if !notice_buf.is_empty() {
                        notice_buf.push(' ');
                    }
                    notice_buf.push_str(piece);
                }
                continue;
            }
            flush_notice(&mut active_notice, &mut parsed);
        }

        // Bullet items (`- ` or `* `).
        if let Some(bullet_text) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush_bullet(&mut active_bullet, &mut parsed);
            flush_paragraph(&mut paragraph, &mut parsed);
            active_bullet = Some(bullet_text.to_owned());
            continue;
        }

        // Blank lines close the current paragraph or bullet item.
        if trimmed.is_empty() {
            flush_bullet(&mut active_bullet, &mut parsed);
            flush_paragraph(&mut paragraph, &mut parsed);
            continue;
        }

        // Continuation line inside an active bullet item or paragraph.
        if let Some(bullet_buf) = active_bullet.as_mut() {
            bullet_buf.push(' ');
            bullet_buf.push_str(trimmed);
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(trimmed);
        }
    }

    flush_notice(&mut active_notice, &mut parsed);
    flush_bullet(&mut active_bullet, &mut parsed);
    flush_paragraph(&mut paragraph, &mut parsed);
    parsed.categories.retain(|cat| !cat.items.is_empty());
    parsed
}

/// Extracts `YYYY-MM-DD` from an ISO-8601 timestamp (e.g. `"2026-12-30T07:00:00Z"` ->
/// `"2026-12-30"`) or returns the trimmed original string if it does not begin with an ISO date.
#[must_use]
pub(crate) fn format_release_date(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return trimmed[..10].to_owned();
    }
    trimmed.to_owned()
}

/// Embedded release history for Ecclesia PDF, newest version first.
#[must_use]
pub(crate) fn embedded_releases() -> Vec<ReleaseEntry> {
    let v0_1_3_md = "\
# Release v0.1.3

v0.1.3 completes seamless in-app updates for both All Users (Program Files) and Current User Windows installations with Install & Restart and Install on Quit, embeds Ed25519-signed Windows MSI metadata in latest.json, and polishes the left-rail Update Available popover.

## Features

- **In-app Windows MSI updates for All Users installs**: Per-machine Program Files installations now download, SHA-256 verify, and apply verified Windows MSI upgrades directly inside Ecclesia PDF without opening a web browser.
- **Install & Restart and Install on Quit everywhere**: Choose Install & Restart (saves open documents, upgrades cleanly while preserving your exact scope and folder, and automatically relaunches unelevated) or Install on Quit across the left sidebar popover, Updates window, and Settings -> About.
- **Ed25519-signed MSI provenance in latest.json**: Signed release manifests now include verified Windows MSI URL, SHA-256 digest, and byte size alongside the zero-UAC per-user OTA archive.

## Improvements

- **Formatted left-rail Update Available popover**: Widened the update card, replaced raw Markdown with clean bullet formatting and balanced scroll padding, and split actions onto a two-row footer so Later never clips outside the card.
- **Consistent updater labels and diagnostics**: Standardized Install & Restart and Install on Quit labels across English and Arabic locales and updated Settings -> About diagnostics to report in-app installer support accurately.

## Bug fixes

- **No more browser redirect on Program Files installs**: Clicking Download & Install on system-managed Windows installs now streams and verifies the update inside Ecclesia PDF instead of redirecting to GitHub in a browser.
- **Zero-hang update checks from Settings -> About**: Anchored update tasks and watchdogs to the root UI owner with explicit HTTP timeouts, a 15-second hard watchdog, and working Cancel controls across all update surfaces.
";

    let v0_1_2_md = "\
# Release v0.1.2

v0.1.2 upgrades the Windows MSI installer with zero-UAC existing-install detection, introduces switchable Kubai vector icons and a live nsh-ui theme bridge across all 23 themes, adds a structured What's New release reader, and strengthens in-app update detection, About diagnostics, and Markdown math typography.

## Features

- **Windows MSI install detection and opt-in auto-check**: Detects existing Current User (HKCU) and All Users (HKLM) installations without prompting for UAC, displays current install locations on the scope step, adopts existing scope and folder during interactive and silent upgrades, and adds an opt-in startup update-notification checkbox persisted for first launch.
- **Switchable Kubai vector icons**: Choose Kubai Layered, Kubai Duotone, or Kubai Line in Settings -> Appearance alongside all 8 existing SVG icon packs across toolbar commands and shell rails, with live monochrome, luminous color, and dark-mode adaptation.
- **What's New and structured Update reader**: Browse release highlights with colored category badges, a balanced 2-column Features grid, collapsible earlier releases, Current -> New version tiles, and cryptographic signature provenance.
- **Upgraded About and Diagnostics page**: Inspect App version, Platform & NSH runtime, detected install scope, and data folder in one view, with one-click sanitized diagnostics copy, Open data folder, paired repository cards, and Built With badges.
- **Separate Markdown, Math, and Monospace font sizing**: Independently adjust Reflow, Markdown body, Math formula, Monospace (0.95x default), and Source Editor font sizes with live vector RaTeX math rendering.
- **Stronger update detection with GitHub Releases fallback**: Automatically falls back to read-only GitHub Releases detection when a signed manifest is unavailable (routing safely to the official installer while keeping strict Ed25519 verification required for in-place updates), plus a subtle shell update pill and once-per-version auto-check notifications.

## Improvements

- **Live nsh-ui theme bridge**: All 23 built-in theme families, light and dark appearances, and high-contrast palettes cascade live into buttons, badges, spinners, progress bars, and separators without restarting.
- **UTF-8 MSI wizard polish**: Upgraded installer string pool to UTF-8 (code page 65001) with wide-chevron Back/Next navigation buttons and Ecclesia Software Labs publisher metadata.
- **Full English and Arabic parity**: Synchronized all new updater, About, What's New, and Kubai icon pack labels across both locales.

## Bug fixes

- **Safe in-place update directory verification**: Refuses shared directories such as Downloads or Desktop before any in-place directory swap, directing you safely to the MSI installer.
- **First-launch MSI preference respect**: Opting out of automatic update notifications in Settings persists explicitly and is never overwritten by the installer registry preference on subsequent launches.
- **Markdown math cache race prevention**: Stabilized concurrent math layout caching and test execution across parallel workers.
";

    let v0_1_1_md = "\
# Release v0.1.1

v0.1.1 introduces signed over-the-air updates with offline-by-default privacy, selectable application icons, live interface zoom and typography controls, and upgraded Markdown reading and syntax highlighting.

## Features

- **Signed over-the-air updates**: Check GitHub Releases on demand from the left sidebar rail or Settings -> About. Ecclesia PDF stays offline by default, opens a brief scoped HTTPS connection only when requested, verifies Ed25519 manifest signatures and SHA-256 digests, and supports both Install & Relaunch and Install on Quit.
- **Selectable app icon themes**: Switch between 12 built-in application icons in Settings -> Appearance with instant updates to window title bars, taskbar icons, and Windows shortcuts.
- **Interface zoom and custom typography**: Scale the entire desktop interface from 50% to 300% and choose a custom UI font family and size that take effect immediately across every window.
- **Markdown code cards and width control**: Toggle line wrapping, copy snippets, pick highlighters with optional Pygments integration, and adjust Markdown reading width percentage directly from the toolbar.

## Improvements

- **Offline-by-default privacy controls**: Automatic startup update checks stay opt-in with per-version skip support, while manual update checks always restore offline mode immediately after completion.
- **Resizable standalone desktop dialogs**: Settings and Updates open as movable, resizable OS windows with smooth auto-expanding scrollbars.
- **Compact chrome and hover feedback**: Refined tab spacing, toolbar padding, link hover popups, and minimum tab width handling when many documents are open.

## Bug fixes

- **Synchronized Quiet Light and Quiet Dark toggling**: Switching between day and night keeps paired Quiet theme families, swatches, and active labels aligned.
- **Unsaved edit protection across tabs and restarts**: Pending PDF annotation drafts flush safely before switching tabs or relaunching for an update.
";

    let v0_1_0_md = "\
# Release v0.1.0

Initial desktop release of Ecclesia PDF, a fast, privacy-first PDF and document workspace built on Native Shell and MuPDF.

## Features

- **Multi-mode document workspace**: Read, annotate, ink with pen and stylus support, organize pages, present with laser pointer and whiteboard tools, and study side by side in split panes.
- **23 WCAG-verified themes**: Choose from neutral, Quiet Light, Quiet Dark, Nord, Catppuccin, Solarized, Gruvbox, Dracula, and high-contrast variants with synchronized page reading themes.
- **Rich PDF annotations and forms**: Create highlights, underlines, sticky notes, text boxes, callouts, digital signatures, and fill interactive PDF forms with full XFDF import and export.
- **Library, workspaces, and offline dictionaries**: Organize collections into workspaces, browse outlines and bookmarks, and install offline dictionary packs.

## Improvements

- **Hardware-accelerated Direct2D rendering**: Crisp high-DPI page rendering, fast thumbnail generation, and seamless page-area color matching.
- **Crash-safe operation logs**: Incremental edit logs protect unsaved PDF changes across unexpected exits.
";

    vec![
        ReleaseEntry {
            version: "0.1.3".to_owned(),
            date: "2027-01-01".to_owned(),
            url: format!("{}/tag/v0.1.3", crate::updater::RELEASES_URL),
            notes: parse_release_notes(v0_1_3_md),
        },
        ReleaseEntry {
            version: "0.1.2".to_owned(),
            date: "2026-12-30".to_owned(),
            url: format!("{}/tag/v0.1.2", crate::updater::RELEASES_URL),
            notes: parse_release_notes(v0_1_2_md),
        },
        ReleaseEntry {
            version: "0.1.1".to_owned(),
            date: "2026-12-29".to_owned(),
            url: format!("{}/tag/v0.1.1", crate::updater::RELEASES_URL),
            notes: parse_release_notes(v0_1_1_md),
        },
        ReleaseEntry {
            version: "0.1.0".to_owned(),
            date: "2026-12-28".to_owned(),
            url: format!("{}/tag/v0.1.0", crate::updater::RELEASES_URL),
            notes: parse_release_notes(v0_1_0_md),
        },
    ]
}

/// Returns the accent dot/text color for a [`ReleaseCategoryKind`] from the active theme.
fn category_accent(kind: ReleaseCategoryKind) -> AdaptiveColor {
    let t = theme();
    match kind {
        ReleaseCategoryKind::Breaking => t.destructive,
        ReleaseCategoryKind::Features => t.color("success").unwrap_or(t.primary),
        ReleaseCategoryKind::Improvements => t.primary,
        ReleaseCategoryKind::Fixes => t.color("warning").unwrap_or(t.primary),
        ReleaseCategoryKind::Other => t.muted_foreground,
    }
}

/// Returns the soft pill background fill for a [`ReleaseCategoryKind`] from the active theme.
fn category_pill_bg(kind: ReleaseCategoryKind) -> AdaptiveColor {
    let t = theme();
    match kind {
        ReleaseCategoryKind::Breaking => t.destructive.opacity(0.14),
        ReleaseCategoryKind::Features => t.color("success").unwrap_or(t.primary).opacity(0.14),
        ReleaseCategoryKind::Improvements => t.primary.opacity(0.14),
        ReleaseCategoryKind::Fixes => t.color("warning").unwrap_or(t.primary).opacity(0.14),
        ReleaseCategoryKind::Other => t.muted,
    }
}

/// Returns the pill label color for a [`ReleaseCategoryKind`] from the active theme.
fn category_pill_text(kind: ReleaseCategoryKind) -> AdaptiveColor {
    match kind {
        ReleaseCategoryKind::Other => theme().foreground,
        other => category_accent(other),
    }
}

/// Renders one category's colored dot pill header (`dot + title + item count`).
fn category_pill_header(kind: ReleaseCategoryKind, title: String, count: usize) -> View {
    let pill = view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(9.0))
        .py(px(3.0))
        .rounded_full()
        .bg(move || category_pill_bg(kind))
        .child(
            view()
                .w(px(6.0))
                .h(px(6.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(move || category_accent(kind)),
        )
        .children((!title.is_empty()).then(|| {
            text(title)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || category_pill_text(kind))
        }))
        .child(
            text(count.to_string())
                .text_size(px(12.0))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        );

    view().flex_row().child(pill)
}

/// Renders one feature card inside the balanced 2-column feature grid.
fn feature_card(item: ReleaseNoteItem) -> View {
    view()
        .flex_1()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(12.0))
        .gap(px(5.0))
        .rounded(px(8.0))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .hover(move |s| s.border_color(move || theme().primary.opacity(0.45)))
        .children(item.label.map(|title| {
            text(title)
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(LineHeight::Multiple(1.35))
                .text_color(move || theme().foreground)
        }))
        .child(
            text(item.body)
                .text_size(px(12.5))
                .line_height(LineHeight::Multiple(1.55))
                .text_color(move || theme().muted_foreground),
        )
}

/// Renders one bulleted item row for `Breaking`, `Improvements`, `Fixes`, and `Other` categories.
fn bullet_item_row(kind: ReleaseCategoryKind, item: ReleaseNoteItem) -> View {
    let content = match item.label {
        Some(label) => text("")
            .flex_1()
            .min_w(px(0.0))
            .text_size(px(13.0))
            .line_height(LineHeight::Multiple(1.55))
            .text_color(move || theme().muted_foreground)
            .child(
                text(format!("{label}: "))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().foreground),
            )
            .child(text(item.body)),
        None => text(item.body)
            .flex_1()
            .min_w(px(0.0))
            .text_size(px(13.0))
            .line_height(LineHeight::Multiple(1.55))
            .text_color(move || theme().foreground),
    };

    view()
        .flex_row()
        .items_start()
        .gap(px(10.0))
        .px(px(4.0))
        .py(px(2.0))
        .child(
            view()
                .mt(px(8.0))
                .w(px(5.0))
                .h(px(5.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(move || category_accent(kind)),
        )
        .child(content)
}

/// Renders parsed release notes with intro paragraphs, optional notice banner, colored dot pill
/// category headers, a balanced 2-column card grid for `Features`, and crisp bulleted rows for
/// `Breaking`, `Improvements`, `Fixes`, and `Other`.
#[must_use]
pub(crate) fn release_reader_view(parsed: ParsedReleaseNotes) -> View {
    let mut root = view().w_full().gap(px(14.0));

    if let Some(notice) = parsed.notice {
        let notice_banner = view()
            .w_full()
            .flex_row()
            .items_start()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .border_curve(BorderCurve::Continuous)
            .border_1()
            .border_color(move || {
                theme()
                    .color("warning")
                    .unwrap_or(theme().primary)
                    .opacity(0.4)
            })
            .bg(move || {
                theme()
                    .color("warning")
                    .unwrap_or(theme().primary)
                    .opacity(0.10)
            })
            .child(
                svg(ImageSrc::svg_markup(IconName::TriangleAlert.markup()))
                    .mt(px(2.0))
                    .w(px(15.0))
                    .h(px(15.0))
                    .flex_shrink_0()
                    .text_color(move || theme().color("warning").unwrap_or(theme().primary))
                    .accessibility_elements_hidden(true),
            )
            .child(
                text(notice)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(LineHeight::Multiple(1.5))
                    .text_color(move || theme().foreground),
            );
        root = root.child(notice_banner);
    }

    if !parsed.intro.is_empty() {
        let mut intro_col = view().w_full().gap(px(10.0));
        for paragraph in parsed.intro {
            intro_col = intro_col.child(
                text(paragraph)
                    .text_size(px(14.0))
                    .line_height(LineHeight::Multiple(1.6))
                    .text_color(move || theme().foreground),
            );
        }
        root = root.child(intro_col);
    }

    for category in parsed.categories {
        let count = category.items.len();
        let header = category_pill_header(category.kind, category.title, count);

        let body = if category.kind == ReleaseCategoryKind::Features {
            let mut grid = view().w_full().gap(px(10.0));
            let mut iter = category.items.into_iter();
            while let Some(first) = iter.next() {
                let mut row = view()
                    .flex_row()
                    .w_full()
                    .gap(px(10.0))
                    .child(feature_card(first));
                if let Some(second) = iter.next() {
                    row = row.child(feature_card(second));
                } else {
                    row = row.child(view().flex_1().min_w(px(0.0)));
                }
                grid = grid.child(row);
            }
            grid
        } else {
            let mut list = view().w_full().gap(px(6.0));
            for item in category.items {
                list = list.child(bullet_item_row(category.kind, item));
            }
            list
        };

        root = root.child(view().w_full().gap(px(10.0)).child(header).child(body));
    }

    root
}

/// Renders a compact, single-column formatted release-notes preview for the anchored update
/// popover (zero raw Markdown syntax, crisp colored category pills, and bold lead-in labels).
#[must_use]
pub(crate) fn compact_release_preview_view(parsed: ParsedReleaseNotes) -> View {
    let mut root = view().w_full().gap(px(8.0));

    if let Some(notice) = parsed.notice {
        root = root.child(
            view()
                .w_full()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(move || {
                    theme()
                        .color("warning")
                        .unwrap_or(theme().primary)
                        .opacity(0.4)
                })
                .bg(move || {
                    theme()
                        .color("warning")
                        .unwrap_or(theme().primary)
                        .opacity(0.10)
                })
                .child(
                    text(notice)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(LineHeight::Multiple(1.45))
                        .text_color(move || theme().foreground),
                ),
        );
    }

    for paragraph in parsed.intro {
        root = root.child(
            text(paragraph)
                .w_full()
                .text_size(px(12.0))
                .line_height(LineHeight::Multiple(1.5))
                .text_color(move || theme().popover_foreground),
        );
    }

    for category in parsed.categories {
        let count = category.items.len();
        let kind = category.kind;
        let header = category_pill_header(kind, category.title, count);
        let mut list = view().w_full().gap(px(5.0));
        for item in category.items {
            let body = match item.label {
                Some(label) => text("")
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(11.5))
                    .line_height(LineHeight::Multiple(1.45))
                    .text_color(move || theme().muted_foreground)
                    .child(
                        text(format!("{label}: "))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                    )
                    .child(text(item.body)),
                None => text(item.body)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(11.5))
                    .line_height(LineHeight::Multiple(1.45))
                    .text_color(move || theme().popover_foreground),
            };
            list = list.child(
                view()
                    .w_full()
                    .flex_row()
                    .items_start()
                    .gap(px(7.0))
                    .child(
                        view()
                            .mt(px(6.0))
                            .w(px(4.5))
                            .h(px(4.5))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(move || category_accent(kind)),
                    )
                    .child(body),
            );
        }
        root = root.child(view().w_full().gap(px(6.0)).child(header).child(list));
    }

    root
}

/// Engine-scoped slot tracking the single open standalone What's New window.
#[derive(Default, Clone)]
struct WhatsNewWindowSlot {
    window: Option<WindowRef>,
}

/// Applies the user's selected application icon to all open windows.
fn apply_whats_new_window_icon(live: Option<Live>) {
    match live {
        Some(live) => crate::app_icon::apply_current_window_icon(live),
        None => ecclesia_platform::app_icon::apply_window_icon(crate::app_icon::saved()),
    }
}

/// Builds the full What's New window / modal body: icon + version header, scrollable latest notes
/// plus collapsible earlier releases, and a sticky footer with "View on GitHub" and "Close".
fn whats_new_panel(live: Option<Live>, close: impl Fn() + Copy + 'static) -> View {
    let releases = embedded_releases();
    let latest_version = releases.first().map_or_else(
        || crate::updater::CURRENT_VERSION.to_owned(),
        |r| r.version.clone(),
    );
    let latest_date = releases
        .first()
        .map(|r| format_release_date(&r.date))
        .unwrap_or_default();

    let app_icon_img = image(move || match live {
        Some(live) => crate::app_icon::current_data_uri(live),
        None => crate::app_icon::data_uri(crate::app_icon::saved()),
    })
    .w(px(36.0))
    .h(px(36.0))
    .rounded(px(8.0))
    .flex_shrink_0()
    .object_fit(ResizeMode::Contain)
    .accessibility_elements_hidden(true);

    let title_ver = latest_version.clone();
    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .px(px(24.0))
        .pt(px(20.0))
        .pb(px(14.0))
        .flex_shrink_0()
        .child(app_icon_img)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(move || t!("whats_new.title", version = title_ver.as_str()))
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .children((!latest_date.is_empty()).then(|| {
                    let date_label = latest_date.clone();
                    text(move || t!("whats_new.released", date = date_label.as_str()))
                        .text_size(px(12.0))
                        .tabular_nums()
                        .text_color(move || theme().muted_foreground)
                })),
        );

    let mut scroll_inner = view().w_full().px(px(24.0)).py(px(18.0)).gap(px(20.0));

    if let Some((latest, earlier)) = releases.split_first() {
        scroll_inner = scroll_inner.child(release_reader_view(latest.notes.clone()));

        if !earlier.is_empty() {
            let earlier_versions: Vec<String> =
                earlier.iter().map(|entry| entry.version.clone()).collect();
            let total_earlier = earlier_versions.len();
            let expanded_versions: Signal<Vec<String>> = signal(Vec::new());

            let all_toggle_versions = earlier_versions.clone();
            let toggle_all_btn = nsh_ui::button()
                .variant(ButtonVariant::Ghost)
                .size(nsh_ui::Size::Xs)
                .on_press(move |_: &nsh_ui::PressEvent| {
                    if expanded_versions.get_untracked().len() >= total_earlier {
                        expanded_versions.set(Vec::new());
                    } else {
                        expanded_versions.set(all_toggle_versions.clone());
                    }
                })
                .child(text(move || {
                    if expanded_versions.get().len() >= total_earlier {
                        t!("whats_new.collapse_all")
                    } else {
                        t!("whats_new.expand_all")
                    }
                }));

            let earlier_header = view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .pt(px(4.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            text(move || t!("whats_new.earlier_releases"))
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            nsh_ui::badge()
                                .variant(BadgeVariant::Secondary)
                                .child(text(total_earlier.to_string()).tabular_nums()),
                        ),
                )
                .child(toggle_all_btn);

            let mut earlier_list = view()
                .w_full()
                .rounded(px(10.0))
                .border_curve(BorderCurve::Continuous)
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().card)
                .overflow_hidden();

            for (idx, entry) in earlier.iter().enumerate() {
                let ver_toggle = entry.version.clone();
                let ver_icon = entry.version.clone();
                let ver_expanded = entry.version.clone();
                let ver_body = entry.version.clone();
                let formatted_date = format_release_date(&entry.date);
                let change_count = entry.notes.item_count();
                let entry_notes = entry.notes.clone();

                let row_btn = base_button()
                    .w_full()
                    .h(px(42.0))
                    .px(px(14.0))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .expanded(move || {
                        Some(expanded_versions.get().iter().any(|v| v == &ver_expanded))
                    })
                    .hover(move |s| s.bg(move || theme().accent.opacity(0.45)))
                    .active(move |s| s.bg(move || theme().accent.opacity(0.75)))
                    .on_press(move || {
                        expanded_versions.update(|open| {
                            if let Some(pos) = open.iter().position(|v| v == &ver_toggle) {
                                open.remove(pos);
                            } else {
                                open.push(ver_toggle.clone());
                            }
                        });
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                svg(move || {
                                    let is_open =
                                        expanded_versions.get().iter().any(|v| v == &ver_icon);
                                    ImageSrc::svg_markup(if is_open {
                                        IconName::ChevronDown.markup()
                                    } else {
                                        IconName::ChevronRight.markup()
                                    })
                                })
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .text_color(move || theme().muted_foreground)
                                .accessibility_elements_hidden(true),
                            )
                            .child(
                                text(format!("v{}", entry.version))
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .tabular_nums()
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                text(formatted_date)
                                    .text_size(px(12.0))
                                    .tabular_nums()
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(
                        text(move || t!("whats_new.changes_count", count = change_count))
                            .text_size(px(12.0))
                            .tabular_nums()
                            .text_color(move || theme().muted_foreground),
                    );

                let row_body = when(
                    move || expanded_versions.get().iter().any(|v| v == &ver_body),
                    move || {
                        view()
                            .w_full()
                            .px(px(16.0))
                            .pt(px(12.0))
                            .pb(px(16.0))
                            .border_t_1()
                            .border_color(move || theme().border.opacity(0.6))
                            .child(release_reader_view(entry_notes.clone()))
                    },
                );

                let mut item_wrap = view().w_full().child(row_btn).child(row_body);
                if idx > 0 {
                    item_wrap = item_wrap.border_t_1().border_color(move || theme().border);
                }
                earlier_list = earlier_list.child(item_wrap);
            }

            scroll_inner = scroll_inner.child(
                view()
                    .w_full()
                    .gap(px(10.0))
                    .child(nsh_ui::separator())
                    .child(earlier_header)
                    .child(earlier_list),
            );
        }
    } else {
        scroll_inner = scroll_inner.child(
            text(move || t!("whats_new.empty"))
                .text_size(px(13.5))
                .text_color(move || theme().muted_foreground),
        );
    }

    let footer = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(24.0))
        .py(px(14.0))
        .flex_shrink_0()
        .bg(move || theme().background)
        .child(
            nsh_ui::button()
                .variant(ButtonVariant::Ghost)
                .size(nsh_ui::Size::Sm)
                .role(Some(AccessibilityRole::Link))
                .on_press(move |_: &nsh_ui::PressEvent| {
                    crate::updater::open_url_in_browser(crate::updater::RELEASES_URL);
                })
                .child(
                    svg(ImageSrc::svg_markup(EXTERNAL_LINK_SVG))
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .accessibility_elements_hidden(true),
                )
                .child(text(move || t!("whats_new.view_on_github"))),
        )
        .child(
            nsh_ui::button()
                .variant(ButtonVariant::Default)
                .size(nsh_ui::Size::Sm)
                .min_w(px(92.0))
                .on_press(move |_: &nsh_ui::PressEvent| close())
                .child(text(move || t!("whats_new.close"))),
        );

    view()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(move || theme().background)
        .child(header)
        .child(nsh_ui::separator())
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(scroll_inner),
        )
        .child(nsh_ui::separator())
        .child(footer)
}

/// Opens the resizable standalone What's New desktop window (`640 x 680`, min `480 x 420`), or
/// focuses the existing window if it is already open.
///
/// When multi-window hosting is unavailable (such as headless tests where [`open_window`] returns
/// `None`), sets `fallback_modal` to `true` so [`whats_new_modal_overlay`] displays inline.
pub(crate) fn open_whats_new_window(fallback_modal: Option<Signal<bool>>) {
    let slot = global::<WhatsNewWindowSlot>();
    if let Some(existing) = slot.with_untracked(|s| s.window.clone()) {
        existing.focus();
        return;
    }

    let live = use_context::<crate::shell::CanvasTools>().map(|tools| tools.live);
    let mut attrs = WindowAttributes::default();
    attrs.resizable = Some(true);
    attrs.maximizable = Some(true);
    attrs.minimizable = Some(true);
    attrs.min_size = Some(Some(size(
        px(WHATS_NEW_MIN_WIDTH),
        px(WHATS_NEW_MIN_HEIGHT),
    )));

    let win = nsh_core::element::desktop::window()
        .id("ecclesia-whats-new")
        .kind(WindowKind::Normal)
        .title(move || t!("whats_new.window_title"))
        .default_size(size(px(WHATS_NEW_WIDTH), px(WHATS_NEW_HEIGHT)))
        .restore_bounds(true)
        .attributes(attrs)
        .on_open_change(move |ev: &OpenChange| {
            if ev.open {
                apply_whats_new_window_icon(live);
            } else {
                let _ = slot.try_set(WhatsNewWindowSlot { window: None });
            }
        })
        .content(move || {
            crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme();
            spawn(async move {
                next_frame().await;
                apply_whats_new_window_icon(live);
            });
            let close = move || {
                if let Some(win) = slot.with_untracked(|s| s.window.clone()) {
                    let _ = slot.try_set(WhatsNewWindowSlot { window: None });
                    win.close();
                } else {
                    current_window().close();
                }
            };
            let in_fields = KeyOptions {
                when: When::Always,
                ..KeyOptions::default()
            };
            on_key_with("escape", in_fields, move |_| close());
            view()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .direction(move || match live {
                    Some(live) => live.read(crate::l10n::direction),
                    None => crate::l10n::direction(&crate::settings::shared()),
                })
                .bg(move || theme().background)
                .child(whats_new_panel(live, close))
        });

    match open_window(win) {
        Some(win_ref) => {
            let _ = slot.try_set(WhatsNewWindowSlot {
                window: Some(win_ref),
            });
            if let Some(modal) = fallback_modal {
                let _ = modal.try_set(false);
            }
        }
        None => {
            if let Some(modal) = fallback_modal {
                let _ = modal.try_set(true);
            }
        }
    }
}

/// Renders the What's New dialog inside an inline modal overlay whenever `open.get()` is `true`.
///
/// Pressing Escape, clicking outside the card, or clicking **Close** sets `open` back to `false`.
pub(crate) fn whats_new_modal_overlay(open: Signal<bool>) -> impl IntoElement {
    let live = use_context::<crate::shell::CanvasTools>().map(|tools| tools.live);
    let close = move || {
        let _ = open.try_set(false);
    };

    when(
        move || open.get(),
        move || {
            crate::ui_theme_bridge::provide_ecclesia_nsh_ui_theme();
            let card = view()
                .w(px(WHATS_NEW_WIDTH))
                .h(px(WHATS_NEW_HEIGHT))
                .max_w(relative(0.92))
                .max_h(relative(0.86))
                .rounded(px(12.0))
                .border_curve(BorderCurve::Continuous)
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .shadow_lg()
                .overflow_hidden()
                .direction(move || match live {
                    Some(live) => live.read(crate::l10n::direction),
                    None => crate::l10n::direction(&crate::settings::shared()),
                })
                .child(whats_new_panel(live, close));
            dismissible_dialog(
                t!("whats_new.window_title"),
                DialogPlacement::Centered { top: px(48.0) },
                close,
                card,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_intro_notice_categories_and_multiline_bullets() {
        let md = "\
# Release v0.2.0

First intro paragraph with [release link](https://example.com/notes).

Second intro paragraph referencing `settings.toml`.

> [!IMPORTANT]
> Back up custom themes before upgrading.
> Settings migrate automatically.

## Breaking Changes

- **Config format**: Migrated legacy keys from `old.toml`
  into the unified `settings.toml` file.

### Features

- **Dark paper sync** Automatically adjusts PDF paper colors when toggling appearance.
- **Fast search**: Jump across headings and [annotations](https://example.com/docs).

## Improvements

* **Startup speed:** Reduced cold start work.

## Bug Fixes

- Fixed a crash when closing **empty** split panes.

### Custom Notes

- Plain informational note.
";

        let parsed = parse_release_notes(md);
        assert_eq!(
            parsed.intro,
            vec![
                "First intro paragraph with release link.",
                "Second intro paragraph referencing settings.toml.",
            ]
        );
        assert_eq!(
            parsed.notice.as_deref(),
            Some("Back up custom themes before upgrading. Settings migrate automatically.")
        );

        let kinds: Vec<ReleaseCategoryKind> = parsed.categories.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ReleaseCategoryKind::Breaking,
                ReleaseCategoryKind::Features,
                ReleaseCategoryKind::Improvements,
                ReleaseCategoryKind::Fixes,
                ReleaseCategoryKind::Other,
            ]
        );

        assert_eq!(
            parsed.categories[0].items[0],
            ReleaseNoteItem {
                label: Some("Config format".to_owned()),
                body: "Migrated legacy keys from old.toml into the unified settings.toml file."
                    .to_owned(),
            }
        );
        assert_eq!(
            parsed.categories[1].items[0],
            ReleaseNoteItem {
                label: Some("Dark paper sync".to_owned()),
                body: "Automatically adjusts PDF paper colors when toggling appearance.".to_owned(),
            }
        );
        assert_eq!(
            parsed.categories[1].items[1],
            ReleaseNoteItem {
                label: Some("Fast search".to_owned()),
                body: "Jump across headings and annotations.".to_owned(),
            }
        );
        assert_eq!(
            parsed.categories[2].items[0],
            ReleaseNoteItem {
                label: Some("Startup speed".to_owned()),
                body: "Reduced cold start work.".to_owned(),
            }
        );
        assert_eq!(
            parsed.categories[3].items[0],
            ReleaseNoteItem {
                label: None,
                body: "Fixed a crash when closing empty split panes.".to_owned(),
            }
        );
        assert_eq!(parsed.categories[4].title, "Custom Notes");
        assert_eq!(parsed.item_count(), 6);
    }

    #[test]
    fn classifies_english_and_arabic_category_headings() {
        let cases = [
            ("Breaking", ReleaseCategoryKind::Breaking),
            ("Breaking changes", ReleaseCategoryKind::Breaking),
            ("Upgrading", ReleaseCategoryKind::Breaking),
            ("Migration", ReleaseCategoryKind::Breaking),
            ("تغييرات جذرية", ReleaseCategoryKind::Breaking),
            ("Features", ReleaseCategoryKind::Features),
            ("New", ReleaseCategoryKind::Features),
            ("Added", ReleaseCategoryKind::Features),
            ("Highlights", ReleaseCategoryKind::Features),
            ("What's New", ReleaseCategoryKind::Features),
            ("الميزات", ReleaseCategoryKind::Features),
            ("جديد", ReleaseCategoryKind::Features),
            ("Improvements", ReleaseCategoryKind::Improvements),
            ("Changed", ReleaseCategoryKind::Improvements),
            ("Enhancements", ReleaseCategoryKind::Improvements),
            ("Performance", ReleaseCategoryKind::Improvements),
            ("Polish", ReleaseCategoryKind::Improvements),
            ("تحسينات", ReleaseCategoryKind::Improvements),
            ("Bug fixes", ReleaseCategoryKind::Fixes),
            ("Fixes", ReleaseCategoryKind::Fixes),
            ("Fixed", ReleaseCategoryKind::Fixes),
            ("Security", ReleaseCategoryKind::Fixes),
            ("إصلاحات", ReleaseCategoryKind::Fixes),
            ("Included Packs", ReleaseCategoryKind::Other),
        ];

        for (heading, expected) in cases {
            let parsed = parse_release_notes(&format!("## {heading}\n\n- Entry\n"));
            assert_eq!(parsed.categories.len(), 1, "heading `{heading}`");
            assert_eq!(parsed.categories[0].kind, expected, "heading `{heading}`");
        }
    }

    #[test]
    fn handles_notice_variants_and_inline_link_stripping() {
        let bold_notice = parse_release_notes("**Maintenance release.**\n\n## Fixes\n\n- Done.\n");
        assert_eq!(bold_notice.notice.as_deref(), Some("Maintenance release."));
        assert!(bold_notice.intro.is_empty());

        let alert_inline =
            parse_release_notes("> [!WARNING] Restart required after updating.\n\n## Fixes\n- OK");
        assert_eq!(
            alert_inline.notice.as_deref(),
            Some("Restart required after updating.")
        );

        let links = parse_release_notes(
            "## Features\n\n- **Link cleanup**: See [Guide (v2)](https://example.com/a_(b)) and [broken(url.\n",
        );
        assert_eq!(
            links.categories[0].items[0],
            ReleaseNoteItem {
                label: Some("Link cleanup".to_owned()),
                body: "See Guide (v2) and [broken(url.".to_owned(),
            }
        );
    }

    #[test]
    fn formats_release_dates_cleanly() {
        assert_eq!(format_release_date("2026-12-30T07:00:00Z"), "2026-12-30");
        assert_eq!(
            format_release_date("  2026-11-15T23:59:59+02:00  "),
            "2026-11-15"
        );
        assert_eq!(format_release_date("2026-11-15"), "2026-11-15");
        assert_eq!(format_release_date("  December 2026  "), "December 2026");
        assert_eq!(format_release_date(""), "");
    }

    #[test]
    fn embedded_releases_are_populated_clean_and_well_formed() {
        let releases = embedded_releases();
        assert!(releases.len() >= 4);
        assert_eq!(releases[0].version, "0.1.3");
        assert_eq!(releases[1].version, "0.1.2");
        assert_eq!(releases[2].version, "0.1.1");
        assert_eq!(releases[3].version, "0.1.0");

        for entry in &releases {
            assert!(!entry.version.is_empty());
            assert_eq!(entry.date.len(), 10);
            assert!(
                entry
                    .url
                    .starts_with("https://github.com/EccleSoftLabs/EcclesiaPDF/")
            );
            assert!(!entry.notes.intro.is_empty());
            assert!(!entry.notes.categories.is_empty());
            assert!(entry.notes.item_count() > 0);
            for intro in &entry.notes.intro {
                assert!(!intro.contains('\u{2014}'));
            }
            for cat in &entry.notes.categories {
                assert!(!cat.items.is_empty());
                for item in &cat.items {
                    assert!(!item.body.is_empty());
                    assert!(!item.body.contains('\u{2014}'));
                    if let Some(label) = &item.label {
                        assert!(!label.is_empty());
                        assert!(!label.contains('\u{2014}'));
                    }
                }
            }
        }
    }
}
