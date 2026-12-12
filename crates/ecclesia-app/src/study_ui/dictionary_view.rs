//! Native EcclesiaPDF Dictionary & Study Studio implementing all 4 user-selectable styles:
//! - Default (`Ecclesia Hybrid`): Editorial calm + Word Wise + LingQ 1-5 mastery + stacked multi-dict + Synonym Sprint.
//! - Style 1 (`Codex Marginalia`): Editorial scholarly marginal gloss, source tabs & Study Desk.
//! - Style 2 (`Lumina Lens`): Sleek 4-tab lens, Word Wise density, IPA pills & Focus Bento Studio.
//! - Style 3 (`Lexicon Workbench`): 3-pane GoldenDict multi-dict stack, LingQ 1-5 mastery & live FSRS rail.
//!
//! Every style shares:
//! - Live sub-millisecond queries against installed `.edp` packs in the configured download directory
//! - Bookmark icon toggle persisting portable `dictionary_bookmarks.json` with Export / Import merge
//! - Above-the-fold Synonyms, Antonyms & Related Words with recursive click-to-chain breadcrumbs
//! - Live typography (font family, font size, line spacing) bound directly to Settings -> Dictionary

use std::collections::{BTreeSet, HashSet};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ecclesia_features::dictionary::{
    BookmarkToggle, DictionaryBookmark, DictionaryBookmarkStore, InstalledEdpInfo, OfflineMeaning,
    lookup_edp_dir_filtered, scan_edp_directory,
};
use ecclesia_features::vocabulary::NewVocabularyWord;
use ecclesia_platform::speech::system_synth;
use nsh_base::{button, input, theme};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use super::StudyState;
use super::dict_settings::{
    DICTIONARY_STYLE, DICTIONARY_WORD_WISE, DictionaryStyle, DictionaryTypography, WordWiseDensity,
    color_coding_enabled, disabled_pack_ids, resolved_bookmarks_file, resolved_download_dir,
    show_relations_upfront, toggle_pack_enabled,
};
use crate::bookmarks::field;
use crate::editing::show_message;
use crate::library;
use crate::list_dialog::{card, list_dialog};
use crate::packs::format_size;
use crate::settings_window::{segment_of, segmented};
use crate::shell::app_menu::{ChromeIcon, check_mark, chrome_icon};
use crate::tabs::{Tone, action_button};

/// Hosting mode for the Dictionary & Study Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DictionaryHost {
    /// Standalone resizable native OS window (movable beside the PDF, resizable from all angles).
    StandaloneWindow,
    /// Centered in-window modal fallback when multi-window hosting is unavailable (e.g. headless tests).
    ModalFallback,
}

/// Active sub-tab inside Hybrid, Codex Marginalia, and Lumina Lens views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DictTab {
    Meanings,
    Thesaurus,
    Origins,
    Compare,
    Saved,
    Study,
}

/// Visual tone for compact inline buttons inside the dictionary studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PillTone {
    Outline,
    Primary,
    Destructive,
    Link,
    Synonym,
    Antonym,
    Related,
    /// LingQ 1-5 word mastery level (`1..=5`, `active`).
    Mastery(u8, bool),
}

fn adaptive(light: u32, dark: u32) -> AdaptiveColor {
    AdaptiveColor::new(rgb(light), rgb(dark))
}

/// Returns `(background, border, foreground)` for a LingQ 1-5 mastery pill.
fn mastery_palette(level: u8, active: bool) -> (AdaptiveColor, AdaptiveColor, AdaptiveColor) {
    match (level, active) {
        (1, true) => (
            adaptive(0x0284C7, 0x0284C7),
            adaptive(0x0369A1, 0x38BDF8),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (1, false) => (
            adaptive(0xE0F2FE, 0x0C4A6E),
            adaptive(0x7DD3FC, 0x0284C7),
            adaptive(0x0369A1, 0xBAE6FD),
        ),
        (2, true) => (
            adaptive(0xD97706, 0xD97706),
            adaptive(0xB45309, 0xFBBF24),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (2, false) => (
            adaptive(0xFEF3C7, 0x78350F),
            adaptive(0xFCD34D, 0xD97706),
            adaptive(0xB45309, 0xFDE68A),
        ),
        (3, true) => (
            adaptive(0xCA8A04, 0xCA8A04),
            adaptive(0xA16207, 0xFACC15),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (3, false) => (
            adaptive(0xFEF9C3, 0x713F12),
            adaptive(0xFDE047, 0xCA8A04),
            adaptive(0xA16207, 0xFEF08A),
        ),
        (4, true) => (
            adaptive(0x059669, 0x059669),
            adaptive(0x047857, 0x34D399),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (4, false) => (
            adaptive(0xD1FAE5, 0x064E3B),
            adaptive(0x6EE7B7, 0x059669),
            adaptive(0x047857, 0xA7F3D0),
        ),
        (_, true) => (
            adaptive(0x0F766E, 0x0D9488),
            adaptive(0x115E59, 0x2DD4BF),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (_, false) => (
            adaptive(0xF0FDFA, 0x134E4A),
            adaptive(0x99F6E4, 0x0D9488),
            adaptive(0x115E59, 0xCCFBF1),
        ),
    }
}

/// Returns `(background, foreground)` for a semantic Part-of-Speech badge.
fn pos_badge_colors(pos: &str) -> (AdaptiveColor, AdaptiveColor) {
    let low = pos.trim().to_ascii_lowercase();
    if low.starts_with("noun") || low == "n" || low == "n." {
        (
            adaptive(0xDBEAFE, 0x1E3A8A),
            adaptive(0x1D4ED8, 0xBFDBFE),
        )
    } else if low.starts_with("verb") || low == "v" || low == "v." {
        (
            adaptive(0xF3E8FF, 0x4C1D95),
            adaptive(0x7E22CE, 0xDDD6FE),
        )
    } else if low.starts_with("adj") {
        (
            adaptive(0xFEF3C7, 0x78350F),
            adaptive(0xB45309, 0xFDE68A),
        )
    } else if low.starts_with("adv") {
        (
            adaptive(0xCCFBF1, 0x134E4A),
            adaptive(0x0F766E, 0x99F6E4),
        )
    } else {
        (
            adaptive(0xF1F5F9, 0x1E293B),
            adaptive(0x475569, 0xCBD5E1),
        )
    }
}

/// Semantic highlight category for clickable inline words inside definitions and examples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineHighlight {
    None,
    Synonym,
    Antonym,
    Related,
    Mastery(u8),
    Notable,
}

fn is_common_stopword(word: &str) -> bool {
    matches!(
        word,
        "about"
            | "above"
            | "after"
            | "again"
            | "against"
            | "being"
            | "below"
            | "between"
            | "could"
            | "during"
            | "every"
            | "first"
            | "found"
            | "great"
            | "having"
            | "however"
            | "other"
            | "should"
            | "since"
            | "small"
            | "still"
            | "their"
            | "there"
            | "these"
            | "thing"
            | "think"
            | "those"
            | "three"
            | "through"
            | "under"
            | "using"
            | "where"
            | "which"
            | "while"
            | "within"
            | "without"
            | "would"
    )
}

fn clean_lookup_token(raw: &str) -> String {
    raw.trim_matches(|c: char| !c.is_alphabetic() && c != '-' && c != '\'')
        .to_owned()
}

/// Context used to color-code clickable words inside definitions and examples.
struct InlineColorCtx {
    headword_low: String,
    synonyms: HashSet<String>,
    antonyms: HashSet<String>,
    related: HashSet<String>,
    mastery: std::collections::HashMap<String, u8>,
}

impl InlineColorCtx {
    fn from_entry(agg: &AggregatedEntry, bookmarks: &DictionaryBookmarkStore) -> Self {
        let synonyms = agg
            .synonyms
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let antonyms = agg
            .antonyms
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let related = agg
            .related
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let mastery = bookmarks
            .familiarity_entries()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        Self {
            headword_low: agg.headword.to_ascii_lowercase(),
            synonyms,
            antonyms,
            related,
            mastery,
        }
    }

    fn classify(&self, cleaned: &str) -> InlineHighlight {
        if cleaned.len() < 3 {
            return InlineHighlight::None;
        }
        let low = cleaned.to_ascii_lowercase();
        if low == self.headword_low {
            return InlineHighlight::None;
        }
        if let Some(&lvl) = self.mastery.get(&low)
            && (1..=4).contains(&lvl)
        {
            return InlineHighlight::Mastery(lvl);
        }
        if self.synonyms.contains(&low) {
            return InlineHighlight::Synonym;
        }
        if self.antonyms.contains(&low) {
            return InlineHighlight::Antonym;
        }
        if self.related.contains(&low) {
            return InlineHighlight::Related;
        }
        if cleaned.len() >= 7
            && cleaned.chars().all(|c| c.is_ascii_alphabetic())
            && !is_common_stopword(&low)
        {
            return InlineHighlight::Notable;
        }
        InlineHighlight::None
    }
}

/// Renders a definition or example sentence with clickable color-coded inline words when
/// `color_coding` is enabled, or standard fluent text when disabled or very long.
fn interactive_prose(
    content: &str,
    typo: &DictionaryTypography,
    size_px: f32,
    italic: bool,
    color_coding: bool,
    ctx: &InlineColorCtx,
    on_lookup: impl Fn(String) + Copy + 'static,
) -> View {
    let words: Vec<&str> = content.split_whitespace().collect();
    if !color_coding || words.is_empty() || words.len() > 65 {
        let mut el = styled_text(content.to_owned(), typo, size_px);
        if italic {
            el = el.italic().text_color(move || theme().muted_foreground);
        } else {
            el = el.text_color(move || theme().foreground);
        }
        return view().child(el);
    }

    let has_any_highlight = words
        .iter()
        .any(|raw| ctx.classify(&clean_lookup_token(raw)) != InlineHighlight::None);
    if !has_any_highlight {
        let mut el = styled_text(content.to_owned(), typo, size_px);
        if italic {
            el = el.italic().text_color(move || theme().muted_foreground);
        } else {
            el = el.text_color(move || theme().foreground);
        }
        return view().child(el);
    }

    let mut flow = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(4.0))
        .gap_y(px(2.0));
    let mut highlight_budget = 14_usize;

    for raw in words {
        let cleaned = clean_lookup_token(raw);
        let kind = if highlight_budget > 0 {
            ctx.classify(&cleaned)
        } else {
            InlineHighlight::None
        };
        if kind != InlineHighlight::None {
            highlight_budget = highlight_budget.saturating_sub(1);
            let (bg_col, fg_col) = match kind {
                InlineHighlight::Synonym => (
                    adaptive(0xECFDF5, 0x064E3B),
                    adaptive(0x047857, 0xA7F3D0),
                ),
                InlineHighlight::Antonym => (
                    adaptive(0xFFF1F2, 0x4C0519),
                    adaptive(0xBE123C, 0xFECDD3),
                ),
                InlineHighlight::Related => (
                    adaptive(0xEEF2FF, 0x312E81),
                    adaptive(0x4338CA, 0xE0E7FF),
                ),
                InlineHighlight::Mastery(lvl) => {
                    let (bg, _, fg) = mastery_palette(lvl, false);
                    (bg, fg)
                }
                InlineHighlight::Notable => (
                    adaptive(0xF0F9FF, 0x0F2942),
                    adaptive(0x0369A1, 0x7DD3FC),
                ),
                InlineHighlight::None => unreachable!(),
            };
            let lookup_term = cleaned;
            let mut word_el = styled_text(raw.to_owned(), typo, size_px)
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg_col);
            if italic {
                word_el = word_el.italic();
            }
            flow = flow.child(
                button()
                    .on_press(move || on_lookup(lookup_term.clone()))
                    .px(px(3.5))
                    .py(px(0.5))
                    .rounded(px(4.0))
                    .bg(bg_col)
                    .child(word_el),
            );
        } else {
            let mut plain = styled_text(raw.to_owned(), typo, size_px);
            if italic {
                plain = plain.italic().text_color(move || theme().muted_foreground);
            } else {
                plain = plain.text_color(move || theme().foreground);
            }
            flow = flow.child(plain);
        }
    }
    flow
}

/// Extracted multi-dictionary summary aggregated across all returned [`OfflineMeaning`] records.
#[derive(Debug, Clone, Default)]
struct AggregatedEntry {
    headword: String,
    phonetic_us: String,
    phonetic_uk: String,
    synonyms: Vec<String>,
    antonyms: Vec<String>,
    related: Vec<String>,
    etymologies: Vec<(String, String)>,
    tags: Vec<String>,
    sources: Vec<String>,
    meanings: Vec<OfflineMeaning>,
}

impl AggregatedEntry {
    fn from_meanings(query: &str, meanings: Vec<OfflineMeaning>) -> Self {
        let mut agg = Self {
            headword: meanings
                .first()
                .map(|m| m.headword.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| query.trim().to_owned()),
            ..Self::default()
        };

        let mut syn_seen = HashSet::new();
        let mut ant_seen = HashSet::new();
        let mut rel_seen = HashSet::new();
        let mut tag_seen = HashSet::new();
        let mut src_seen = BTreeSet::new();

        for m in &meanings {
            if agg.phonetic_us.is_empty() && !m.phonetic.trim().is_empty() {
                agg.phonetic_us = m.phonetic.trim().to_owned();
            }
            if agg.phonetic_uk.is_empty() && !m.phonetic_uk.trim().is_empty() {
                agg.phonetic_uk = m.phonetic_uk.trim().to_owned();
            }
            if !m.dictionary.trim().is_empty() {
                src_seen.insert(m.dictionary.trim().to_owned());
            }
            if !m.etymology.trim().is_empty()
                && !agg
                    .etymologies
                    .iter()
                    .any(|(_, text)| text == m.etymology.trim())
            {
                agg.etymologies
                    .push((m.dictionary.clone(), m.etymology.trim().to_owned()));
            }
            collect_terms(&m.synonyms, &agg.headword, &mut syn_seen, &mut agg.synonyms, 24);
            collect_terms(&m.antonyms, &agg.headword, &mut ant_seen, &mut agg.antonyms, 16);
            if m.dictionary_id.contains("moby") {
                collect_terms(&m.definition, &agg.headword, &mut syn_seen, &mut agg.synonyms, 24);
            }
            for tag in &m.tags {
                let t = tag.trim();
                if !t.is_empty() && tag_seen.insert(t.to_lowercase()) && agg.tags.len() < 12 {
                    agg.tags.push(t.to_owned());
                }
            }
        }

        for s in agg.synonyms.iter().skip(6) {
            if rel_seen.insert(s.to_lowercase()) && agg.related.len() < 10 {
                agg.related.push(s.clone());
            }
        }
        agg.sources = src_seen.into_iter().collect();
        agg.meanings = meanings;
        agg
    }
}

fn collect_terms(
    raw: &str,
    headword: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
    limit: usize,
) {
    let hw_low = headword.to_lowercase();
    for piece in raw.split(['\n', ',', ';']) {
        let cleaned = piece.trim().trim_matches('.');
        if cleaned.is_empty() || cleaned.len() > 48 {
            continue;
        }
        let low = cleaned.to_lowercase();
        if low == hw_low || !seen.insert(low) {
            continue;
        }
        out.push(cleaned.to_owned());
        if out.len() >= limit {
            break;
        }
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Applies the user's live Dictionary font family, size, and line spacing to a [`Text`] node.
fn styled_text(content: String, typo: &DictionaryTypography, size_px: f32) -> Text {
    let lh = (size_px * typo.line_spacing).max(size_px + 2.0);
    let el = text(content).text_size(px(size_px)).line_height(px(lh));
    match typo.font_family.as_deref() {
        Some(family) if !family.is_empty() => el.font_family(SharedString::from(family.to_owned())),
        _ => el,
    }
}

fn pill_button(
    label: String,
    size_px: f32,
    tone: PillTone,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut b = button()
        .on_press(on_press)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(6.0));
    b = match tone {
        PillTone::Primary => b.bg(move || theme().primary),
        PillTone::Outline | PillTone::Destructive => b
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background),
        PillTone::Link => b,
        PillTone::Synonym => b
            .border_1()
            .border_color(adaptive(0xA7F3D0, 0x10B981))
            .bg(adaptive(0xECFDF5, 0x064E3B)),
        PillTone::Antonym => b
            .border_1()
            .border_color(adaptive(0xFECDD3, 0xF43F5E))
            .bg(adaptive(0xFFF1F2, 0x4C0519)),
        PillTone::Related => b
            .border_1()
            .border_color(adaptive(0xC7D2FE, 0x818CF8))
            .bg(adaptive(0xEEF2FF, 0x312E81)),
        PillTone::Mastery(lvl, active) => {
            let (bg, border, _) = mastery_palette(lvl, active);
            b.border_1().border_color(border).bg(bg)
        }
    };
    let bold_weight = matches!(
        tone,
        PillTone::Primary | PillTone::Link | PillTone::Mastery(_, true)
    );
    b.child(
        text(label)
            .text_size(px(size_px))
            .font_weight(if bold_weight {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(move || match tone {
                PillTone::Primary => theme().primary_foreground,
                PillTone::Outline => theme().foreground,
                PillTone::Destructive => theme().destructive,
                PillTone::Link => theme().primary,
                PillTone::Synonym => adaptive(0x047857, 0xA7F3D0),
                PillTone::Antonym => adaptive(0xBE123C, 0xFECDD3),
                PillTone::Related => adaptive(0x4338CA, 0xE0E7FF),
                PillTone::Mastery(lvl, active) => mastery_palette(lvl, active).2,
            }),
    )
}

fn speak_word(word: &str) {
    if word.trim().is_empty() {
        return;
    }
    if let Ok(mut synth) = system_synth() {
        let _ = synth.speak(word.trim());
    }
}

/// Modal fallback dialog wrapper for headless tests or platforms without multi-window hosting.
pub(crate) fn dictionary_studio_dialog(state: StudyState) -> impl IntoElement {
    let close = move || state.close_dictionary();
    let content = dictionary_studio_content(state, close, DictionaryHost::ModalFallback);
    list_dialog(t!("command.dictionary"), close, card(content))
}

/// Full native Dictionary & Study Studio content supporting all 4 switchable designs.
pub(crate) fn dictionary_studio_content(
    state: StudyState,
    close: impl Fn() + Copy + 'static,
    host: DictionaryHost,
) -> View {
    let live = state.live;

    let query = signal(String::new());
    let results = signal(Vec::<OfflineMeaning>::new());
    let lookup_us = signal(0_u128);
    let active_tab = signal(DictTab::Meanings);
    let source_filter = signal(String::from("All"));
    let trail = signal(Vec::<String>::new());
    let bm_rev = signal(0_u64);
    let study_idx = signal(0_usize);
    let study_revealed = signal(false);
    let quiz_idx = signal(0_usize);
    let quiz_score = signal(0_usize);
    let quiz_feedback = signal(String::new());
    let status_note = signal(String::new());

    let bm_path_init = live.read(resolved_bookmarks_file);
    if let Ok(loaded) = DictionaryBookmarkStore::load_from_file(&bm_path_init) {
        state.dict_bookmarks.with(|slot| *slot = loaded);
    }

    let run_lookup = move |term: String, push_trail: bool| {
        let trimmed = term.trim().to_owned();
        query.set(trimmed.clone());
        if trimmed.is_empty() {
            results.set(Vec::new());
            lookup_us.set(0);
            return;
        }
        let started = Instant::now();
        let download_dir = live.read(resolved_download_dir);
        let disabled = live.read(disabled_pack_ids);
        let packs_dir = crate::packs::packs_root();

        let mut merged =
            lookup_edp_dir_filtered(&download_dir, &trimmed, &disabled).unwrap_or_default();
        let legacy = state
            .dictionary
            .with(|idx| idx.lookup_with_kaikki(&trimmed, &packs_dir))
            .unwrap_or_default();
        for m in legacy {
            let dup = merged.iter().any(|e| {
                e.dictionary_id == m.dictionary_id
                    && e.headword == m.headword
                    && e.definition == m.definition
            });
            if !dup {
                merged.push(m);
            }
        }
        lookup_us.set(started.elapsed().as_micros());
        results.set(merged);
        source_filter.set(String::from("All"));
        if push_trail {
            trail.update(|hist| {
                if hist.last().map(String::as_str) != Some(trimmed.as_str()) {
                    hist.push(trimmed);
                    if hist.len() > 10 {
                        hist.remove(0);
                    }
                }
            });
        }
    };

    let last_pending_seq = stored(0_u64);
    effect(move || {
        let (seq, term) = state.dict_pending_lookup.get();
        if seq == 0 || term.is_empty() {
            return;
        }
        let is_new = last_pending_seq.with(|prev| {
            if *prev == seq {
                false
            } else {
                *prev = seq;
                true
            }
        });
        if is_new {
            active_tab.set(DictTab::Meanings);
            run_lookup(term, true);
        }
    });

    let persist_bookmarks = move || {
        let dest = live.read(resolved_bookmarks_file);
        let save_res = state.dict_bookmarks.with(|store| store.save_to_file(&dest));
        if let Err(err) = save_res {
            status_note.set(format!("Could not save bookmarks: {err}"));
        }
        bm_rev.update(|n| *n += 1);
        state.dict_overlay_rev.update(|n| *n += 1);
    };

    let toggle_bookmark_for = move |entry: AggregatedEntry| {
        if entry.headword.trim().is_empty() {
            return;
        }
        let primary = entry.meanings.first().cloned().unwrap_or_else(|| OfflineMeaning {
            headword: entry.headword.clone(),
            ..OfflineMeaning::default()
        });
        let mut bm = DictionaryBookmark::from_meaning(&primary, now_secs());
        if !entry.synonyms.is_empty() {
            bm.synonyms = entry.synonyms.join(", ");
        }
        if !entry.antonyms.is_empty() {
            bm.antonyms = entry.antonyms.join(", ");
        }
        if !entry.etymologies.is_empty() {
            bm.etymology = entry.etymologies[0].1.clone();
        }
        let outcome = state.dict_bookmarks.with(|store| store.toggle(bm, now_secs()));
        persist_bookmarks();
        match outcome {
            BookmarkToggle::Added => {
                status_note.set(format!(
                    "Bookmarked \"{}\" -> {}",
                    entry.headword,
                    live.read(resolved_bookmarks_file).display()
                ));
            }
            BookmarkToggle::Removed => {
                status_note.set(format!("Removed bookmark for \"{}\".", entry.headword));
            }
        }
    };

    let mine_to_study = move |entry: AggregatedEntry| {
        if entry.headword.trim().is_empty() {
            return;
        }
        let def = entry
            .meanings
            .first()
            .map(|m| m.definition.clone())
            .unwrap_or_default();
        let dict_id = entry
            .meanings
            .first()
            .map(|m| m.dictionary_id.clone())
            .unwrap_or_else(|| "offline-edp".to_owned());
        let _ = state.vocabulary.with(|v| {
            v.add(
                NewVocabularyWord {
                    word: &entry.headword,
                    definition: &def,
                    dictionary_id: &dict_id,
                    ..NewVocabularyWord::default()
                },
                now_secs(),
            )
        });
        if let Some(store) = library::store() {
            let snapshot = state.vocabulary.with(|v| v.clone());
            let _ = store.write(move |tx| {
                snapshot.save_to_store(tx).map_err(|e| {
                    ecclesia_store::Error::Io(std::io::Error::other(e.to_string()))
                })
            });
        }
        status_note.set(format!("Mined \"{}\" to Study Vocabulary.", entry.headword));
    };

    let export_bookmarks_backup = move || {
        let dlg = SaveDialog::new()
            .title(t!("settings.dict_export_backup"))
            .filter(FileFilter::new("JSON", ["json"]));
        let answer = pick_save_path(dlg);
        spawn(async move {
            if let Ok(Some(dest)) = answer.await {
                let res = state
                    .dict_bookmarks
                    .with(|store| store.export_backup(&dest).map(|()| store.len()));
                match res {
                    Ok(n) => {
                        status_note.set(format!("Backed up {n} saved words to {}", dest.display()));
                    }
                    Err(err) => status_note.set(err.to_string()),
                }
            }
        });
    };

    let import_bookmarks_backup = move || {
        let dlg = OpenDialog::files()
            .title(t!("settings.dict_import_backup"))
            .filter(FileFilter::new("JSON", ["json"]));
        let answer = pick_paths(dlg);
        spawn(async move {
            if let Ok(Some(paths)) = answer.await
                && let Some(src) = paths.into_iter().next()
            {
                let res = state.dict_bookmarks.with(|store| store.import_merge_file(&src));
                match res {
                    Ok(rep) => {
                        persist_bookmarks();
                        status_note.set(format!(
                            "Merged backup: +{} added, {} updated, {} unchanged.",
                            rep.added, rep.updated, rep.unchanged
                        ));
                    }
                    Err(err) => status_note.set(err.to_string()),
                }
            }
        });
    };

    let import_tsv = move || {
        let dlg = OpenDialog::files()
            .title(t!("study.dict.import"))
            .filter(FileFilter::new(t!("study.dict.filter"), ["tsv", "txt"]));
        let answer = pick_paths(dlg);
        spawn(async move {
            let Ok(Some(paths)) = answer.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let Ok(raw) = std::fs::read(&path) else {
                return;
            };
            let res = state
                .dictionary
                .with(|idx| idx.load_tsv(&raw, "local", "Local TSV"));
            if let Err(err) = res {
                show_message(t!("command.dictionary"), err.to_string());
            } else {
                let q = untracked(|| query.get());
                run_lookup(q, false);
            }
        });
    };

    let body = dynamic(move || {
        let _ = bm_rev.get();
        let style = live.read(|s| DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)));
        let typo = live.read(DictionaryTypography::from_settings);
        let show_rel = live.read(show_relations_upfront);
        let color_coding = live.read(color_coding_enabled);
        let ww = live.read(|s| WordWiseDensity::from_setting(s.text(DICTIONARY_WORD_WISE)));
        let download_dir = live.read(resolved_download_dir);
        let disabled = live.read(disabled_pack_ids);
        let installed_packs: Vec<InstalledEdpInfo> = scan_edp_directory(&download_dir);

        let cur_query = query.get();
        let list = results.get();
        let agg = AggregatedEntry::from_meanings(&cur_query, list);
        let inline_ctx = state
            .dict_bookmarks
            .with(|store| InlineColorCtx::from_entry(&agg, store));
        let elapsed = lookup_us.get();
        let saved_count = state.dict_bookmarks.with(|s| s.len());
        let is_saved = !agg.headword.is_empty()
            && state
                .dict_bookmarks
                .with(|s| s.is_bookmarked(&agg.headword));
        let familiarity = if agg.headword.is_empty() {
            1
        } else {
            state.dict_bookmarks.with(|s| s.familiarity(&agg.headword))
        };

        let dialog_width = match style {
            DictionaryStyle::EcclesiaHybrid => 760.0,
            DictionaryStyle::CodexMarginalia => 680.0,
            DictionaryStyle::LuminaLens => 640.0,
            DictionaryStyle::LexiconWorkbench => 920.0,
        };

        let style_bar = segmented()
            .child(segment_of(
                move || t!("settings.dict_style.hybrid"),
                move || style == DictionaryStyle::EcclesiaHybrid,
                move || {
                    live.change(|s| {
                        s.set_text(
                            DICTIONARY_STYLE,
                            DictionaryStyle::EcclesiaHybrid.to_setting(),
                        );
                    });
                },
            ))
            .child(segment_of(
                move || t!("settings.dict_style.codex"),
                move || style == DictionaryStyle::CodexMarginalia,
                move || {
                    live.change(|s| {
                        s.set_text(
                            DICTIONARY_STYLE,
                            DictionaryStyle::CodexMarginalia.to_setting(),
                        );
                    });
                },
            ))
            .child(segment_of(
                move || t!("settings.dict_style.lumina"),
                move || style == DictionaryStyle::LuminaLens,
                move || {
                    live.change(|s| {
                        s.set_text(DICTIONARY_STYLE, DictionaryStyle::LuminaLens.to_setting());
                    });
                },
            ))
            .child(segment_of(
                move || t!("settings.dict_style.workbench"),
                move || style == DictionaryStyle::LexiconWorkbench,
                move || {
                    live.change(|s| {
                        s.set_text(
                            DICTIONARY_STYLE,
                            DictionaryStyle::LexiconWorkbench.to_setting(),
                        );
                    });
                },
            ));

        let header = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(chrome_icon(ChromeIcon::RailLibrary, 16.0, move || {
                        theme().primary
                    }))
                    .child(
                        text(move || t!("command.dictionary"))
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().popover_foreground),
                    ),
            )
            .child(style_bar)
            .child(action_button("study.dict.import", Tone::Plain, import_tsv));

        // Bookmark icon button right in the dictionary header!
        let agg_bm = agg.clone();
        let bookmark_btn = button()
            .on_press(move || toggle_bookmark_for(agg_bm.clone()))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(move || {
                if is_saved {
                    theme().primary
                } else {
                    theme().border
                }
            })
            .bg(move || {
                if is_saved {
                    theme().accent
                } else {
                    theme().background
                }
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(chrome_icon(
                        if is_saved {
                            ChromeIcon::BookmarkFilled
                        } else {
                            ChromeIcon::RailBookmarks
                        },
                        15.0,
                        move || {
                            if is_saved {
                                theme().primary
                            } else {
                                theme().muted_foreground
                            }
                        },
                    ))
                    .child(
                        text(if is_saved {
                            t!("study.dict.bookmark_remove")
                        } else {
                            t!("study.dict.bookmark_add")
                        })
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || {
                            if is_saved {
                                theme().primary
                            } else {
                                theme().foreground
                            }
                        }),
                    ),
            );

        let search_row = view()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                view().flex_1().child(
                    field(input().value(move || query.get()))
                        .on_change(move |s: &str| query.set(s.to_owned()))
                        .on_submit(move |s: &str| run_lookup(s.to_owned(), true))
                        .placeholder(t!("study.dict.placeholder"))
                        .label(t!("command.dictionary"))
                        .auto_focus(true),
                ),
            )
            .child(crate::shell::primary_button("study.dict.lookup", move || {
                let q = untracked(|| query.get());
                run_lookup(q, true);
            }))
            .child(bookmark_btn);

        let hist = trail.get();
        let trail_bar = if hist.len() > 1 {
            hist.iter()
                .enumerate()
                .fold(
                    view().flex_row().flex_wrap().items_center().gap_1().child(
                        text("Trail:")
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                    ),
                    |row, (idx, w)| {
                        let word_jump = w.clone();
                        let label = if idx + 1 < hist.len() {
                            format!("{w} >")
                        } else {
                            w.clone()
                        };
                        row.child(pill_button(label, 11.0, PillTone::Link, move || {
                            trail.update(|t| t.truncate(idx + 1));
                            run_lookup(word_jump.clone(), false);
                        }))
                    },
                )
        } else {
            view()
        };

        let build_saved_panel = |typo: &DictionaryTypography| -> View {
            let items = state
                .dict_bookmarks
                .with(|s| s.list_recent().into_iter().cloned().collect::<Vec<_>>());
            let backup_file = live.read(resolved_bookmarks_file);
            let top = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .p_2()
                .rounded(px(6.0))
                .bg(move || theme().muted)
                .child(
                    text(format!("Backup file: {}", backup_file.display()))
                        .flex_1()
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(action_button(
                    "settings.dict_export_backup",
                    Tone::Plain,
                    export_bookmarks_backup,
                ))
                .child(action_button(
                    "settings.dict_import_backup",
                    Tone::Plain,
                    import_bookmarks_backup,
                ));

            if items.is_empty() {
                return view().gap_2().child(top).child(
                    styled_text(
                        "No bookmarked words yet. Look up a word and click the Bookmark icon to save it here."
                            .to_owned(),
                        typo,
                        typo.meta_size(),
                    )
                    .text_color(move || theme().muted_foreground),
                );
            }

            items.into_iter().fold(view().gap_2().child(top), |col, bm| {
                let hw_open = bm.headword.clone();
                let hw_del = bm.headword.clone();
                col.child(
                    view()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .gap_1()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(pill_button(
                                    format!(
                                        "{}  ({})  [Level {}/5]",
                                        bm.headword, bm.part_of_speech, bm.familiarity
                                    ),
                                    typo.font_size,
                                    if color_coding {
                                        PillTone::Mastery(bm.familiarity, false)
                                    } else {
                                        PillTone::Link
                                    },
                                    move || {
                                        active_tab.set(DictTab::Meanings);
                                        run_lookup(hw_open.clone(), true);
                                    },
                                ))
                                .child(pill_button(
                                    "Remove".to_owned(),
                                    11.0,
                                    PillTone::Outline,
                                    move || {
                                        state
                                            .dict_bookmarks
                                            .with(|s| s.remove(&hw_del, now_secs()));
                                        persist_bookmarks();
                                    },
                                )),
                        )
                        .child(
                            styled_text(bm.definition, typo, typo.meta_size())
                                .text_color(move || theme().muted_foreground),
                        ),
                )
            })
        };

        let build_study_panel = |typo: &DictionaryTypography, show_quiz: bool| -> View {
            let cards = state
                .dict_bookmarks
                .with(|s| s.list_recent().into_iter().cloned().collect::<Vec<_>>());
            if cards.is_empty() {
                return view()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .child(
                        styled_text(
                            "Bookmark words in the dictionary to practice them here with active recall and Synonym Sprint."
                                .to_owned(),
                            typo,
                            typo.font_size,
                        )
                        .text_color(move || theme().muted_foreground),
                    );
            }
            let idx = study_idx.get() % cards.len();
            let card_item = &cards[idx];
            let rev_now = study_revealed.get();
            let hw_speak = card_item.headword.clone();
            let hw_good = card_item.headword.clone();
            let hw_hard = card_item.headword.clone();
            let cur_fam = card_item.familiarity;

            let mut pane = view()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .child(
                            text(format!(
                                "FSRS Active Recall ({}/{}) - Mastery {}/5",
                                idx + 1,
                                cards.len(),
                                cur_fam
                            ))
                            .text_size(px(11.5))
                            .text_color(move || theme().muted_foreground),
                        )
                        .child(pill_button(
                            "Pronounce".to_owned(),
                            11.0,
                            PillTone::Outline,
                            move || speak_word(&hw_speak),
                        )),
                )
                .child(
                    styled_text(
                        if rev_now {
                            format!("{} ({})", card_item.headword, card_item.part_of_speech)
                        } else {
                            format!("Recall definition for: {}", card_item.headword)
                        },
                        typo,
                        typo.headword_size(),
                    )
                    .font_weight(FontWeight::BOLD)
                    .text_color(move || theme().popover_foreground),
                );

            if rev_now {
                pane = pane
                    .child(
                        styled_text(card_item.definition.clone(), typo, typo.font_size)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child(pill_button(
                                "Again (10m)".to_owned(),
                                12.0,
                                PillTone::Outline,
                                move || {
                                    state
                                        .dict_bookmarks
                                        .with(|s| s.set_familiarity(&hw_hard, 1, now_secs()));
                                    persist_bookmarks();
                                    study_revealed.set(false);
                                    study_idx.update(|i| *i += 1);
                                },
                            ))
                            .child(pill_button(
                                "Good (+1 Mastery)".to_owned(),
                                12.0,
                                PillTone::Primary,
                                move || {
                                    let next = (cur_fam + 1).min(5);
                                    state
                                        .dict_bookmarks
                                        .with(|s| s.set_familiarity(&hw_good, next, now_secs()));
                                    persist_bookmarks();
                                    study_revealed.set(false);
                                    study_idx.update(|i| *i += 1);
                                },
                            )),
                    );
            } else {
                pane = pane.child(pill_button(
                    "Reveal Answer".to_owned(),
                    12.5,
                    PillTone::Primary,
                    move || study_revealed.set(true),
                ));
            }

            if show_quiz && !cards.is_empty() {
                let q_i = quiz_idx.get() % cards.len();
                let target = &cards[q_i];
                let first_syn = target
                    .synonyms
                    .split(',')
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .unwrap_or(&target.headword)
                    .to_owned();
                let mut opts = vec![first_syn.clone()];
                for other in &cards {
                    if other.key != target.key {
                        let cand = other
                            .synonyms
                            .split(',')
                            .map(str::trim)
                            .find(|s| !s.is_empty())
                            .unwrap_or(&other.headword)
                            .to_owned();
                        if !opts.contains(&cand) && opts.len() < 4 {
                            opts.push(cand);
                        }
                    }
                }
                opts.sort();
                let mut quiz_box = view()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .gap_2()
                    .child(
                        text(format!(
                            "Synonym Sprint (Score: {}) - Closest match for \"{}\":",
                            quiz_score.get(),
                            target.headword
                        ))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                    );
                let mut row = view().flex_row().flex_wrap().gap_2();
                for opt in opts {
                    let is_ok = opt == first_syn;
                    let answer_copy = first_syn.clone();
                    row = row.child(pill_button(opt, 12.0, PillTone::Outline, move || {
                        if is_ok {
                            quiz_score.update(|n| *n += 1);
                            quiz_feedback.set("Correct!".to_owned());
                        } else {
                            quiz_feedback.set(format!("Answer: {answer_copy}"));
                        }
                        quiz_idx.update(|n| *n += 1);
                    }));
                }
                quiz_box = quiz_box.child(row);
                let fb = quiz_feedback.get();
                if !fb.is_empty() {
                    quiz_box = quiz_box.child(
                        text(fb)
                            .text_size(px(11.5))
                            .text_color(move || theme().primary),
                    );
                }
                return view().gap_2().child(pane).child(quiz_box);
            }
            pane
        };

        let build_relations_block =
            |agg: &AggregatedEntry, typo: &DictionaryTypography, full: bool| -> View {
                let max_s = if full { 24 } else { 6 };
                let max_a = if full { 16 } else { 4 };
                let max_r = if full { 12 } else { 4 };
                if agg.synonyms.is_empty() && agg.antonyms.is_empty() && agg.related.is_empty() {
                    return view();
                }
                let mut box_el = view()
                    .p(px(10.0))
                    .rounded(px(7.0))
                    .bg(move || theme().muted)
                    .gap(px(6.0));
                if !agg.synonyms.is_empty() {
                    let row = agg.synonyms.iter().take(max_s).fold(
                        view().flex_row().flex_wrap().items_center().gap_1().child(
                            text("Synonyms:")
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || {
                                    if color_coding {
                                        adaptive(0x047857, 0x34D399)
                                    } else {
                                        theme().primary
                                    }
                                }),
                        ),
                        |r, w| {
                            let w_click = w.clone();
                            let tone = if color_coding {
                                PillTone::Synonym
                            } else {
                                PillTone::Outline
                            };
                            r.child(pill_button(w.clone(), typo.meta_size(), tone, move || {
                                active_tab.set(DictTab::Meanings);
                                run_lookup(w_click.clone(), true);
                            }))
                        },
                    );
                    box_el = box_el.child(row);
                }
                if !agg.antonyms.is_empty() {
                    let row = agg.antonyms.iter().take(max_a).fold(
                        view().flex_row().flex_wrap().items_center().gap_1().child(
                            text("Antonyms:")
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || {
                                    if color_coding {
                                        adaptive(0xBE123C, 0xFB7185)
                                    } else {
                                        theme().destructive
                                    }
                                }),
                        ),
                        |r, w| {
                            let w_click = w.clone();
                            let tone = if color_coding {
                                PillTone::Antonym
                            } else {
                                PillTone::Destructive
                            };
                            r.child(pill_button(w.clone(), typo.meta_size(), tone, move || {
                                active_tab.set(DictTab::Meanings);
                                run_lookup(w_click.clone(), true);
                            }))
                        },
                    );
                    box_el = box_el.child(row);
                }
                if !agg.related.is_empty() {
                    let row = agg.related.iter().take(max_r).fold(
                        view().flex_row().flex_wrap().items_center().gap_1().child(
                            text("Related:")
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || {
                                    if color_coding {
                                        adaptive(0x4338CA, 0x818CF8)
                                    } else {
                                        theme().muted_foreground
                                    }
                                }),
                        ),
                        |r, w| {
                            let w_click = w.clone();
                            let tone = if color_coding {
                                PillTone::Related
                            } else {
                                PillTone::Outline
                            };
                            r.child(pill_button(w.clone(), typo.meta_size(), tone, move || {
                                active_tab.set(DictTab::Meanings);
                                run_lookup(w_click.clone(), true);
                            }))
                        },
                    );
                    box_el = box_el.child(row);
                }
                box_el
            };

        let build_headword_banner = |agg: &AggregatedEntry, typo: &DictionaryTypography| -> View {
            if agg.headword.is_empty() {
                return view();
            }
            let hw_us = agg.headword.clone();
            let hw_uk = agg.headword.clone();
            let agg_mine = agg.clone();
            let mut row = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .gap(px(2.0))
                        .child(
                            styled_text(agg.headword.clone(), typo, typo.headword_size())
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().popover_foreground),
                        )
                        .child(
                            text(format!(
                                "{}  {}",
                                if agg.phonetic_us.is_empty() {
                                    String::new()
                                } else {
                                    format!("US {}", agg.phonetic_us)
                                },
                                if agg.phonetic_uk.is_empty() {
                                    String::new()
                                } else {
                                    format!("UK {}", agg.phonetic_uk)
                                }
                            ))
                            .text_size(px(typo.meta_size()))
                            .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(pill_button(
                            t!("study.dict.pronounce_us"),
                            11.5,
                            PillTone::Outline,
                            move || speak_word(&hw_us),
                        ))
                        .child(pill_button(
                            t!("study.dict.pronounce_uk"),
                            11.5,
                            PillTone::Outline,
                            move || speak_word(&hw_uk),
                        ))
                        .child(pill_button(
                            t!("study.dict.mine_study"),
                            11.5,
                            PillTone::Primary,
                            move || mine_to_study(agg_mine.clone()),
                        )),
                );
            if !agg.tags.is_empty() {
                let tag_strip = agg.tags.iter().take(6).fold(
                    view().flex_row().flex_wrap().gap_1(),
                    |strip, tag| {
                        strip.child(
                            view()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(move || theme().accent)
                                .child(
                                    text(tag.clone())
                                        .text_size(px(10.5))
                                        .text_color(move || theme().accent_foreground),
                                ),
                        )
                    },
                );
                row = view().gap_1().child(row).child(tag_strip);
            }
            row
        };

        let build_fam_bar = |headword: &str, cur_level: u8| -> View {
            let hw = headword.to_owned();
            (1_u8..=5).fold(
                view().flex_row().items_center().gap_1().child(
                    text("Mastery:")
                        .text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().muted_foreground),
                ),
                |row, lvl| {
                    let lbl = match lvl {
                        1 => "1 New",
                        2 => "2 Seen",
                        3 => "3 Learning",
                        4 => "4 Familiar",
                        _ => "5 Known",
                    };
                    let tone = if color_coding {
                        PillTone::Mastery(lvl, cur_level == lvl)
                    } else if cur_level == lvl {
                        PillTone::Primary
                    } else {
                        PillTone::Outline
                    };
                    let hw_c = hw.clone();
                    row.child(pill_button(lbl.to_owned(), 10.5, tone, move || {
                        if !hw_c.is_empty() {
                            state
                                .dict_bookmarks
                                .with(|s| s.set_familiarity(&hw_c, lvl, now_secs()));
                            persist_bookmarks();
                        }
                    }))
                },
            )
        };

        let build_sense_list = |meanings: &[OfflineMeaning], typo: &DictionaryTypography| -> View {
            if meanings.is_empty() {
                return view().p_3().child(
                    styled_text(t!("study.dict.empty"), typo, typo.font_size)
                        .text_color(move || theme().muted_foreground),
                );
            }
            let click_word = move |word: String| {
                active_tab.set(DictTab::Meanings);
                run_lookup(word, true);
            };
            meanings.iter().enumerate().fold(view().gap_2(), |col, (i, m)| {
                let pos_header = if color_coding {
                    let (pos_bg, pos_fg) = pos_badge_colors(&m.part_of_speech);
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            text(format!("{}.", i + 1))
                                .text_size(px(typo.meta_size()))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view()
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(99.0))
                                .bg(pos_bg)
                                .child(
                                    text(m.part_of_speech.clone())
                                        .text_size(px((typo.meta_size() - 1.0).max(10.0)))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pos_fg),
                                ),
                        )
                } else {
                    view().child(
                        text(format!("{}. {}", i + 1, m.part_of_speech))
                            .text_size(px(typo.meta_size()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().primary),
                    )
                };
                let mut item = view()
                    .p(px(10.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .gap(px(5.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(pos_header)
                            .child(
                                text(m.dictionary.clone())
                                    .text_size(px(11.0))
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(interactive_prose(
                        &m.definition,
                        typo,
                        typo.font_size,
                        false,
                        color_coding,
                        &inline_ctx,
                        click_word,
                    ));
                if !m.example.trim().is_empty() {
                    let quote = format!("\"{}\"", m.example.trim());
                    item = item.child(interactive_prose(
                        &quote,
                        typo,
                        typo.meta_size(),
                        true,
                        color_coding,
                        &inline_ctx,
                        click_word,
                    ));
                }
                col.child(item)
            })
        };

        let build_origins_view = |agg: &AggregatedEntry, typo: &DictionaryTypography| -> View {
            let mut box_el = view().gap_2().child(build_headword_banner(agg, typo));
            if agg.etymologies.is_empty() {
                box_el = box_el.child(
                    styled_text(
                        "No etymology note recorded for this term in the active packs.".to_owned(),
                        typo,
                        typo.meta_size(),
                    )
                    .text_color(move || theme().muted_foreground),
                );
            } else {
                for (src, et) in &agg.etymologies {
                    box_el = box_el.child(
                        view()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .gap_1()
                            .child(
                                text(src.clone())
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().primary),
                            )
                            .child(
                                styled_text(et.clone(), typo, typo.font_size)
                                    .text_color(move || theme().foreground),
                            ),
                    );
                }
            }
            box_el
        };

        let ww_label = match ww {
            WordWiseDensity::Off => "Word Wise: Off",
            WordWiseDensity::RareC2 => "Word Wise: Rare C2",
            WordWiseDensity::AcademicC1 => "Word Wise: Academic C1+",
            WordWiseDensity::All => "Word Wise: All",
        };

        let main_content: View = match style {
            DictionaryStyle::EcclesiaHybrid => {
                let tab = active_tab.get();
                let tab_bar = view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        segmented()
                            .child(segment_of(
                                || String::from("Stacked Dicts"),
                                move || tab == DictTab::Meanings || tab == DictTab::Compare,
                                move || active_tab.set(DictTab::Meanings),
                            ))
                            .child(segment_of(
                                move || t!("study.dict.thesaurus"),
                                move || tab == DictTab::Thesaurus,
                                move || active_tab.set(DictTab::Thesaurus),
                            ))
                            .child(segment_of(
                                move || t!("study.dict.origins"),
                                move || tab == DictTab::Origins,
                                move || active_tab.set(DictTab::Origins),
                            ))
                            .child(segment_of(
                                move || format!("{} ({saved_count})", t!("study.dict.saved_tab")),
                                move || tab == DictTab::Saved,
                                move || active_tab.set(DictTab::Saved),
                            ))
                            .child(segment_of(
                                || String::from("Study & Sprint"),
                                move || tab == DictTab::Study,
                                move || active_tab.set(DictTab::Study),
                            )),
                    )
                    .child(
                        view()
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(99.0))
                            .bg(move || {
                                if color_coding && ww != WordWiseDensity::Off {
                                    adaptive(0xFEF3C7, 0x78350F)
                                } else {
                                    theme().accent
                                }
                            })
                            .child(
                                text(ww_label)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        if color_coding && ww != WordWiseDensity::Off {
                                            adaptive(0xB45309, 0xFDE68A)
                                        } else {
                                            theme().accent_foreground
                                        }
                                    }),
                            ),
                    );

                let inner = match tab {
                    DictTab::Saved => build_saved_panel(&typo),
                    DictTab::Study => build_study_panel(&typo, true),
                    DictTab::Thesaurus => view()
                        .gap_2()
                        .child(build_headword_banner(&agg, &typo))
                        .child(build_relations_block(&agg, &typo, true)),
                    DictTab::Origins => build_origins_view(&agg, &typo),
                    DictTab::Meanings | DictTab::Compare => {
                        let mut v = view().gap_2().child(build_headword_banner(&agg, &typo));
                        if !agg.headword.is_empty() {
                            v = v.child(build_fam_bar(&agg.headword, familiarity));
                        }
                        if show_rel {
                            v = v.child(build_relations_block(&agg, &typo, false));
                        }
                        v.child(build_sense_list(&agg.meanings, &typo))
                    }
                };
                view().gap_2().child(tab_bar).child(inner)
            }

            DictionaryStyle::CodexMarginalia => {
                let tab = active_tab.get();
                let tab_bar = segmented()
                    .child(segment_of(
                        || String::from("Meanings"),
                        move || tab == DictTab::Meanings,
                        move || active_tab.set(DictTab::Meanings),
                    ))
                    .child(segment_of(
                        move || t!("study.dict.thesaurus"),
                        move || tab == DictTab::Thesaurus,
                        move || active_tab.set(DictTab::Thesaurus),
                    ))
                    .child(segment_of(
                        move || t!("study.dict.origins"),
                        move || tab == DictTab::Origins,
                        move || active_tab.set(DictTab::Origins),
                    ))
                    .child(segment_of(
                        move || format!("{} ({saved_count})", t!("study.dict.saved_tab")),
                        move || tab == DictTab::Saved,
                        move || active_tab.set(DictTab::Saved),
                    ))
                    .child(segment_of(
                        move || t!("study.dict.study_desk"),
                        move || tab == DictTab::Study,
                        move || active_tab.set(DictTab::Study),
                    ));

                let inner = match tab {
                    DictTab::Saved => build_saved_panel(&typo),
                    DictTab::Study => build_study_panel(&typo, false),
                    DictTab::Thesaurus => view()
                        .gap_2()
                        .child(build_headword_banner(&agg, &typo))
                        .child(build_relations_block(&agg, &typo, true)),
                    DictTab::Origins => build_origins_view(&agg, &typo),
                    DictTab::Meanings | DictTab::Compare => {
                        let cur_src = source_filter.get();
                        let src_pills = agg.sources.iter().fold(
                            view().flex_row().flex_wrap().gap_1().child(pill_button(
                                "All sources".to_owned(),
                                11.0,
                                if cur_src == "All" {
                                    PillTone::Primary
                                } else {
                                    PillTone::Outline
                                },
                                move || source_filter.set(String::from("All")),
                            )),
                            |r, src| {
                                let s_click = src.clone();
                                let tone = if cur_src == *src {
                                    PillTone::Primary
                                } else {
                                    PillTone::Outline
                                };
                                r.child(pill_button(src.clone(), 11.0, tone, move || {
                                    source_filter.set(s_click.clone());
                                }))
                            },
                        );
                        let filtered: Vec<OfflineMeaning> = if cur_src == "All" {
                            agg.meanings.clone()
                        } else {
                            agg.meanings
                                .iter()
                                .filter(|m| m.dictionary == cur_src)
                                .cloned()
                                .collect()
                        };
                        let mut v = view().gap_2().child(build_headword_banner(&agg, &typo));
                        if agg.sources.len() > 1 {
                            v = v.child(src_pills);
                        }
                        if show_rel {
                            v = v.child(build_relations_block(&agg, &typo, false));
                        }
                        v.child(build_sense_list(&filtered, &typo))
                    }
                };
                view().gap_2().child(tab_bar).child(inner)
            }

            DictionaryStyle::LuminaLens => {
                let tab = active_tab.get();
                let tab_bar = view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        segmented()
                            .child(segment_of(
                                || String::from("Meanings"),
                                move || tab == DictTab::Meanings,
                                move || active_tab.set(DictTab::Meanings),
                            ))
                            .child(segment_of(
                                move || t!("study.dict.thesaurus"),
                                move || tab == DictTab::Thesaurus,
                                move || active_tab.set(DictTab::Thesaurus),
                            ))
                            .child(segment_of(
                                move || t!("study.dict.compare"),
                                move || tab == DictTab::Compare,
                                move || active_tab.set(DictTab::Compare),
                            ))
                            .child(segment_of(
                                move || format!("{} ({saved_count})", t!("study.dict.saved_tab")),
                                move || tab == DictTab::Saved,
                                move || active_tab.set(DictTab::Saved),
                            ))
                            .child(segment_of(
                                || String::from("Focus Studio"),
                                move || tab == DictTab::Study,
                                move || active_tab.set(DictTab::Study),
                            )),
                    )
                    .child(
                        view()
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(99.0))
                            .bg(move || {
                                if color_coding && ww != WordWiseDensity::Off {
                                    adaptive(0xFEF3C7, 0x78350F)
                                } else {
                                    theme().accent
                                }
                            })
                            .child(
                                text(ww_label)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || {
                                        if color_coding && ww != WordWiseDensity::Off {
                                            adaptive(0xB45309, 0xFDE68A)
                                        } else {
                                            theme().accent_foreground
                                        }
                                    }),
                            ),
                    );

                let inner = match tab {
                    DictTab::Saved => build_saved_panel(&typo),
                    DictTab::Study => build_study_panel(&typo, true),
                    DictTab::Thesaurus => view()
                        .gap_2()
                        .child(build_headword_banner(&agg, &typo))
                        .child(build_relations_block(&agg, &typo, true)),
                    DictTab::Compare | DictTab::Origins => view()
                        .gap_2()
                        .child(build_headword_banner(&agg, &typo))
                        .child(build_sense_list(&agg.meanings, &typo)),
                    DictTab::Meanings => {
                        let mut v = view().gap_2().child(build_headword_banner(&agg, &typo));
                        if show_rel {
                            v = v.child(build_relations_block(&agg, &typo, false));
                        }
                        v.child(build_sense_list(
                            &agg.meanings.iter().take(4).cloned().collect::<Vec<_>>(),
                            &typo,
                        ))
                    }
                };
                view().gap_2().child(tab_bar).child(inner)
            }

            DictionaryStyle::LexiconWorkbench => {
                let saved_items = state
                    .dict_bookmarks
                    .with(|s| s.list_recent().into_iter().cloned().collect::<Vec<_>>());
                let left_words = saved_items.iter().take(8).fold(
                    view().gap_1().child(
                        text(format!("Saved Words ({saved_count})"))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(move || theme().muted_foreground),
                    ),
                    |col, bm| {
                        let hw = bm.headword.clone();
                        let tone = if color_coding {
                            PillTone::Mastery(bm.familiarity, false)
                        } else {
                            PillTone::Outline
                        };
                        col.child(pill_button(
                            format!("{}  [{}/5]", bm.headword, bm.familiarity),
                            11.5,
                            tone,
                            move || run_lookup(hw.clone(), true),
                        ))
                    },
                );

                let left_packs_list = installed_packs.iter().fold(view().gap_1(), |col, info| {
                    let pid = info.id.clone();
                    let on = !disabled.iter().any(|d| d.eq_ignore_ascii_case(&info.id));
                    let title = info.title.clone();
                    let size_lbl = format_size(info.file_bytes);
                    let tick_box = {
                        let mut bx = view()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_shrink(0.0)
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(move || {
                                if on {
                                    theme().primary
                                } else {
                                    theme().border
                                }
                            })
                            .bg(move || {
                                if on {
                                    theme().primary
                                } else {
                                    theme().background
                                }
                            });
                        if on {
                            bx = bx.child(check_mark(10.0, move || theme().primary_foreground));
                        }
                        bx
                    };
                    col.child(
                        button()
                            .on_press(move || {
                                live.change(|s| toggle_pack_enabled(s, &pid));
                                let q = untracked(|| query.get());
                                run_lookup(q, false);
                            })
                            .w_full()
                            .px(px(7.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().background)
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(tick_box)
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(
                                                text(title)
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(move || {
                                                        if on {
                                                            theme().foreground
                                                        } else {
                                                            theme().muted_foreground
                                                        }
                                                    }),
                                            )
                                            .child(
                                                text(size_lbl)
                                                    .text_size(px(10.0))
                                                    .text_color(move || theme().muted_foreground),
                                            ),
                                    ),
                            ),
                    )
                });
                let left_packs = view()
                    .gap_1()
                    .child(
                        text(format!("Active EDP Packs ({})", installed_packs.len()))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(left_packs_list);

                let left_pane = view()
                    .w(px(210.0))
                    .gap_3()
                    .p_2()
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .child(left_words)
                    .child(left_packs)
                    .child(
                        view()
                            .flex_row()
                            .gap_1()
                            .child(action_button(
                                "settings.dict_export_backup",
                                Tone::Plain,
                                export_bookmarks_backup,
                            ))
                            .child(action_button(
                                "settings.dict_import_backup",
                                Tone::Plain,
                                import_bookmarks_backup,
                            )),
                    );

                let mut center_pane = view()
                    .flex_1()
                    .gap_2()
                    .child(build_headword_banner(&agg, &typo));
                if !agg.headword.is_empty() {
                    center_pane = center_pane.child(build_fam_bar(&agg.headword, familiarity));
                }
                if show_rel {
                    center_pane = center_pane.child(build_relations_block(&agg, &typo, false));
                }
                center_pane = center_pane.child(build_sense_list(&agg.meanings, &typo));

                let right_pane = view()
                    .w(px(230.0))
                    .gap_2()
                    .child(build_study_panel(&typo, false));

                view()
                    .flex_row()
                    .items_start()
                    .gap_3()
                    .child(left_pane)
                    .child(center_pane)
                    .child(right_pane)
            }
        };

        let footer_note = status_note.get();
        let perf_label = if elapsed > 0 {
            format!(
                "{elapsed} us | {} installed .edp packs | {}",
                installed_packs.len(),
                download_dir.display()
            )
        } else {
            format!(
                "{} installed .edp packs in {}",
                installed_packs.len(),
                download_dir.display()
            )
        };

        let scroll_area = match host {
            DictionaryHost::StandaloneWindow => {
                crate::scroll_bar::popup_scroll(main_content)
                    .flex_1()
                    .min_h(px(0.0))
            }
            DictionaryHost::ModalFallback => {
                crate::scroll_bar::popup_scroll(main_content).max_h(px(460.0))
            }
        };

        let container = match host {
            DictionaryHost::StandaloneWindow => view().flex_1().w_full().h_full().p_4().gap_3(),
            DictionaryHost::ModalFallback => view().w(px(dialog_width)).p_4().gap_3(),
        };

        container
            .child(header)
            .child(search_row)
            .child(trail_bar)
            .child(scroll_area)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        text(if footer_note.is_empty() {
                            perf_label
                        } else {
                            footer_note
                        })
                        .flex_1()
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                    )
                    .child(action_button("ink_tools.done", Tone::Plain, close)),
            )
    });

    match host {
        DictionaryHost::StandaloneWindow => view().flex_1().w_full().h_full().child(body),
        DictionaryHost::ModalFallback => view().child(body),
    }
}
