//! Native detached resizable 3-tab Vocabulary & Learning Studio UI.
//!
//! Combines EcclesiaPDF's unified FSRS-5 spaced-repetition scheduler with the 11 offline
//! Built-in Study Decks, live 1-5 Mastery Sync for PDF highlights, all 7 interactive
//! practice activities (Flashcards, Meaning Quiz, Word Quiz, Spelling, Word Scramble,
//! Matching Pairs, and Active Word Upgrade), and portable JSON / Anki `.apkg` sync.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ecclesia_features::study::anki::export_apkg;
use ecclesia_features::study::cards::{CardKind, Flashcard, SourceAnchor};
use ecclesia_features::study::srs::{CardPhase, FsrsScheduler, Rating, SECONDS_PER_DAY};
use ecclesia_features::vocabulary::study_decks::{InstallBatchMode, StudyDeckSummary};
use ecclesia_features::vocabulary::{
    BUILTIN_DECKS, DueWindow, ImportMode, LearnedFilter, MAX_VOCAB_BYTES, MatchPairsBoard,
    NewVocabularyWord, VocabActivity, VocabularyDeck, VocabularyLibrary, VocabularyQuestion,
    VocabularyWord,
};
use nsh_base::{button, input, theme};
use nsh_core::prelude::*;

use super::StudyState;
use super::dict_settings::{DictionaryTypography, color_coding_enabled};
use crate::bookmarks::field;
use crate::list_dialog::{card, list_dialog};
use crate::settings::write_atomically;
use crate::settings_window::{segment_of, segmented};
use crate::shell::app_menu::{ShellIcon, shell_icon};
use crate::tabs::{Tone, action_button};

/// Maximum word rows rendered in the left library rail per pass to keep large 4,000-word
/// libraries instantaneous during live search and scrolling.
const MAX_VISIBLE_RAIL_WORDS: usize = 120;

/// Hosting mode for the Vocabulary & Learning Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VocabularyHost {
    /// Standalone resizable native OS window (movable beside the PDF, resizable from all angles).
    StandaloneWindow,
    /// Centered in-window modal fallback when multi-window hosting is unavailable.
    ModalFallback,
}

/// Top-level studio workspace tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VocabTab {
    /// Library rail and rich word inspector.
    Library,
    /// Interactive 7-activity practice arena backed by FSRS-5.
    Practice,
    /// Built-in Study Decks hub, custom decks, and portable JSON / Anki sync.
    Decks,
}

/// Left-rail quick filter pill selection inside the Library tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibraryFilter {
    /// All words in the active library (or active deck filter).
    All,
    /// Defined words currently due at or before now.
    Due,
    /// Words mined from a PDF document with a source path or reading context.
    PdfMined,
    /// High-yield words appearing in 3 or more built-in GRE/SAT decks.
    HighYield,
}

/// Visual tone for compact inline buttons and chips across the Vocabulary Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PillTone {
    /// Neutral bordered control.
    Outline,
    /// Primary brand indigo fill.
    Primary,
    /// Emerald confirmation / synonym / learned tone.
    Emerald,
    /// Amber mnemonic / hard / high-yield tone.
    Amber,
    /// Rose antonym / again / destructive tone.
    Rose,
    /// Violet active-upgrade tone.
    Violet,
    /// Sky respelling / easy tone.
    Sky,
    /// 1-5 mastery pill (`level`, `active`).
    Mastery(u8, bool),
}

/// Cached `(local_rev, shared_rev, utc_day, word)` entry for the Word of the Day strip.
type WotdCacheEntry = (u64, u64, i64, Option<VocabularyWord>);

/// Copyable bundle of reactive signals and cached state shared across all 3 studio tabs.
#[derive(Clone, Copy)]
struct VocabUi {
    state: StudyState,
    active_tab: Signal<VocabTab>,
    vocab_rev: Signal<u64>,
    status_note: Signal<String>,
    search_query: Signal<String>,
    library_filter: Signal<LibraryFilter>,
    library_deck_filter: Signal<String>,
    selected_word_id: Signal<String>,
    add_open: Signal<bool>,
    add_word: Signal<String>,
    add_def: Signal<String>,
    add_ctx: Signal<String>,
    activity: Signal<VocabActivity>,
    practice_deck_id: Signal<String>,
    study_ahead: Signal<bool>,
    auto_pronounce: Signal<bool>,
    practice_all_fallback: Signal<bool>,
    practice_cursor: Signal<usize>,
    pinned_word_id: Signal<Option<String>>,
    pinned_from_fallback: Signal<bool>,
    session_done: Signal<usize>,
    card_revealed: Signal<bool>,
    hint_level: Signal<u8>,
    question_cache: Stored<Option<(VocabActivity, String, u64, VocabularyQuestion)>>,
    question_nonce: Signal<u64>,
    selected_choice: Signal<Option<usize>>,
    typed_answer: Signal<String>,
    typed_result: Signal<Option<(bool, String)>>,
    match_board: Stored<Option<(String, u64, MatchPairsBoard)>>,
    match_nonce: Signal<u64>,
    match_left: Signal<Option<usize>>,
    match_right: Signal<Option<usize>>,
    match_done: Signal<Vec<usize>>,
    match_mismatch: Signal<String>,
    match_combo: Signal<u32>,
    new_deck_open: Signal<bool>,
    new_deck_name: Signal<String>,
    new_deck_desc: Signal<String>,
    study_decks_dir: Stored<Option<PathBuf>>,
    study_deck_summaries: Stored<Vec<StudyDeckSummary>>,
    wotd_cache: Stored<Option<WotdCacheEntry>>,
}

impl VocabUi {
    /// Initializes reactive studio state using the session-cached Study Decks catalog.
    fn new(state: StudyState) -> Self {
        let (detected_dir, summaries) = state.study_decks_catalog();
        Self {
            state,
            active_tab: signal(VocabTab::Library),
            vocab_rev: signal(0_u64),
            status_note: signal(String::new()),
            search_query: signal(String::new()),
            library_filter: signal(LibraryFilter::All),
            library_deck_filter: signal(String::new()),
            selected_word_id: signal(String::new()),
            add_open: signal(false),
            add_word: signal(String::new()),
            add_def: signal(String::new()),
            add_ctx: signal(String::new()),
            activity: signal(VocabActivity::Flashcards),
            practice_deck_id: signal(String::new()),
            study_ahead: signal(false),
            auto_pronounce: signal(false),
            practice_all_fallback: signal(false),
            practice_cursor: signal(0_usize),
            pinned_word_id: signal(None),
            pinned_from_fallback: signal(false),
            session_done: signal(0_usize),
            card_revealed: signal(false),
            hint_level: signal(0_u8),
            question_cache: stored(None),
            question_nonce: signal(1_u64),
            selected_choice: signal(None),
            typed_answer: signal(String::new()),
            typed_result: signal(None),
            match_board: stored(None),
            match_nonce: signal(1_u64),
            match_left: signal(None),
            match_right: signal(None),
            match_done: signal(Vec::new()),
            match_mismatch: signal(String::new()),
            match_combo: signal(0_u32),
            new_deck_open: signal(false),
            new_deck_name: signal(String::new()),
            new_deck_desc: signal(String::new()),
            study_decks_dir: stored(detected_dir),
            study_deck_summaries: stored(summaries),
            wotd_cache: stored(None),
        }
    }

    /// Triggers a reactive refresh across all vocabulary views.
    fn bump(self) {
        self.vocab_rev.update(|n| *n = n.wrapping_add(1));
    }

    /// Resets per-question interaction state and clears the pinned practice card.
    fn reset_practice_turn(self) {
        self.pinned_word_id.set(None);
        self.pinned_from_fallback.set(false);
        self.card_revealed.set(false);
        self.hint_level.set(0);
        self.selected_choice.set(None);
        self.typed_answer.set(String::new());
        self.typed_result.set(None);
        self.question_nonce.update(|n| *n = n.wrapping_add(1));
    }

    /// Pins `word_id` as the active practice card so grading it does not swap it out before the
    /// user reads feedback and clicks Next.
    fn pin_practice_word(self, word_id: &str, from_fallback: bool) {
        self.pinned_word_id.set(Some(word_id.to_owned()));
        self.pinned_from_fallback.set(from_fallback);
    }

    /// Advances cleanly to the next practice card after a turn finishes, incrementing the cursor
    /// only in all-words fallback mode so due-queue items are never skipped.
    fn advance_practice_card(self, turn_from_fallback: bool) {
        let from_fallback = turn_from_fallback
            || untracked(|| self.pinned_from_fallback.get())
            || untracked(|| self.practice_all_fallback.get());
        if from_fallback {
            self.practice_cursor.update(|c| *c = c.wrapping_add(1));
        } else {
            self.practice_cursor.set(0);
        }
        self.reset_practice_turn();
    }

    /// Resets the Matching Pairs board state and requests a fresh board.
    fn reset_match_board(self) {
        self.match_left.set(None);
        self.match_right.set(None);
        self.match_done.set(Vec::new());
        self.match_mismatch.set(String::new());
        self.match_nonce.update(|n| *n = n.wrapping_add(1));
    }

    /// Switches to the Practice Arena targeting `deck_id` and `activity`.
    fn start_practice_in_deck(self, deck_id: String, activity: VocabActivity) {
        self.practice_deck_id.set(deck_id);
        self.activity.set(activity);
        self.practice_cursor.set(0);
        self.practice_all_fallback.set(false);
        self.reset_practice_turn();
        self.reset_match_board();
        self.active_tab.set(VocabTab::Practice);
    }

    /// Applies an FSRS-5 review rating, logs it to `study_review_log`, and syncs 1-5 PDF mastery.
    fn record_review(self, word_id: &str, word_text: &str, rating: Rating, now: i64) {
        let outcome = self
            .state
            .vocabulary
            .with(|v| v.review(word_id, rating, now, 2_000));
        if let Some(out) = outcome {
            self.state.record_vocab_review_in_store(&out);
            let fam = familiarity_from_review(rating, out.state.scheduled_days, out.state.learned);
            self.state.sync_vocab_mastery_to_pdf(word_text, fam);
            self.status_note.set(format!(
                "Reviewed \"{word_text}\" ({}) -> next in {} (Mastery {fam}/5 synced to PDF).",
                rating_label(rating),
                format_interval_days(out.state.scheduled_days),
            ));
        }
        self.session_done.update(|n| *n = n.saturating_add(1));
        self.bump();
    }

    /// Returns the cached deterministic Word of the Day for the current UTC day and revision pair.
    fn word_of_day_cached(
        self,
        local_rev: u64,
        shared_rev: u64,
        now: i64,
    ) -> Option<VocabularyWord> {
        let day = now.div_euclid(SECONDS_PER_DAY);
        if let Some(cached) = self.wotd_cache.with(|slot| {
            slot.as_ref().and_then(|(c_local, c_shared, c_day, word)| {
                (*c_local == local_rev && *c_shared == shared_rev && *c_day == day)
                    .then(|| word.clone())
            })
        }) {
            return cached;
        }
        let dir_opt = self.study_decks_dir.with(|d| d.clone());
        let computed = self
            .state
            .vocabulary
            .with(|v| v.word_of_day_or_study_deck(dir_opt.as_deref(), now));
        self.wotd_cache
            .with(|slot| *slot = Some((local_rev, shared_rev, day, computed.clone())));
        computed
    }

    /// Installs words from a Study Deck pack into the library and persists changes.
    fn install_study_deck_batch(
        self,
        deck_id: &'static str,
        deck_name: &'static str,
        mode: InstallBatchMode,
    ) {
        let Some(dir) = self.study_decks_dir.with(|d| d.clone()) else {
            self.status_note.set(
                "Study Decks pack directory not found on disk. Place offline study deck packs in Dictionaries/study-decks."
                    .to_owned(),
            );
            return;
        };
        let now = now_secs();
        let res = self
            .state
            .vocabulary
            .with(|v| v.install_study_deck(&dir, deck_id, mode, now));
        match res {
            Ok(report) => {
                self.state.persist_vocabulary();
                self.bump();
                self.status_note.set(format!(
                    "{deck_name}: +{} added, {} updated ({} total in pack).",
                    report.added, report.updated, report.total_in_deck
                ));
            }
            Err(err) => {
                self.status_note
                    .set(format!("Could not install {deck_name}: {err}"));
            }
        }
    }

    /// Opens a file dialog to import portable vocabulary JSON or compressed Study Deck files.
    fn import_enhanced_dialog(self) {
        let answer = file_dialog()
            .title("Import Vocabulary JSON / Study Deck Pack")
            .filter(FileFilter::new("Vocabulary JSON / GZ", ["json", "gz"]))
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            let raw = match read_bounded_vocab_file(&path) {
                Ok(bytes) => bytes,
                Err(msg) => {
                    self.status_note.set(msg);
                    return;
                }
            };
            let res = self
                .state
                .vocabulary
                .with(|v| v.import_enhanced_json(&raw, ImportMode::Merge, now_secs()));
            match res {
                Ok(count) => {
                    self.state.persist_vocabulary();
                    self.bump();
                    self.status_note.set(format!(
                        "Imported {count} words from {} (FSRS-5 schedules preserved).",
                        path.display()
                    ));
                }
                Err(err) => {
                    self.status_note.set(format!("Import failed: {err}"));
                }
            }
        });
    }

    /// Exports the entire vocabulary library as portable v1 vocabulary JSON.
    fn export_json_dialog(self) {
        let payload = self.state.vocabulary.with(|v| v.export_json()).into_bytes();
        let count = self.state.vocabulary.with(|v| v.words().len());
        let answer = file_dialog()
            .title("Export Vocabulary JSON")
            .file_name("EcclesiaPDF-vocabulary.json".to_owned())
            .filter(FileFilter::new("JSON", ["json"]))
            .save_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            match write_atomically(&path, payload) {
                Ok(()) => {
                    self.status_note
                        .set(format!("Exported {count} words to {}", path.display()));
                }
                Err(err) => {
                    self.status_note.set(format!("Export failed: {err}"));
                }
            }
        });
    }

    /// Exports all saved vocabulary words into a standard Anki `.apkg` archive, building the
    /// package only after the user confirms a destination file path.
    fn export_apkg_dialog(self) {
        let has_words = self.state.vocabulary.with(|v| !v.words().is_empty());
        if !has_words {
            self.status_note
                .set("Add or install vocabulary words before exporting Anki .apkg.".to_owned());
            return;
        }
        let answer = file_dialog()
            .title("Export Vocabulary to Anki (.apkg)")
            .file_name("EcclesiaPDF-vocabulary.apkg".to_owned())
            .filter(FileFilter::new("Anki Deck", ["apkg"]))
            .save_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            let now = now_secs();
            let cards: Vec<Flashcard> = self.state.vocabulary.with(|v| {
                v.words()
                    .iter()
                    .map(|w| vocab_word_to_flashcard(w, now))
                    .collect()
            });
            if cards.is_empty() {
                self.status_note
                    .set("Add or install vocabulary words before exporting Anki .apkg.".to_owned());
                return;
            }
            let count = cards.len();
            let bytes = match export_apkg("EcclesiaPDF Vocabulary", &cards, now) {
                Ok(b) => b,
                Err(err) => {
                    self.status_note
                        .set(format!("Could not build Anki .apkg: {err}"));
                    return;
                }
            };
            match write_atomically(&path, bytes) {
                Ok(()) => {
                    self.status_note.set(format!(
                        "Exported {count} vocabulary cards to {}",
                        path.display()
                    ));
                }
                Err(err) => {
                    self.status_note
                        .set(format!("Could not write Anki .apkg: {err}"));
                }
            }
        });
    }
}

/// Modal fallback dialog wrapper for headless tests or platforms without multi-window hosting.
pub(crate) fn vocabulary_studio_dialog(state: StudyState) -> impl IntoElement {
    let close = move || state.close_vocabulary();
    let content = vocabulary_studio_content(state, close, VocabularyHost::ModalFallback);
    list_dialog(t!("command.vocabulary"), close, card(content))
}

/// Full native 3-tab Vocabulary & Learning Studio view supporting standalone resizable windows
/// and modal fallback hosting.
pub(crate) fn vocabulary_studio_content(
    state: StudyState,
    close: impl Fn() + Copy + 'static,
    host: VocabularyHost,
) -> View {
    let ui = VocabUi::new(state);
    let live = state.live;

    let body = dynamic(move || {
        let local_rev = ui.vocab_rev.get();
        let shared_rev = state.vocab_rev.get();
        let _ = state.dict_overlay_rev.get();
        let tab = ui.active_tab.get();
        let typo = live.read(DictionaryTypography::from_settings);
        let color_coding = live.read(color_coding_enabled);
        let now = now_secs();

        let (total_words, total_due, total_mastered) = state.vocabulary.with(|v| {
            let stats = v.deck_stats("", now);
            (stats.total, stats.due, stats.mastered)
        });
        let wotd = ui.word_of_day_cached(local_rev, shared_rev, now);

        let header = build_header_bar(ui, tab, total_due);
        let wotd_strip = build_wotd_strip(ui, wotd, color_coding);
        let tab_panel = match tab {
            VocabTab::Library => build_library_tab(ui, host, &typo, color_coding, now),
            VocabTab::Practice => build_practice_tab(ui, host, &typo, color_coding, now),
            VocabTab::Decks => build_decks_tab(ui, host, color_coding, now),
        };
        let footer = build_footer_bar(ui, close, total_words, total_due, total_mastered);

        let container = match host {
            VocabularyHost::StandaloneWindow => view()
                .flex_1()
                .w_full()
                .h_full()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .overflow_hidden()
                .p_4()
                .gap_3(),
            VocabularyHost::ModalFallback => view().max_w(px(920.0)).w_full().p_4().gap_3(),
        };

        container
            .child(header)
            .child(wotd_strip)
            .child(tab_panel)
            .child(footer)
    });

    match host {
        VocabularyHost::StandaloneWindow => view()
            .flex_1()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .child(body),
        VocabularyHost::ModalFallback => view().w_full().child(body),
    }
}

/// Builds the top studio header bar with brand title, 3 segmented tabs, and Start FSRS Review CTA.
fn build_header_bar(ui: VocabUi, active_tab: VocabTab, total_due: usize) -> View {
    let tab_bar = segmented()
        .child(segment_of(
            || String::from("Library & Inspector"),
            move || active_tab == VocabTab::Library,
            move || ui.active_tab.set(VocabTab::Library),
        ))
        .child(segment_of(
            move || {
                if total_due > 0 {
                    format!("Practice Arena ({total_due} due)")
                } else {
                    String::from("Practice Arena")
                }
            },
            move || active_tab == VocabTab::Practice,
            move || ui.active_tab.set(VocabTab::Practice),
        ))
        .child(segment_of(
            || String::from("Built-in Study Decks"),
            move || active_tab == VocabTab::Decks,
            move || ui.active_tab.set(VocabTab::Decks),
        ));

    let brand = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            view()
                .w(px(28.0))
                .h(px(28.0))
                .flex_shrink(0.0)
                .rounded(px(7.0))
                .items_center()
                .justify_center()
                .bg(adaptive(0x4338CA, 0x6366F1))
                .child(shell_icon(ShellIcon::RailLibrary, 15.0, || {
                    adaptive(0xFFFFFF, 0xFFFFFF)
                })),
        )
        .child(
            view()
                .gap(px(1.0))
                .child(
                    text("Vocabulary & Learning Studio")
                        .text_size(px(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(
                    text("Built-in Study Decks + FSRS-5 + 1-5 Mastery Sync")
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        );

    let start_btn = pill_button(
        t!("study.vocab.start_review"),
        12.0,
        PillTone::Primary,
        move || ui.start_practice_in_deck(String::new(), VocabActivity::Flashcards),
    );

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(brand)
        .child(tab_bar)
        .child(start_btn)
}

/// Builds the compact Word of the Day strip with IPA/respelling, High-Yield badge, and quick actions.
fn build_wotd_strip(ui: VocabUi, wotd: Option<VocabularyWord>, color_coding: bool) -> View {
    let Some(word) = wotd else {
        return view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(12.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().muted)
            .child(
                text("Word of the Day: Add words or install a Study Deck to unlock daily high-yield recall.")
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
            )
            .child(pill_button(
                "Browse 11 Decks".to_owned(),
                11.0,
                PillTone::Primary,
                move || ui.active_tab.set(VocabTab::Decks),
            ));
    };

    let pron_hint = if !word.rich.ipa_us.is_empty() {
        format!("/{}/", word.rich.ipa_us.trim_matches('/'))
    } else if !word.rich.respelling.is_empty() {
        word.rich.respelling.clone()
    } else {
        String::new()
    };

    let def_short = truncate_chars(&word.definition, 84);
    let summary_text = if pron_hint.is_empty() {
        def_short
    } else if def_short.is_empty() {
        pron_hint
    } else {
        format!("{pron_hint} | {def_short}")
    };

    let speak_term = word.word.clone();
    let dict_term = word.word.clone();
    let overlap = word.rich.deck_overlap;

    let mut left = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            view()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(99.0))
                .bg(adaptive(0x4338CA, 0x6366F1))
                .child(
                    text("WORD OF THE DAY")
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(adaptive(0xFFFFFF, 0xFFFFFF)),
                ),
        )
        .child(
            text(word.word.clone())
                .text_size(px(13.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            text(summary_text)
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        );

    if overlap >= 2 {
        left = left.child(
            view()
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xFDE68A, 0xB45309)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xFFFBEB, 0x451A03)
                } else {
                    theme().background
                })
                .child(
                    text(format!("High-Yield: {overlap}/11 decks"))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if color_coding {
                            adaptive(0xB45309, 0xFCD34D)
                        } else {
                            theme().foreground
                        }),
                ),
        );
    }

    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(pill_button(
            "Pronounce".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.state.speak_vocabulary_word(&speak_term, false),
        ))
        .child(pill_button(
            "Open in Dictionary (Shift+D)".to_owned(),
            11.0,
            PillTone::Primary,
            move || ui.state.open_dictionary_with_term(Some(&dict_term)),
        ));

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if color_coding {
            adaptive(0xC7D2FE, 0x3730A3)
        } else {
            theme().border
        })
        .bg(if color_coding {
            adaptive(0xEEF2FF, 0x1E1B4B)
        } else {
            theme().muted
        })
        .child(left)
        .child(actions)
}

/// Builds Tab 1: Left searchable/filterable word rail + Right rich word inspector.
fn build_library_tab(
    ui: VocabUi,
    host: VocabularyHost,
    typo: &DictionaryTypography,
    color_coding: bool,
    now: i64,
) -> View {
    let query = ui.search_query.get();
    let filter = ui.library_filter.get();
    let deck_filter = ui.library_deck_filter.get();
    let add_open = ui.add_open.get();
    let sel_id = ui.selected_word_id.get();

    let (all_count, due_count, pdf_count, hy_count, can_undo, decks, matching_words) =
        ui.state.vocabulary.with(|v| {
            let scoped: Vec<&VocabularyWord> = v
                .words()
                .iter()
                .filter(|w| w.in_deck(&deck_filter))
                .collect();
            let all_n = scoped.len();
            let due_n = scoped
                .iter()
                .filter(|w| w.srs.due <= now && !w.definition.is_empty())
                .count();
            let pdf_n = scoped
                .iter()
                .filter(|w| !w.source_path.is_empty() || !w.context.is_empty())
                .count();
            let hy_n = scoped.iter().filter(|w| w.rich.deck_overlap >= 3).count();

            let q_low = query.trim().to_lowercase();
            let base_matches: Vec<&VocabularyWord> = if q_low.is_empty() {
                v.search("", &deck_filter, LearnedFilter::All)
            } else {
                let mut found = v.search(&query, &deck_filter, LearnedFilter::All);
                for w in &scoped {
                    let already = found.iter().any(|f| f.id == w.id);
                    if !already
                        && (w.rich.mnemonic.to_lowercase().contains(&q_low)
                            || w.rich
                                .synonyms
                                .iter()
                                .any(|s| s.to_lowercase().contains(&q_low)))
                    {
                        found.push(w);
                    }
                }
                found
            };

            let filtered: Vec<VocabularyWord> = base_matches
                .into_iter()
                .filter(|w| match filter {
                    LibraryFilter::All => true,
                    LibraryFilter::Due => w.srs.due <= now && !w.definition.is_empty(),
                    LibraryFilter::PdfMined => !w.source_path.is_empty() || !w.context.is_empty(),
                    LibraryFilter::HighYield => w.rich.deck_overlap >= 3,
                })
                .cloned()
                .collect();

            (
                all_n,
                due_n,
                pdf_n,
                hy_n,
                v.can_undo_remove(),
                v.decks().to_vec(),
                filtered,
            )
        });

    let active_word: Option<VocabularyWord> = matching_words
        .iter()
        .find(|w| w.id == sel_id)
        .cloned()
        .or_else(|| matching_words.first().cloned());
    let active_id = active_word
        .as_ref()
        .map(|w| w.id.clone())
        .unwrap_or_default();

    let mut rail_top = view()
        .gap_2()
        .child(
            field(input().value(move || ui.search_query.get()))
                .on_change(move |s: &str| ui.search_query.set(s.to_owned()))
                .placeholder("Search words, definitions, mnemonics...")
                .label("Search vocabulary"),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(5.0))
                .child(pill_button(
                    format!("All ({all_count})"),
                    10.5,
                    if filter == LibraryFilter::All {
                        PillTone::Primary
                    } else {
                        PillTone::Outline
                    },
                    move || ui.library_filter.set(LibraryFilter::All),
                ))
                .child(pill_button(
                    format!("Due ({due_count})"),
                    10.5,
                    if filter == LibraryFilter::Due {
                        PillTone::Primary
                    } else {
                        PillTone::Outline
                    },
                    move || ui.library_filter.set(LibraryFilter::Due),
                ))
                .child(pill_button(
                    format!("PDF Mined ({pdf_count})"),
                    10.5,
                    if filter == LibraryFilter::PdfMined {
                        PillTone::Primary
                    } else {
                        PillTone::Outline
                    },
                    move || ui.library_filter.set(LibraryFilter::PdfMined),
                ))
                .child(pill_button(
                    format!("High-Yield ({hy_count})"),
                    10.5,
                    if filter == LibraryFilter::HighYield {
                        if color_coding {
                            PillTone::Amber
                        } else {
                            PillTone::Primary
                        }
                    } else {
                        PillTone::Outline
                    },
                    move || ui.library_filter.set(LibraryFilter::HighYield),
                )),
        );

    if !deck_filter.is_empty() {
        let deck_lbl = deck_display_name(&decks, &deck_filter);
        rail_top = rail_top.child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_2()
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(move || theme().accent)
                .child(
                    text(format!("Deck: {deck_lbl}"))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().accent_foreground),
                )
                .child(pill_button(
                    "Clear".to_owned(),
                    10.0,
                    PillTone::Outline,
                    move || ui.library_deck_filter.set(String::new()),
                )),
        );
    }

    let add_toggle_row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_1()
        .child(pill_button(
            if add_open {
                "Hide + Add Word".to_owned()
            } else {
                "+ Add Word".to_owned()
            },
            11.0,
            if add_open {
                PillTone::Outline
            } else {
                PillTone::Primary
            },
            move || ui.add_open.update(|open| *open = !*open),
        ))
        .child(
            text(format!("{} shown", matching_words.len()))
                .text_size(px(10.5))
                .text_color(move || theme().muted_foreground),
        );
    rail_top = rail_top.child(add_toggle_row);

    let mut list_col = view().w_full().min_w(px(0.0)).gap(px(5.0));
    if add_open {
        let submit_deck = deck_filter.clone();
        let save_new = move || {
            let w_text = untracked(|| ui.add_word.get());
            let d_text = untracked(|| ui.add_def.get());
            let c_text = untracked(|| ui.add_ctx.get());
            let now_add = now_secs();
            let res = ui.state.vocabulary.with(|v| {
                v.add(
                    NewVocabularyWord {
                        word: &w_text,
                        definition: &d_text,
                        dictionary_id: "manual",
                        context: &c_text,
                        deck_id: &submit_deck,
                        ..NewVocabularyWord::default()
                    },
                    now_add,
                )
            });
            match res {
                Ok(new_id) => {
                    ui.state.persist_vocabulary();
                    ui.selected_word_id.set(new_id);
                    ui.add_word.set(String::new());
                    ui.add_def.set(String::new());
                    ui.add_ctx.set(String::new());
                    ui.add_open.set(false);
                    ui.status_note.set(format!(
                        "Added \"{}\" to vocabulary library.",
                        w_text.trim()
                    ));
                    ui.bump();
                }
                Err(err) => {
                    ui.status_note.set(err.to_string());
                }
            }
        };

        list_col = list_col.child(
            view()
                .p_2()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .gap(px(6.0))
                .child(
                    field(input().value(move || ui.add_word.get()))
                        .on_change(move |s: &str| ui.add_word.set(s.to_owned()))
                        .placeholder("Word (e.g. aberrant)")
                        .label("New word"),
                )
                .child(
                    field(input().value(move || ui.add_def.get()))
                        .on_change(move |s: &str| ui.add_def.set(s.to_owned()))
                        .placeholder("Definition")
                        .label("Definition"),
                )
                .child(
                    field(input().value(move || ui.add_ctx.get()))
                        .on_change(move |s: &str| ui.add_ctx.set(s.to_owned()))
                        .placeholder("Optional reading context sentence")
                        .label("Context"),
                )
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .child(pill_button(
                            "Cancel".to_owned(),
                            11.0,
                            PillTone::Outline,
                            move || ui.add_open.set(false),
                        ))
                        .child(pill_button(
                            "Save Word".to_owned(),
                            11.0,
                            semantic_tone(PillTone::Emerald, color_coding),
                            save_new,
                        )),
                ),
        );
    }
    if matching_words.is_empty() {
        list_col = list_col.child(
            view()
                .p_3()
                .rounded(px(7.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(
                    text("No words match this filter yet. Add a word or install a Study Deck.")
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                ),
        );
    } else {
        for word in matching_words.iter().take(MAX_VISIBLE_RAIL_WORDS) {
            let is_selected = word.id == active_id;
            let row_id = word.id.clone();
            let fam = resolved_familiarity(ui.state, word);
            let dot_color = mastery_dot_color(fam, word.srs.due <= now, color_coding);
            let subtitle = if !word.source_path.is_empty() {
                let fname = file_name_label(&word.source_path);
                if word.page > 0 {
                    format!("PDF | {fname} p.{}", word.page)
                } else {
                    format!("PDF | {fname}")
                }
            } else if !word.rich.part_of_speech.is_empty() {
                format!(
                    "{} | {}",
                    word.rich.part_of_speech,
                    truncate_chars(&word.definition, 34)
                )
            } else {
                truncate_chars(&word.definition, 40)
            };

            let badge_opt = if word.rich.deck_overlap >= 2 {
                Some((format!("{}/11", word.rich.deck_overlap), true))
            } else if !word.source_path.is_empty() {
                Some(("PDF".to_owned(), false))
            } else {
                None
            };

            let mut row_inner = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .w_full()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    view()
                                        .w(px(8.0))
                                        .h(px(8.0))
                                        .flex_shrink(0.0)
                                        .rounded(px(99.0))
                                        .bg(dot_color),
                                )
                                .child(
                                    text(word.word.clone())
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            text(subtitle)
                                .text_size(px(10.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                );

            if let Some((badge_txt, is_yield)) = badge_opt {
                row_inner = row_inner.child(
                    view()
                        .flex_shrink(0.0)
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(if !color_coding {
                            theme().border
                        } else if is_yield {
                            adaptive(0xFDE68A, 0xB45309)
                        } else {
                            adaptive(0xA7F3D0, 0x059669)
                        })
                        .bg(if !color_coding {
                            theme().background
                        } else if is_yield {
                            adaptive(0xFFFBEB, 0x451A03)
                        } else {
                            adaptive(0xECFDF5, 0x064E3B)
                        })
                        .child(
                            text(badge_txt)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if !color_coding {
                                    theme().foreground
                                } else if is_yield {
                                    adaptive(0xB45309, 0xFCD34D)
                                } else {
                                    adaptive(0x047857, 0x6EE7B7)
                                }),
                        ),
                );
            }

            list_col = list_col.child(
                button()
                    .on_press(move || ui.selected_word_id.set(row_id.clone()))
                    .w_full()
                    .px(px(9.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || {
                        if is_selected {
                            theme().primary
                        } else {
                            theme().border
                        }
                    })
                    .bg(move || {
                        if is_selected {
                            if color_coding {
                                adaptive(0xEEF2FF, 0x1E1B4B)
                            } else {
                                theme().accent
                            }
                        } else {
                            theme().background
                        }
                    })
                    .child(row_inner),
            );
        }
        if matching_words.len() > MAX_VISIBLE_RAIL_WORDS {
            list_col = list_col.child(
                text(format!(
                    "Showing first {MAX_VISIBLE_RAIL_WORDS} of {} matches. Refine search to narrow results.",
                    matching_words.len()
                ))
                .text_size(px(10.5))
                .text_color(move || theme().muted_foreground),
            );
        }
    }

    let rail_scroll = match host {
        VocabularyHost::StandaloneWindow => crate::scroll_bar::popup_scroll(list_col)
            .flex_1()
            .w_full()
            .min_h(px(0.0)),
        VocabularyHost::ModalFallback => crate::scroll_bar::popup_scroll(list_col)
            .w_full()
            .max_h(px(300.0)),
    };

    let mut rail_footer = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_1();
    if can_undo {
        rail_footer = rail_footer.child(pill_button(
            "Undo Delete".to_owned(),
            10.5,
            semantic_tone(PillTone::Amber, color_coding),
            move || match ui.state.vocabulary.with(VocabularyLibrary::undo_remove) {
                Ok(restored_id) => {
                    ui.state.persist_vocabulary();
                    ui.selected_word_id.set(restored_id);
                    ui.status_note.set("Restored removed word.".to_owned());
                    ui.bump();
                }
                Err(err) => ui.status_note.set(err.to_string()),
            },
        ));
    }
    rail_footer = rail_footer.child(pill_button(
        t!("study.vocab.import_word_list"),
        10.5,
        PillTone::Outline,
        move || ui.import_enhanced_dialog(),
    ));

    let left_rail = view()
        .w(px(250.0))
        .flex_shrink(0.0)
        .min_h(px(0.0))
        .p(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_2()
        .child(rail_top)
        .child(rail_scroll)
        .child(rail_footer);

    let inspector_content = match active_word {
        Some(ref word) => build_inspector_pane(ui, word, &decks, typo, color_coding, now),
        None => view()
            .p_4()
            .rounded(px(10.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .gap_3()
            .child(
                text("Your Vocabulary Studio is ready")
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(move || theme().popover_foreground),
            )
            .child(
                text("Install high-yield academic words from the 11 offline Built-in Study Decks (with IPA, mnemonics, and upgrade triggers), import vocabulary JSON, or add words while reading PDFs.")
                    .text_size(px(13.0))
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        "Open Built-in Study Decks".to_owned(),
                        12.0,
                        PillTone::Primary,
                        move || ui.active_tab.set(VocabTab::Decks),
                    ))
                    .child(pill_button(
                        "+ Add Word".to_owned(),
                        12.0,
                        PillTone::Outline,
                        move || ui.add_open.set(true),
                    ))
                    .child(pill_button(
                        t!("study.vocab.import_word_list"),
                        12.0,
                        PillTone::Outline,
                        move || ui.import_enhanced_dialog(),
                    )),
            ),
    };

    let right_scroll = match host {
        VocabularyHost::StandaloneWindow => view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
            crate::scroll_bar::popup_scroll(inspector_content)
                .flex_1()
                .w_full()
                .min_h(px(0.0)),
        ),
        VocabularyHost::ModalFallback => view().flex_1().min_w(px(0.0)).child(
            crate::scroll_bar::popup_scroll(inspector_content)
                .w_full()
                .max_h(px(460.0)),
        ),
    };

    let mut layout = view()
        .flex_row()
        .w_full()
        .min_w(px(0.0))
        .gap_3()
        .min_h(px(0.0))
        .child(left_rail)
        .child(right_scroll);
    if host == VocabularyHost::StandaloneWindow {
        layout = layout.flex_1();
    }
    layout
}

/// Builds the right-hand Rich Word Inspector for a selected [`VocabularyWord`].
fn build_inspector_pane(
    ui: VocabUi,
    word: &VocabularyWord,
    decks: &[VocabularyDeck],
    typo: &DictionaryTypography,
    color_coding: bool,
    now: i64,
) -> View {
    let word_id = word.id.clone();
    let word_text = word.word.clone();
    let is_learned = word.srs.learned;
    let cur_fam = resolved_familiarity(ui.state, word);

    // 1. Hero Card
    let mut title_row = view().flex_row().flex_wrap().items_center().gap_2().child(
        styled_text(word.word.clone(), typo, typo.headword_size())
            .font_weight(FontWeight::BOLD)
            .text_color(move || theme().popover_foreground),
    );
    if !word.rich.hyphenation.is_empty() {
        title_row = title_row.child(
            text(word.rich.hyphenation.clone())
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        );
    }
    if !word.rich.part_of_speech.is_empty() {
        let (pos_bg, pos_fg) = if color_coding {
            pos_badge_colors(&word.rich.part_of_speech)
        } else {
            (theme().accent, theme().accent_foreground)
        };
        title_row = title_row.child(
            view()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(99.0))
                .bg(pos_bg)
                .child(
                    text(word.rich.part_of_speech.clone())
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pos_fg),
                ),
        );
    }

    let mut phonetics_row = view().flex_row().flex_wrap().items_center().gap_2();
    if !word.rich.ipa_us.is_empty() {
        phonetics_row = phonetics_row.child(
            text(format!("US /{}/", word.rich.ipa_us.trim_matches('/')))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        );
    }
    if !word.rich.ipa_uk.is_empty() {
        phonetics_row = phonetics_row.child(
            text(format!("UK /{}/", word.rich.ipa_uk.trim_matches('/')))
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        );
    }
    if !word.rich.respelling.is_empty() {
        phonetics_row = phonetics_row.child(
            view()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(if color_coding {
                    adaptive(0xE0F2FE, 0x0C4A6E)
                } else {
                    theme().accent
                })
                .child(
                    text(word.rich.respelling.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if color_coding {
                            adaptive(0x0369A1, 0x7DD3FC)
                        } else {
                            theme().accent_foreground
                        }),
                ),
        );
    }
    if word.rich.deck_overlap >= 2 {
        let deck_names: Vec<String> = word
            .deck_ids
            .iter()
            .take(5)
            .map(|id| deck_display_name(decks, id))
            .collect();
        let label = if deck_names.is_empty() {
            format!("High-Yield: {}/11 GRE Decks", word.rich.deck_overlap)
        } else {
            format!(
                "High-Yield: {}/11 GRE Decks ({})",
                word.rich.deck_overlap,
                deck_names.join(", ")
            )
        };
        phonetics_row = phonetics_row.child(
            view()
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xFDE68A, 0xB45309)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xFFFBEB, 0x451A03)
                } else {
                    theme().background
                })
                .child(
                    text(label)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if color_coding {
                            adaptive(0xB45309, 0xFCD34D)
                        } else {
                            theme().foreground
                        }),
                ),
        );
    }

    let speak_us = word_text.clone();
    let speak_uk = word_text.clone();
    let dict_term = word_text.clone();
    let learn_id = word_id.clone();
    let learn_word = word_text.clone();
    let remove_id = word_id.clone();
    let remove_word = word_text.clone();

    let hero_actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(pill_button(
            "Pronounce US".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.state.speak_vocabulary_word(&speak_us, false),
        ))
        .child(pill_button(
            "Pronounce UK".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.state.speak_vocabulary_word(&speak_uk, true),
        ))
        .child(pill_button(
            "Dictionary".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.state.open_dictionary_with_term(Some(&dict_term)),
        ))
        .child(pill_button(
            if is_learned {
                "Learned (Reset)".to_owned()
            } else {
                "Mark Learned".to_owned()
            },
            11.0,
            if is_learned {
                PillTone::Outline
            } else {
                semantic_tone(PillTone::Emerald, color_coding)
            },
            move || {
                let next_learned = !is_learned;
                if ui
                    .state
                    .vocabulary
                    .with(|v| v.set_learned(&learn_id, next_learned, now_secs()))
                {
                    ui.state.persist_vocabulary();
                    let next_fam = if next_learned { 5 } else { 1 };
                    ui.state.sync_vocab_mastery_to_pdf(&learn_word, next_fam);
                    ui.status_note.set(if next_learned {
                        format!("Marked \"{learn_word}\" learned and synced Mastery 5/5 to PDF.")
                    } else {
                        format!("Reset \"{learn_word}\" to due now.")
                    });
                    ui.bump();
                }
            },
        ))
        .child(pill_button(
            "Remove".to_owned(),
            11.0,
            semantic_tone(PillTone::Rose, color_coding),
            move || {
                if ui.state.vocabulary.with(|v| v.remove(&remove_id)) {
                    ui.state.persist_vocabulary();
                    ui.selected_word_id.set(String::new());
                    ui.status_note.set(format!(
                        "Removed \"{remove_word}\". Click Undo Delete in the left rail to restore."
                    ));
                    ui.bump();
                }
            },
        ));

    // 1-5 Mastery Sync Bar
    let mastery_bar = (1_u8..=5).fold(
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(5.0))
            .child(
                text("PDF Mastery Sync:")
                    .text_size(px(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(move || theme().muted_foreground),
            ),
        |row, lvl| {
            let lbl = mastery_label(lvl);
            let tone = semantic_tone(PillTone::Mastery(lvl, cur_fam == lvl), color_coding);
            let w_sync = word_text.clone();
            let id_sync = word_id.clone();
            row.child(pill_button(lbl.to_owned(), 10.5, tone, move || {
                ui.state.sync_vocab_mastery_to_pdf(&w_sync, lvl);
                let learned_change = if lvl >= 5 {
                    Some(true)
                } else if lvl <= 2 {
                    Some(false)
                } else {
                    None
                };
                if let Some(learned) = learned_change
                    && ui
                        .state
                        .vocabulary
                        .with(|v| v.set_learned(&id_sync, learned, now_secs()))
                {
                    ui.state.persist_vocabulary();
                }
                ui.status_note.set(format!(
                    "Synced \"{w_sync}\" -> Level {lvl}/5 ({lbl}) to live PDF highlights."
                ));
                ui.bump();
            }))
        },
    );

    let hero_card = view()
        .p(px(14.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_start()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_1()
                        .child(title_row)
                        .child(phonetics_row),
                )
                .child(hero_actions),
        )
        .child(mastery_bar);

    let mut col = view()
        .w_full()
        .min_w(px(0.0))
        .gap(px(10.0))
        .child(hero_card);

    // 2. Memory Mnemonic (amber card)
    if !word.rich.mnemonic.is_empty() {
        col = col.child(
            view()
                .flex_row()
                .rounded(px(10.0))
                .overflow_hidden()
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xFDE68A, 0xB45309)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xFFFBEB, 0x2B1D0A)
                } else {
                    theme().background
                })
                .child(view().w(px(4.0)).flex_shrink(0.0).bg(if color_coding {
                    adaptive(0xD97706, 0xF59E0B)
                } else {
                    theme().primary
                }))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .p(px(11.0))
                        .gap(px(4.0))
                        .child(
                            text("MEMORY MNEMONIC")
                                .text_size(px(10.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if color_coding {
                                    adaptive(0xB45309, 0xFCD34D)
                                } else {
                                    theme().foreground
                                }),
                        )
                        .child(
                            styled_text(word.rich.mnemonic.clone(), typo, typo.meta_size())
                                .text_color(move || theme().foreground),
                        ),
                ),
        );
    }

    // 3. Everyday -> GRE Word Upgrade (violet card)
    if !word.rich.triggers.is_empty() {
        let triggers_list =
            word.rich
                .triggers
                .iter()
                .take(4)
                .fold(view().gap(px(4.0)), |tcol, trig| {
                    tcol.child(
                        text(format!(
                            "Replace \"{}\" -> {} (+{:.2} lexical precision)",
                            trig.everyday, word.word, trig.gap
                        ))
                        .text_size(px(typo.meta_size()))
                        .text_color(move || theme().foreground),
                    )
                });
        col = col.child(
            view()
                .p(px(11.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xDDD6FE, 0x6B21A8)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xF5F3FF, 0x221438)
                } else {
                    theme().background
                })
                .gap(px(4.0))
                .child(
                    text("EVERYDAY -> ACADEMIC WORD UPGRADE (TRIGGERS)")
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if color_coding {
                            adaptive(0x7E22CE, 0xD8B4FE)
                        } else {
                            theme().foreground
                        }),
                )
                .child(triggers_list),
        );
    }

    // 4. Definition + Literary Example + Relations + Etymology Card
    let mut def_header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text("DEFINITION, RELATIONS & ETYMOLOGY")
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().muted_foreground),
        );
    if !word.rich.etymology.is_empty() {
        def_header = def_header.child(
            text(format!(
                "Origin: {}",
                truncate_chars(&word.rich.etymology, 96)
            ))
            .text_size(px(11.0))
            .italic()
            .text_color(move || theme().muted_foreground),
        );
    }

    let mut def_card = view()
        .p(px(13.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .gap(px(8.0))
        .child(def_header)
        .child(
            styled_text(
                if word.definition.is_empty() {
                    "No definition recorded yet.".to_owned()
                } else {
                    word.definition.clone()
                },
                typo,
                typo.font_size,
            )
            .text_color(move || theme().foreground),
        );

    if !word.rich.example.is_empty() {
        def_card = def_card.child(
            styled_text(
                format!("\"{}\"", word.rich.example.trim()),
                typo,
                typo.meta_size(),
            )
            .italic()
            .text_color(move || theme().muted_foreground),
        );
    }

    if !word.rich.synonyms.is_empty() {
        let syn_row = word.rich.synonyms.iter().take(12).fold(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.0))
                .child(
                    text("Synonyms:")
                        .text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if color_coding {
                            adaptive(0x047857, 0x34D399)
                        } else {
                            theme().primary
                        }),
                ),
            |row, syn| {
                let jump = syn.clone();
                row.child(pill_button(
                    syn.clone(),
                    11.0,
                    if color_coding {
                        PillTone::Emerald
                    } else {
                        PillTone::Outline
                    },
                    move || ui.state.open_dictionary_with_term(Some(&jump)),
                ))
            },
        );
        def_card = def_card.child(syn_row);
    }

    if !word.rich.antonyms.is_empty() {
        let ant_row = word.rich.antonyms.iter().take(10).fold(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.0))
                .child(
                    text("Antonyms:")
                        .text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if color_coding {
                            adaptive(0xBE123C, 0xFDA4AF)
                        } else {
                            theme().destructive
                        }),
                ),
            |row, ant| {
                let jump = ant.clone();
                row.child(pill_button(
                    ant.clone(),
                    11.0,
                    if color_coding {
                        PillTone::Rose
                    } else {
                        PillTone::Outline
                    },
                    move || ui.state.open_dictionary_with_term(Some(&jump)),
                ))
            },
        );
        def_card = def_card.child(ant_row);
    }

    if !word.rich.word_family.is_empty() {
        let fam_row = word.rich.word_family.iter().take(10).fold(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(5.0))
                .child(
                    text("Word Family:")
                        .text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if color_coding {
                            adaptive(0x4338CA, 0xA5B4FC)
                        } else {
                            theme().muted_foreground
                        }),
                ),
            |row, derived| {
                let jump = derived.clone();
                row.child(pill_button(
                    derived.clone(),
                    11.0,
                    if color_coding {
                        PillTone::Violet
                    } else {
                        PillTone::Outline
                    },
                    move || ui.state.open_dictionary_with_term(Some(&jump)),
                ))
            },
        );
        def_card = def_card.child(fam_row);
    }

    if !word.rich.etymology.is_empty() && word.rich.etymology.chars().count() > 96 {
        def_card = def_card.child(
            view()
                .p_2()
                .rounded(px(7.0))
                .bg(move || theme().muted)
                .child(
                    text(format!("Etymology: {}", word.rich.etymology))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                ),
        );
    }
    col = col.child(def_card);

    // 5. Captured PDF Reading Context Card
    if !word.source_path.is_empty() || !word.context.is_empty() {
        let src_label = if word.source_path.is_empty() {
            "Reading Context".to_owned()
        } else if word.page > 0 {
            format!(
                "{} | Page {}",
                file_name_label(&word.source_path),
                word.page
            )
        } else {
            file_name_label(&word.source_path)
        };
        let mut ctx_box = view()
            .p(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(if color_coding {
                adaptive(0xA7F3D0, 0x059669)
            } else {
                theme().border
            })
            .bg(if color_coding {
                adaptive(0xECFDF5, 0x062E22)
            } else {
                theme().background
            })
            .gap(px(4.0))
            .child(
                text("CAPTURED PDF READING CONTEXT")
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if color_coding {
                        adaptive(0x047857, 0x6EE7B7)
                    } else {
                        theme().foreground
                    }),
            )
            .child(
                text(src_label)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().foreground),
            );
        if !word.context.is_empty() {
            ctx_box = ctx_box.child(
                styled_text(
                    format!("\"{}\"", word.context.trim()),
                    typo,
                    typo.meta_size(),
                )
                .italic()
                .text_color(move || theme().muted_foreground),
            );
        }
        col = col.child(ctx_box);
    }

    // 6. 5-Tile FSRS-5 Telemetry Strip
    let phase_lbl = match word.srs.phase {
        CardPhase::New => "FSRS-5 (New)",
        CardPhase::Learning => "FSRS-5 (Learn)",
        CardPhase::Review => "FSRS-5 (Review)",
        CardPhase::Relearning => "FSRS-5 (Relearn)",
    };
    let stability_lbl = if word.srs.stability > 0.0 {
        format!("{:.1} days", word.srs.stability)
    } else {
        "New".to_owned()
    };
    let difficulty_lbl = if word.srs.difficulty > 0.0 {
        let elapsed_days = word.srs.last_review.map_or(0.0, |prev| {
            ((now - prev).max(0) as f64) / (SECONDS_PER_DAY as f64)
        });
        let ret = (FsrsScheduler::retrievability(elapsed_days, word.srs.stability) * 100.0).round();
        format!("{:.1}/10 ({:.0}% R)", word.srs.difficulty, ret)
    } else {
        "Unrated".to_owned()
    };
    let reps_lbl = format!("{} / {}", word.srs.reps, word.srs.lapses);
    let due_lbl = format_due_relative(word.srs.due, now);

    let fsrs_strip = view()
        .flex_row()
        .flex_wrap()
        .gap(px(8.0))
        .child(metric_tile("Scheduler", phase_lbl.to_owned()))
        .child(metric_tile("Stability", stability_lbl))
        .child(metric_tile("Difficulty", difficulty_lbl))
        .child(metric_tile("Reviews / Lapses", reps_lbl))
        .child(metric_tile("Next Due", due_lbl));

    col.child(fsrs_strip)
}

/// Builds Tab 2: Practice Arena with all 7 interactive vocabulary activities.
fn build_practice_tab(
    ui: VocabUi,
    host: VocabularyHost,
    typo: &DictionaryTypography,
    color_coding: bool,
    now: i64,
) -> View {
    let act = ui.activity.get();
    let deck_id = ui.practice_deck_id.get();
    let ahead = ui.study_ahead.get();
    let auto_speak = ui.auto_pronounce.get();
    let fallback_all = ui.practice_all_fallback.get();
    let pinned_id = ui.pinned_word_id.get();
    let done_count = ui.session_done.get();
    let window = if ahead {
        DueWindow::StudyAhead
    } else {
        DueWindow::DueNow
    };

    let (decks, queue, used_fallback, pinned_word): (
        Vec<VocabularyDeck>,
        Vec<VocabularyWord>,
        bool,
        Option<VocabularyWord>,
    ) = ui.state.vocabulary.with(|v| {
        let mut fallback_used = false;
        let mut q: Vec<VocabularyWord> = v
            .due_words(&deck_id, now, window)
            .into_iter()
            .cloned()
            .collect();
        if q.is_empty() && fallback_all {
            fallback_used = true;
            q = v
                .words()
                .iter()
                .filter(|w| w.in_deck(&deck_id) && !w.definition.is_empty())
                .cloned()
                .collect();
        }
        let pinned = pinned_id.as_deref().and_then(|id| v.find(id)).cloned();
        (v.decks().to_vec(), q, fallback_used, pinned)
    });

    let current_word = pinned_word.or_else(|| {
        if queue.is_empty() {
            None
        } else {
            let cursor = ui.practice_cursor.get() % queue.len();
            queue.get(cursor).or_else(|| queue.first()).cloned()
        }
    });

    let activities: [(VocabActivity, &str, bool); 7] = [
        (VocabActivity::Flashcards, "1. Flashcards", false),
        (VocabActivity::MeaningChoice, "2. Meaning Quiz", false),
        (VocabActivity::WordChoice, "3. Word Quiz", false),
        (VocabActivity::Spelling, "4. Spelling", false),
        (VocabActivity::WordScramble, "5. Word Scramble", false),
        (VocabActivity::MatchPairs, "6. Matching Pairs", false),
        (VocabActivity::ActiveUpgrade, "7. Active Upgrade", true),
    ];

    let act_pills = activities.into_iter().fold(
        view().flex_row().flex_wrap().gap(px(6.0)),
        |row, (kind, label, is_upgrade)| {
            let active = act == kind;
            let tone = if active {
                PillTone::Primary
            } else if is_upgrade {
                semantic_tone(PillTone::Violet, color_coding)
            } else {
                PillTone::Outline
            };
            row.child(pill_button(label.to_owned(), 11.5, tone, move || {
                ui.activity.set(kind);
                ui.reset_practice_turn();
                if kind == VocabActivity::MatchPairs {
                    ui.reset_match_board();
                }
            }))
        },
    );

    let mut controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(
            text(format!(
                "Session: {done_count} reviewed | {} in queue",
                queue.len()
            ))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || theme().muted_foreground),
        )
        .child(pill_button(
            if ahead {
                "Study Ahead (+24h): On".to_owned()
            } else {
                "Study Ahead (+24h)".to_owned()
            },
            11.0,
            if ahead {
                PillTone::Primary
            } else {
                PillTone::Outline
            },
            move || {
                ui.study_ahead.update(|v| *v = !*v);
                ui.practice_all_fallback.set(false);
                ui.practice_cursor.set(0);
                ui.reset_practice_turn();
            },
        ))
        .child(pill_button(
            if auto_speak {
                "Auto-Pronounce: On".to_owned()
            } else {
                "Auto-Pronounce: Off".to_owned()
            },
            11.0,
            if auto_speak {
                if color_coding {
                    PillTone::Emerald
                } else {
                    PillTone::Primary
                }
            } else {
                PillTone::Outline
            },
            move || ui.auto_pronounce.update(|v| *v = !*v),
        ));

    if !deck_id.is_empty() {
        let deck_lbl = deck_display_name(&decks, &deck_id);
        controls = controls.child(pill_button(
            format!("Deck: {deck_lbl} (All)"),
            11.0,
            semantic_tone(PillTone::Amber, color_coding),
            move || {
                ui.practice_deck_id.set(String::new());
                ui.practice_all_fallback.set(false);
                ui.practice_cursor.set(0);
                ui.reset_practice_turn();
                ui.reset_match_board();
            },
        ));
    }

    let top_bar = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(act_pills)
        .child(controls);

    let stage = match (act, current_word) {
        (VocabActivity::MatchPairs, _) => build_match_pairs_stage(ui, &deck_id, typo, color_coding),
        (_, None) => build_practice_empty_stage(ui, &deck_id, color_coding),
        (VocabActivity::Flashcards, Some(current)) => {
            build_flashcard_stage(ui, &current, &decks, used_fallback, typo, color_coding, now)
        }
        (
            VocabActivity::MeaningChoice | VocabActivity::WordChoice | VocabActivity::ActiveUpgrade,
            Some(current),
        ) => build_choice_stage(ui, act, &current, used_fallback, typo, color_coding),
        (VocabActivity::Spelling | VocabActivity::WordScramble, Some(current)) => {
            build_typed_stage(ui, act, &current, used_fallback, typo, color_coding)
        }
    };

    let content = view()
        .w_full()
        .min_w(px(0.0))
        .gap_3()
        .child(top_bar)
        .child(stage);
    match host {
        VocabularyHost::StandaloneWindow => view()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                crate::scroll_bar::popup_scroll(content)
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0)),
            ),
        VocabularyHost::ModalFallback => view().w_full().min_w(px(0.0)).child(
            crate::scroll_bar::popup_scroll(content)
                .w_full()
                .max_h(px(470.0)),
        ),
    }
}

/// Builds the Practice Arena empty state, scoping counts to the active `deck_id` and offering
/// `"Switch to All Decks"` when only the filtered deck has no words yet.
fn build_practice_empty_stage(ui: VocabUi, deck_id: &str, color_coding: bool) -> View {
    let (deck_saved, library_saved) = ui.state.vocabulary.with(|v| {
        let in_deck = v
            .words()
            .iter()
            .filter(|w| w.in_deck(deck_id) && !w.definition.is_empty())
            .count();
        let in_lib = v
            .words()
            .iter()
            .filter(|w| !w.definition.is_empty())
            .count();
        (in_deck, in_lib)
    });
    let deck_is_empty_but_library_has_words =
        deck_saved == 0 && !deck_id.is_empty() && library_saved > 0;

    let heading = if deck_is_empty_but_library_has_words {
        "No defined words in this deck yet".to_owned()
    } else if deck_saved == 0 {
        "No defined vocabulary words yet".to_owned()
    } else {
        "All caught up for now!".to_owned()
    };

    let body_msg = if deck_is_empty_but_library_has_words {
        format!(
            "This deck has no installed defined words yet, while your library has {library_saved} words in other decks. Switch to All Decks or install words for this deck."
        )
    } else if deck_saved == 0 {
        "Install a Built-in Study Deck (with instant offline mnemonics) or add words in the Library tab to begin FSRS-5 practice.".to_owned()
    } else {
        "Every due word in this deck has been reviewed. Turn on Study Ahead (+24h), drill any saved words, or install another Study Deck batch.".to_owned()
    };

    let mut btn_row = view().flex_row().flex_wrap().gap_2();
    if deck_is_empty_but_library_has_words {
        btn_row = btn_row.child(pill_button(
            "Switch to All Decks".to_owned(),
            12.0,
            PillTone::Primary,
            move || {
                ui.practice_deck_id.set(String::new());
                ui.practice_all_fallback.set(false);
                ui.practice_cursor.set(0);
                ui.reset_practice_turn();
                ui.reset_match_board();
            },
        ));
    } else if deck_saved > 0 {
        btn_row = btn_row
            .child(pill_button(
                "Enable Study Ahead (+24h)".to_owned(),
                12.0,
                PillTone::Primary,
                move || {
                    ui.study_ahead.set(true);
                    ui.practice_all_fallback.set(false);
                    ui.practice_cursor.set(0);
                    ui.reset_practice_turn();
                },
            ))
            .child(pill_button(
                "Practice All Saved Words".to_owned(),
                12.0,
                semantic_tone(PillTone::Emerald, color_coding),
                move || {
                    ui.practice_all_fallback.set(true);
                    ui.practice_cursor.set(0);
                    ui.reset_practice_turn();
                },
            ));
    }
    btn_row = btn_row.child(pill_button(
        "Open Built-in Study Decks".to_owned(),
        12.0,
        PillTone::Outline,
        move || ui.active_tab.set(VocabTab::Decks),
    ));

    view()
        .p_4()
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_3()
        .child(
            text(heading)
                .text_size(px(16.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            text(body_msg)
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(btn_row)
}

/// Builds the FSRS-5 Flashcards stage with progressive hints and live interval previews.
fn build_flashcard_stage(
    ui: VocabUi,
    word: &VocabularyWord,
    decks: &[VocabularyDeck],
    used_fallback: bool,
    typo: &DictionaryTypography,
    color_coding: bool,
    now: i64,
) -> View {
    let revealed = ui.card_revealed.get();
    let hints = ui.hint_level.get();
    let auto_speak = ui.auto_pronounce.get();
    let deck_name = if word.deck_id.is_empty() {
        "Vocabulary Library".to_owned()
    } else {
        deck_display_name(decks, &word.deck_id)
    };

    let speak_headword = word.word.clone();
    let speak_on_reveal = word.word.clone();
    let pin_h1 = word.id.clone();
    let pin_h2 = word.id.clone();
    let pin_reveal = word.id.clone();

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text(format!("FSRS-5 ACTIVE RECALL | {deck_name}"))
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0))
                .child(pill_button(
                    "Hint 1: Respelling".to_owned(),
                    11.0,
                    if hints >= 1 {
                        if color_coding {
                            PillTone::Sky
                        } else {
                            PillTone::Primary
                        }
                    } else {
                        PillTone::Outline
                    },
                    move || {
                        ui.pin_practice_word(&pin_h1, used_fallback);
                        ui.hint_level.update(|h| *h = (*h).max(1));
                    },
                ))
                .child(pill_button(
                    "Hint 2: Mnemonic".to_owned(),
                    11.0,
                    if hints >= 2 {
                        if color_coding {
                            PillTone::Amber
                        } else {
                            PillTone::Primary
                        }
                    } else {
                        PillTone::Outline
                    },
                    move || {
                        ui.pin_practice_word(&pin_h2, used_fallback);
                        ui.hint_level.update(|h| *h = (*h).max(2));
                    },
                ))
                .child(pill_button(
                    "Pronounce".to_owned(),
                    11.0,
                    PillTone::Outline,
                    move || ui.state.speak_vocabulary_word(&speak_headword, false),
                )),
        );

    let mut prompt_block = view().items_center().py(px(12.0)).gap_2().child(
        styled_text(
            word.word.clone(),
            typo,
            (typo.headword_size() + 4.0).min(36.0),
        )
        .font_weight(FontWeight::BOLD)
        .text_color(move || theme().popover_foreground),
    );

    if !word.rich.part_of_speech.is_empty() {
        prompt_block = prompt_block.child(
            text(word.rich.part_of_speech.clone())
                .text_size(px(12.0))
                .italic()
                .text_color(move || theme().muted_foreground),
        );
    }

    if hints >= 1 || revealed {
        let mut pron_parts = Vec::new();
        if !word.rich.respelling.is_empty() {
            pron_parts.push(word.rich.respelling.clone());
        }
        if !word.rich.ipa_us.is_empty() {
            pron_parts.push(format!("/{}/", word.rich.ipa_us.trim_matches('/')));
        }
        if !word.rich.hyphenation.is_empty() {
            pron_parts.push(word.rich.hyphenation.clone());
        }
        let hint1_text = if pron_parts.is_empty() {
            format!("{} letters", word.word.chars().count())
        } else {
            pron_parts.join(" | ")
        };
        prompt_block = prompt_block.child(
            view()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(7.0))
                .bg(if color_coding {
                    adaptive(0xE0F2FE, 0x0C4A6E)
                } else {
                    theme().accent
                })
                .child(
                    text(hint1_text)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if color_coding {
                            adaptive(0x0369A1, 0x7DD3FC)
                        } else {
                            theme().accent_foreground
                        }),
                ),
        );
    }

    if hints >= 2 && !revealed {
        let hint2_text = if !word.rich.mnemonic.is_empty() {
            format!("Mnemonic: {}", word.rich.mnemonic)
        } else if let Some(syn) = word.rich.synonyms.first() {
            format!("Synonym hint: {syn}")
        } else if !word.context.is_empty() {
            format!(
                "Context: {}",
                mask_word_in_sentence(&word.context, &word.word)
            )
        } else {
            "No mnemonic stored for this word.".to_owned()
        };
        prompt_block = prompt_block.child(
            view()
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xFDE68A, 0xB45309)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xFFFBEB, 0x2B1D0A)
                } else {
                    theme().background
                })
                .child(
                    text(hint2_text)
                        .text_size(px(12.5))
                        .text_color(if color_coding {
                            adaptive(0xB45309, 0xFCD34D)
                        } else {
                            theme().foreground
                        }),
                ),
        );
    }

    let mut stage = view()
        .p(px(18.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_3()
        .child(header)
        .child(prompt_block);

    if !revealed {
        stage = stage.child(view().flex_row().justify_center().child(pill_button(
            "Reveal Answer".to_owned(),
            13.0,
            PillTone::Primary,
            move || {
                ui.pin_practice_word(&pin_reveal, used_fallback);
                if auto_speak {
                    ui.state.speak_vocabulary_word(&speak_on_reveal, false);
                }
                ui.card_revealed.set(true);
            },
        )));
    } else {
        let mut answer_box = view()
            .p(px(14.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .gap(px(8.0))
            .child(
                styled_text(word.definition.clone(), typo, typo.font_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().foreground),
            );
        if !word.rich.example.is_empty() {
            answer_box = answer_box.child(
                styled_text(
                    format!("\"{}\"", word.rich.example.trim()),
                    typo,
                    typo.meta_size(),
                )
                .italic()
                .text_color(move || theme().muted_foreground),
            );
        }
        if !word.rich.mnemonic.is_empty() {
            answer_box = answer_box.child(
                view()
                    .p(px(9.0))
                    .rounded(px(7.0))
                    .bg(if color_coding {
                        adaptive(0xFFFBEB, 0x2B1D0A)
                    } else {
                        theme().muted
                    })
                    .child(
                        text(format!("Mnemonic: {}", word.rich.mnemonic))
                            .text_size(px(12.0))
                            .text_color(if color_coding {
                                adaptive(0xB45309, 0xFCD34D)
                            } else {
                                theme().foreground
                            }),
                    ),
            );
        }
        if let Some(trig) = word.rich.triggers.first() {
            answer_box = answer_box.child(
                text(format!(
                    "Word Upgrade: \"{}\" -> {} (+{:.2})",
                    trig.everyday, word.word, trig.gap
                ))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if color_coding {
                    adaptive(0x7E22CE, 0xD8B4FE)
                } else {
                    theme().muted_foreground
                }),
            );
        }

        let preview = FsrsScheduler::new().preview(word.srs, now);
        let grade_specs = [
            (Rating::Again, "1 Again", preview.again_days, PillTone::Rose),
            (Rating::Hard, "2 Hard", preview.hard_days, PillTone::Amber),
            (Rating::Good, "3 Good", preview.good_days, PillTone::Emerald),
            (Rating::Easy, "4 Easy", preview.easy_days, PillTone::Sky),
        ];

        let grade_row = grade_specs.into_iter().fold(
            view().flex_row().flex_wrap().gap_2(),
            |row, (rating, label, days, tone)| {
                let id_c = word.id.clone();
                let w_c = word.word.clone();
                let ivl = format_interval_days(days);
                let (bg_col, border_col, fg_col) = grade_button_palette(tone, color_coding);
                row.child(
                    button()
                        .on_press(move || {
                            ui.record_review(&id_c, &w_c, rating, now_secs());
                            ui.advance_practice_card(used_fallback);
                        })
                        .flex_1()
                        .min_w(px(110.0))
                        .py(px(9.0))
                        .px(px(10.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(border_col)
                        .bg(bg_col)
                        .child(
                            view()
                                .items_center()
                                .gap(px(2.0))
                                .child(
                                    text(label)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(fg_col),
                                )
                                .child(text(ivl).text_size(px(11.0)).text_color(fg_col)),
                        ),
                )
            },
        );

        stage = stage.child(answer_box).child(grade_row);
    }

    stage
}

/// Builds the interactive multiple-choice stage for `MeaningChoice`, `WordChoice`, and `ActiveUpgrade`.
fn build_choice_stage(
    ui: VocabUi,
    activity: VocabActivity,
    word: &VocabularyWord,
    used_fallback: bool,
    typo: &DictionaryTypography,
    color_coding: bool,
) -> View {
    let auto_speak = ui.auto_pronounce.get();
    let nonce = ui.question_nonce.get();
    let question_res = cached_question(ui, activity, &word.id, nonce);
    let question = match question_res {
        Ok(q) => q,
        Err(msg) => {
            return view()
                .p_4()
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted)
                .gap_2()
                .child(
                    text(msg)
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(pill_button(
                    "Open Built-in Study Decks".to_owned(),
                    11.5,
                    PillTone::Primary,
                    move || ui.active_tab.set(VocabTab::Decks),
                ));
        }
    };

    let picked = ui.selected_choice.get();
    let correct_idx = question.correct_index;

    let kicker = match activity {
        VocabActivity::MeaningChoice => "MEANING QUIZ | PICK THE MATCHING DEFINITION",
        VocabActivity::WordChoice => "WORD QUIZ | PICK THE MATCHING WORD",
        VocabActivity::ActiveUpgrade => "EXCLUSIVE 7TH ACTIVITY | ACTIVE WORD UPGRADE",
        _ => "MULTIPLE CHOICE",
    };

    let speak_term = word.word.clone();
    let mut header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text(kicker)
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .text_color(
                    if activity == VocabActivity::ActiveUpgrade && color_coding {
                        adaptive(0x7E22CE, 0xD8B4FE)
                    } else {
                        theme().muted_foreground
                    },
                ),
        );
    if activity == VocabActivity::MeaningChoice || picked.is_some() {
        header = header.child(pill_button(
            "Pronounce".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.state.speak_vocabulary_word(&speak_term, false),
        ));
    }

    let mut stage = view()
        .p(px(18.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_3()
        .child(header);

    if activity == VocabActivity::ActiveUpgrade
        && let Some(trig) = word.rich.triggers.first()
    {
        stage = stage.child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    text("Upgrade everyday word:")
                        .text_size(px(12.5))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(if color_coding {
                            adaptive(0xFEF3C7, 0x451A03)
                        } else {
                            theme().accent
                        })
                        .child(
                            text(trig.everyday.clone())
                                .text_size(px(12.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if color_coding {
                                    adaptive(0xB45309, 0xFCD34D)
                                } else {
                                    theme().accent_foreground
                                }),
                        ),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(if color_coding {
                            adaptive(0xF3E8FF, 0x3B0764)
                        } else {
                            theme().background
                        })
                        .child(
                            text(format!("+{:.2} precision", trig.gap))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if color_coding {
                                    adaptive(0x7E22CE, 0xD8B4FE)
                                } else {
                                    theme().muted_foreground
                                }),
                        ),
                ),
        );
    }

    stage = stage.child(
        styled_text(
            question.prompt.clone(),
            typo,
            if activity == VocabActivity::MeaningChoice {
                typo.headword_size()
            } else {
                typo.font_size + 1.0
            },
        )
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().popover_foreground),
    );

    if activity == VocabActivity::ActiveUpgrade && !word.rich.example.is_empty() {
        let masked = mask_word_in_sentence(&word.rich.example, &word.word);
        stage = stage.child(
            view()
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(
                    styled_text(format!("\"{masked}\""), typo, typo.meta_size())
                        .italic()
                        .text_color(move || theme().muted_foreground),
                ),
        );
    }

    let letters = ['A', 'B', 'C', 'D'];
    let choices_col =
        question
            .choices
            .iter()
            .enumerate()
            .fold(view().gap(px(7.0)), |col, (idx, choice_text)| {
                let letter = letters.get(idx).copied().unwrap_or('?');
                let is_correct = correct_idx == Some(idx);
                let is_picked = picked == Some(idx);
                let answered = picked.is_some();

                let (bg_col, border_col, fg_col, suffix) = if answered && is_correct {
                    if color_coding {
                        (
                            adaptive(0xECFDF5, 0x064E3B),
                            adaptive(0x10B981, 0x34D399),
                            adaptive(0x047857, 0xA7F3D0),
                            "Correct",
                        )
                    } else {
                        (
                            theme().accent,
                            theme().primary,
                            theme().accent_foreground,
                            "Correct",
                        )
                    }
                } else if answered && is_picked && !is_correct {
                    if color_coding {
                        (
                            adaptive(0xFFF1F2, 0x4C0519),
                            adaptive(0xF43F5E, 0xFB7185),
                            adaptive(0xBE123C, 0xFECDD3),
                            "Incorrect",
                        )
                    } else {
                        (
                            theme().background,
                            theme().border,
                            theme().muted_foreground,
                            "Incorrect",
                        )
                    }
                } else {
                    (theme().background, theme().border, theme().foreground, "")
                };

                let w_id = word.id.clone();
                let w_txt = word.word.clone();

                col.child(
                    button()
                        .on_press(move || {
                            if untracked(|| ui.selected_choice.get()).is_some() {
                                return;
                            }
                            ui.pin_practice_word(&w_id, used_fallback);
                            ui.selected_choice.set(Some(idx));
                            if auto_speak {
                                ui.state.speak_vocabulary_word(&w_txt, false);
                            }
                            let rating = if is_correct {
                                Rating::Good
                            } else {
                                Rating::Again
                            };
                            ui.record_review(&w_id, &w_txt, rating, now_secs());
                        })
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(border_col)
                        .bg(bg_col)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .child(
                                    text(format!("({letter})  {choice_text}"))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(typo.font_size))
                                        .font_weight(if answered && is_correct {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(fg_col),
                                )
                                .child(
                                    text(suffix)
                                        .flex_shrink(0.0)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(fg_col),
                                ),
                        ),
                )
            });

    stage = stage.child(choices_col);

    if let Some(chosen_idx) = picked {
        let was_right = correct_idx == Some(chosen_idx);
        let mut fb = view()
            .p(px(11.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(if !color_coding {
                theme().border
            } else if was_right {
                adaptive(0xA7F3D0, 0x10B981)
            } else {
                adaptive(0xFECDD3, 0xF43F5E)
            })
            .bg(if !color_coding {
                theme().background
            } else if was_right {
                adaptive(0xECFDF5, 0x062E22)
            } else {
                adaptive(0xFFF1F2, 0x3B0A16)
            })
            .gap(px(5.0))
            .child(
                text(if was_right {
                    format!("Correct! \"{}\" graded Good on FSRS-5.", word.word)
                } else {
                    format!("Answer: {} (graded Again on FSRS-5).", question.answer)
                })
                .text_size(px(12.5))
                .font_weight(FontWeight::BOLD)
                .text_color(if !color_coding {
                    theme().foreground
                } else if was_right {
                    adaptive(0x047857, 0xA7F3D0)
                } else {
                    adaptive(0xBE123C, 0xFECDD3)
                }),
            );
        if !word.rich.mnemonic.is_empty() {
            fb = fb.child(
                text(format!("Mnemonic: {}", word.rich.mnemonic))
                    .text_size(px(11.5))
                    .text_color(move || theme().foreground),
            );
        }
        fb = fb.child(
            view()
                .flex_row()
                .justify_end()
                .child(view().flex_shrink(0.0).child(pill_button(
                    "Next Question".to_owned(),
                    12.0,
                    PillTone::Primary,
                    move || ui.advance_practice_card(used_fallback),
                ))),
        );
        stage = stage.child(fb);
    }

    stage
}

/// Builds the free-response stage for `Spelling` and `WordScramble`.
fn build_typed_stage(
    ui: VocabUi,
    activity: VocabActivity,
    word: &VocabularyWord,
    used_fallback: bool,
    typo: &DictionaryTypography,
    color_coding: bool,
) -> View {
    let auto_speak = ui.auto_pronounce.get();
    let nonce = ui.question_nonce.get();
    let question = match cached_question(ui, activity, &word.id, nonce) {
        Ok(q) => q,
        Err(msg) => {
            return view()
                .p_4()
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted)
                .child(
                    text(msg)
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                );
        }
    };

    let hints = ui.hint_level.get();
    let result = ui.typed_result.get();
    let speak_term = word.word.clone();
    let pin_h1 = word.id.clone();
    let pin_h2 = word.id.clone();

    let kicker = if activity == VocabActivity::WordScramble {
        "WORD SCRAMBLE | UNSCRAMBLE THE LETTERS TO MATCH THE DEFINITION"
    } else {
        "SPELLING & AUDIO | TYPE THE EXACT WORD"
    };

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text(kicker)
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0))
                .child(pill_button(
                    "Hint 1: Letters".to_owned(),
                    11.0,
                    if hints >= 1 {
                        if color_coding {
                            PillTone::Sky
                        } else {
                            PillTone::Primary
                        }
                    } else {
                        PillTone::Outline
                    },
                    move || {
                        ui.pin_practice_word(&pin_h1, used_fallback);
                        ui.hint_level.update(|h| *h = (*h).max(1));
                    },
                ))
                .child(pill_button(
                    "Hint 2: Mnemonic".to_owned(),
                    11.0,
                    if hints >= 2 {
                        if color_coding {
                            PillTone::Amber
                        } else {
                            PillTone::Primary
                        }
                    } else {
                        PillTone::Outline
                    },
                    move || {
                        ui.pin_practice_word(&pin_h2, used_fallback);
                        ui.hint_level.update(|h| *h = (*h).max(2));
                    },
                ))
                .child(pill_button(
                    "Pronounce".to_owned(),
                    11.0,
                    PillTone::Outline,
                    move || ui.state.speak_vocabulary_word(&speak_term, false),
                )),
        );

    let mut stage = view()
        .p(px(18.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_3()
        .child(header);

    if activity == VocabActivity::WordScramble {
        let (scrambled, def_part) = question
            .prompt
            .split_once("\n\n")
            .unwrap_or((question.prompt.as_str(), word.definition.as_str()));
        let tiles =
            scrambled
                .chars()
                .fold(view().flex_row().flex_wrap().gap(px(6.0)), |row, ch| {
                    row.child(
                        view()
                            .min_w(px(30.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(if color_coding {
                                adaptive(0xC7D2FE, 0x6366F1)
                            } else {
                                theme().border
                            })
                            .bg(if color_coding {
                                adaptive(0xEEF2FF, 0x1E1B4B)
                            } else {
                                theme().background
                            })
                            .items_center()
                            .justify_center()
                            .child(
                                text(ch.to_uppercase().to_string())
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if color_coding {
                                        adaptive(0x4338CA, 0xC7D2FE)
                                    } else {
                                        theme().foreground
                                    }),
                            ),
                    )
                });
        stage = stage.child(tiles).child(
            styled_text(def_part.to_owned(), typo, typo.font_size)
                .text_color(move || theme().foreground),
        );
    } else {
        stage = stage.child(
            styled_text(question.prompt.clone(), typo, typo.font_size + 1.0)
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().popover_foreground),
        );
    }

    if hints >= 1 {
        let first_ch = word.word.chars().next().unwrap_or('_');
        let char_count = word.word.chars().count();
        let respell = if word.rich.respelling.is_empty() {
            String::new()
        } else {
            format!(" | Respelling: {}", word.rich.respelling)
        };
        stage = stage.child(
            view()
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .bg(if color_coding {
                    adaptive(0xE0F2FE, 0x0C4A6E)
                } else {
                    theme().accent
                })
                .child(
                    text(format!(
                        "Starts with '{first_ch}' ({char_count} letters){respell}"
                    ))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if color_coding {
                        adaptive(0x0369A1, 0x7DD3FC)
                    } else {
                        theme().accent_foreground
                    }),
                ),
        );
    }

    if hints >= 2 && !word.rich.mnemonic.is_empty() {
        stage = stage.child(
            view()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(7.0))
                .bg(if color_coding {
                    adaptive(0xFFFBEB, 0x2B1D0A)
                } else {
                    theme().background
                })
                .child(
                    text(format!("Mnemonic: {}", word.rich.mnemonic))
                        .text_size(px(12.0))
                        .text_color(if color_coding {
                            adaptive(0xB45309, 0xFCD34D)
                        } else {
                            theme().foreground
                        }),
                ),
        );
    }

    let q_check = question.clone();
    let w_id = word.id.clone();
    let w_txt = word.word.clone();

    let run_check = move || {
        if untracked(|| ui.typed_result.get()).is_some() {
            return;
        }
        ui.pin_practice_word(&w_id, used_fallback);
        let entered = untracked(|| ui.typed_answer.get());
        let ok = VocabularyLibrary::check_answer(&q_check, &entered);
        ui.typed_result.set(Some((ok, q_check.answer.clone())));
        if auto_speak {
            ui.state.speak_vocabulary_word(&w_txt, false);
        }
        let rating = if ok { Rating::Good } else { Rating::Again };
        ui.record_review(&w_id, &w_txt, rating, now_secs());
    };

    let run_check_submit = run_check.clone();
    let input_row = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            view().flex_1().min_w(px(0.0)).child(
                field(input().value(move || ui.typed_answer.get()))
                    .on_change(move |s: &str| ui.typed_answer.set(s.to_owned()))
                    .on_submit(move |_: &str| run_check_submit())
                    .placeholder("Type the exact word and press Enter...")
                    .label("Answer"),
            ),
        )
        .child(view().flex_shrink(0.0).child(pill_button(
            "Check".to_owned(),
            12.0,
            PillTone::Primary,
            run_check,
        )));

    stage = stage.child(input_row);

    if let Some((ok, expected)) = result {
        stage = stage.child(
            view()
                .p(px(11.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(if !color_coding {
                    theme().border
                } else if ok {
                    adaptive(0xA7F3D0, 0x10B981)
                } else {
                    adaptive(0xFECDD3, 0xF43F5E)
                })
                .bg(if !color_coding {
                    theme().background
                } else if ok {
                    adaptive(0xECFDF5, 0x062E22)
                } else {
                    adaptive(0xFFF1F2, 0x3B0A16)
                })
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(if ok {
                        format!("Exact match! \"{expected}\" graded Good on FSRS-5.")
                    } else {
                        format!("Expected \"{expected}\" (graded Again on FSRS-5).")
                    })
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if !color_coding {
                        theme().foreground
                    } else if ok {
                        adaptive(0x047857, 0xA7F3D0)
                    } else {
                        adaptive(0xBE123C, 0xFECDD3)
                    }),
                )
                .child(view().flex_shrink(0.0).child(pill_button(
                    "Next Word".to_owned(),
                    12.0,
                    PillTone::Primary,
                    move || ui.advance_practice_card(used_fallback),
                ))),
        );
    }

    stage
}

/// Builds the 2-column interactive Matching Pairs board (up to 6 pairs) with combo streak.
fn build_match_pairs_stage(
    ui: VocabUi,
    deck_id: &str,
    typo: &DictionaryTypography,
    color_coding: bool,
) -> View {
    let auto_speak = ui.auto_pronounce.get();
    let nonce = ui.match_nonce.get();
    let board_res = cached_match_board(ui, deck_id, nonce);
    let board = match board_res {
        Ok(b) => b,
        Err(msg) => {
            return view()
                .p_4()
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted)
                .gap_2()
                .child(
                    text(msg)
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(pill_button(
                    "Install Words from 11 Decks".to_owned(),
                    11.5,
                    PillTone::Primary,
                    move || ui.active_tab.set(VocabTab::Decks),
                ));
        }
    };

    let sel_left = ui.match_left.get();
    let sel_right = ui.match_right.get();
    let done = ui.match_done.get();
    let mismatch = ui.match_mismatch.get();
    let combo = ui.match_combo.get();
    let total_pairs = board.pairs.len();

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text(format!(
                "MATCHING PAIRS | {}/{} MATCHED | COMBO STREAK: {combo}",
                done.len(),
                total_pairs
            ))
            .text_size(px(10.5))
            .font_weight(FontWeight::BOLD)
            .text_color(move || theme().muted_foreground),
        )
        .child(pill_button(
            "Shuffle New Board".to_owned(),
            11.0,
            PillTone::Outline,
            move || ui.reset_match_board(),
        ));

    let pairs_for_left = board.pairs.clone();
    let left_col = board.pairs.iter().enumerate().fold(
        view().flex_1().min_w(px(180.0)).gap(px(7.0)).child(
            text("Words")
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().muted_foreground),
        ),
        |col, (idx, pair)| {
            let matched = done.contains(&idx);
            let selected = sel_left == Some(idx);
            let (bg_col, border_col, fg_col) = match_tile_palette(matched, selected, color_coding);
            let pairs_c = pairs_for_left.clone();

            col.child(
                button()
                    .on_press(move || {
                        if untracked(|| ui.match_done.get()).contains(&idx) {
                            return;
                        }
                        if untracked(|| ui.match_left.get()) == Some(idx) {
                            ui.match_left.set(None);
                            return;
                        }
                        if let Some(right_idx) = untracked(|| ui.match_right.get()) {
                            evaluate_match_pair(ui, &pairs_c, idx, right_idx, auto_speak);
                        } else {
                            ui.match_left.set(Some(idx));
                            ui.match_mismatch.set(String::new());
                        }
                    })
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(border_col)
                    .bg(bg_col)
                    .child(
                        text(if matched {
                            format!("{} [Matched]", pair.word)
                        } else {
                            pair.word.clone()
                        })
                        .text_size(px(typo.font_size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg_col),
                    ),
            )
        },
    );

    let pairs_for_right = board.pairs.clone();
    let right_col = board.shuffled_definition_order.iter().copied().fold(
        view().flex_1().min_w(px(220.0)).gap(px(7.0)).child(
            text("Definitions")
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().muted_foreground),
        ),
        |col, def_idx| {
            let Some(pair) = board.pairs.get(def_idx) else {
                return col;
            };
            let matched = done.contains(&def_idx);
            let selected = sel_right == Some(def_idx);
            let (bg_col, border_col, fg_col) = match_tile_palette(matched, selected, color_coding);
            let pairs_c = pairs_for_right.clone();

            col.child(
                button()
                    .on_press(move || {
                        if untracked(|| ui.match_done.get()).contains(&def_idx) {
                            return;
                        }
                        if untracked(|| ui.match_right.get()) == Some(def_idx) {
                            ui.match_right.set(None);
                            return;
                        }
                        if let Some(left_idx) = untracked(|| ui.match_left.get()) {
                            evaluate_match_pair(ui, &pairs_c, left_idx, def_idx, auto_speak);
                        } else {
                            ui.match_right.set(Some(def_idx));
                            ui.match_mismatch.set(String::new());
                        }
                    })
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(border_col)
                    .bg(bg_col)
                    .child(
                        text(truncate_chars(&pair.definition, 110))
                            .text_size(px(typo.meta_size()))
                            .text_color(fg_col),
                    ),
            )
        },
    );

    let mut stage = view()
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .gap_3()
        .child(header)
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(left_col)
                .child(right_col),
        );

    if !mismatch.is_empty() {
        stage = stage.child(
            view()
                .p(px(9.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xFECDD3, 0xF43F5E)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xFFF1F2, 0x3B0A16)
                } else {
                    theme().background
                })
                .child(
                    text(mismatch)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if color_coding {
                            adaptive(0xBE123C, 0xFECDD3)
                        } else {
                            theme().foreground
                        }),
                ),
        );
    }

    if total_pairs > 0 && done.len() >= total_pairs {
        stage = stage.child(
            view()
                .p(px(12.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(if color_coding {
                    adaptive(0xA7F3D0, 0x10B981)
                } else {
                    theme().border
                })
                .bg(if color_coding {
                    adaptive(0xECFDF5, 0x062E22)
                } else {
                    theme().background
                })
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(format!(
                        "Board cleared! All {total_pairs} pairs matched and graded Good on FSRS-5 (Combo: {combo})."
                    ))
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if color_coding {
                        adaptive(0x047857, 0xA7F3D0)
                    } else {
                        theme().foreground
                    }),
                )
                .child(view().flex_shrink(0.0).child(pill_button(
                    "Next Board".to_owned(),
                    12.0,
                    semantic_tone(PillTone::Emerald, color_coding),
                    move || ui.reset_match_board(),
                ))),
        );
    }

    stage
}

/// Resolves a left/right tile pairing in Matching Pairs and records an FSRS-5 `Good` review on match.
fn evaluate_match_pair(
    ui: VocabUi,
    pairs: &[ecclesia_features::vocabulary::MatchPair],
    left_idx: usize,
    right_idx: usize,
    auto_speak: bool,
) {
    if left_idx == right_idx {
        ui.match_done.update(|list| {
            if !list.contains(&left_idx) {
                list.push(left_idx);
            }
        });
        ui.match_combo.update(|c| *c = c.saturating_add(1));
        ui.match_mismatch.set(String::new());
        if let Some(pair) = pairs.get(left_idx) {
            if auto_speak {
                ui.state.speak_vocabulary_word(&pair.word, false);
            }
            ui.record_review(&pair.word_id, &pair.word, Rating::Good, now_secs());
        }
    } else {
        ui.match_combo.set(0);
        ui.match_mismatch
            .set("Not a match. Try pairing another word with its definition.".to_owned());
    }
    ui.match_left.set(None);
    ui.match_right.set(None);
}

/// Builds Tab 3: Built-in Study Decks Hub, Custom Decks, and Portable Sync.
fn build_decks_tab(ui: VocabUi, host: VocabularyHost, color_coding: bool, now: i64) -> View {
    let new_open = ui.new_deck_open.get();
    let decks_dir_label = ui.study_decks_dir.with(|opt| match opt {
        Some(dir) => format!("Offline packs ready in {}", dir.display()),
        None => "Offline study-decks directory not found; place vocabulary deck packs in Dictionaries/study-decks.".to_owned(),
    });
    let summaries = ui.study_deck_summaries.with(|s| s.clone());

    let action_bar = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            view()
                .flex_1()
                .min_w(px(220.0))
                .gap(px(2.0))
                .child(
                    text("Built-in Study Decks (Offline Instant Install)")
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(
                    text(decks_dir_label)
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0))
                .child(pill_button(
                    if new_open {
                        "Cancel New Deck".to_owned()
                    } else {
                        "+ New Custom Deck".to_owned()
                    },
                    11.5,
                    PillTone::Primary,
                    move || ui.new_deck_open.update(|v| *v = !*v),
                ))
                .child(pill_button(
                    "Import vocabulary JSON".to_owned(),
                    11.5,
                    PillTone::Outline,
                    move || ui.import_enhanced_dialog(),
                ))
                .child(pill_button(
                    "Export JSON".to_owned(),
                    11.5,
                    PillTone::Outline,
                    move || ui.export_json_dialog(),
                ))
                .child(pill_button(
                    "Export Anki .apkg".to_owned(),
                    11.5,
                    semantic_tone(PillTone::Emerald, color_coding),
                    move || ui.export_apkg_dialog(),
                )),
        );

    let mut content = view().w_full().min_w(px(0.0)).gap_3().child(action_bar);

    if new_open {
        let create_custom = move || {
            let name = untracked(|| ui.new_deck_name.get());
            let desc = untracked(|| ui.new_deck_desc.get());
            let res = ui
                .state
                .vocabulary
                .with(|v| v.create_deck(name.trim(), desc.trim()));
            match res {
                Ok(_) => {
                    ui.state.persist_vocabulary();
                    ui.new_deck_name.set(String::new());
                    ui.new_deck_desc.set(String::new());
                    ui.new_deck_open.set(false);
                    ui.status_note
                        .set(format!("Created custom deck \"{}\".", name.trim()));
                    ui.bump();
                }
                Err(err) => ui.status_note.set(err.to_string()),
            }
        };
        content = content.child(
            view()
                .p_3()
                .rounded(px(10.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted)
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    view().flex_1().min_w(px(180.0)).child(
                        field(input().value(move || ui.new_deck_name.get()))
                            .on_change(move |s: &str| ui.new_deck_name.set(s.to_owned()))
                            .placeholder("Custom deck name")
                            .label("Deck name"),
                    ),
                )
                .child(
                    view().flex_1().min_w(px(180.0)).child(
                        field(input().value(move || ui.new_deck_desc.get()))
                            .on_change(move |s: &str| ui.new_deck_desc.set(s.to_owned()))
                            .placeholder("Optional description")
                            .label("Description"),
                    ),
                )
                .child(pill_button(
                    "Create Deck".to_owned(),
                    11.5,
                    semantic_tone(PillTone::Emerald, color_coding),
                    create_custom,
                )),
        );
    }

    // 11 Built-in Study Deck Cards
    let decks_grid = summaries.into_iter().fold(
        view()
            .w_full()
            .min_w(px(0.0))
            .flex_row()
            .flex_wrap()
            .gap(px(10.0)),
        |grid, summary| {
            let stats = ui.state.vocabulary.with(|v| v.deck_stats(summary.id, now));
            let denom = summary.word_count.max(stats.total).max(1) as f32;
            let mastered_frac = (stats.mastered as f32 / denom).clamp(0.0, 1.0);
            let learning_frac =
                (stats.learning as f32 / denom).clamp(0.0, (1.0 - mastered_frac).max(0.0));

            let mnem_pct = (summary.mnemonic_count * 100)
                .checked_div(summary.word_count)
                .unwrap_or(0);

            let count_meta = if summary.available {
                format!("{} words | {mnem_pct}% mnemonics", summary.word_count)
            } else {
                "Pack not found".to_owned()
            };

            let progress_bar = view()
                .w_full()
                .h(px(7.0))
                .rounded(px(99.0))
                .overflow_hidden()
                .bg(move || theme().border)
                .flex_row()
                .child(
                    view()
                        .w(relative(mastered_frac))
                        .h_full()
                        .bg(if color_coding {
                            adaptive(0x10B981, 0x34D399)
                        } else {
                            theme().primary
                        }),
                )
                .child(
                    view()
                        .w(relative(learning_frac))
                        .h_full()
                        .bg(if color_coding {
                            adaptive(0xF59E0B, 0xFBBF24)
                        } else {
                            theme().muted_foreground
                        }),
                );

            let deck_id_practice = summary.id.to_owned();
            let deck_id_filter = summary.id.to_owned();
            let id_top = summary.id;
            let name_top = summary.name;
            let id_batch = summary.id;
            let name_batch = summary.name;
            let id_all = summary.id;
            let name_all = summary.name;

            let mut btns = view().flex_row().flex_wrap().gap(px(5.0));
            if stats.due > 0 {
                btns = btns.child(pill_button(
                    format!("Practice Due ({})", stats.due),
                    10.5,
                    PillTone::Primary,
                    move || {
                        ui.start_practice_in_deck(
                            deck_id_practice.clone(),
                            VocabActivity::Flashcards,
                        );
                    },
                ));
            } else if stats.total > 0 {
                btns = btns.child(pill_button(
                    "Browse Deck".to_owned(),
                    10.5,
                    semantic_tone(PillTone::Emerald, color_coding),
                    move || {
                        ui.library_deck_filter.set(deck_id_filter.clone());
                        ui.active_tab.set(VocabTab::Library);
                    },
                ));
            }
            if summary.available {
                btns = btns
                    .child(pill_button(
                        "Install Top 100".to_owned(),
                        10.5,
                        if stats.total == 0 {
                            PillTone::Primary
                        } else {
                            PillTone::Outline
                        },
                        move || {
                            ui.install_study_deck_batch(
                                id_top,
                                name_top,
                                InstallBatchMode::TopHighYield(100),
                            );
                        },
                    ))
                    .child(pill_button(
                        "+25 Batch".to_owned(),
                        10.5,
                        PillTone::Outline,
                        move || {
                            ui.install_study_deck_batch(
                                id_batch,
                                name_batch,
                                InstallBatchMode::NextBatch(25),
                            );
                        },
                    ))
                    .child(pill_button(
                        "Install All".to_owned(),
                        10.5,
                        PillTone::Outline,
                        move || {
                            ui.install_study_deck_batch(id_all, name_all, InstallBatchMode::All)
                        },
                    ));
            }

            let stats_line = if stats.total > 0 {
                format!(
                    "{} Mastered | {} Learning | {} New | {} Due",
                    stats.mastered, stats.learning, stats.new_count, stats.due
                )
            } else if summary.available {
                format!("Ready offline | {} upgrade triggers", summary.trigger_count)
            } else {
                summary.description.to_owned()
            };

            grid.child(
                view()
                    .flex_1()
                    .min_w(px(250.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().muted)
                    .gap(px(7.0))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                text(summary.name)
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(move || theme().popover_foreground),
                            )
                            .child(
                                text(count_meta)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(progress_bar)
                    .child(
                        text(stats_line)
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(btns),
            )
        },
    );

    content = content.child(decks_grid);

    // Custom User-Created Decks
    let custom_decks: Vec<(VocabularyDeck, ecclesia_features::vocabulary::DeckProgress)> =
        ui.state.vocabulary.with(|v| {
            v.decks()
                .iter()
                .filter(|d| !d.builtin)
                .map(|d| (d.clone(), v.deck_stats(&d.id, now)))
                .collect()
        });

    if !custom_decks.is_empty() {
        let custom_grid = custom_decks.into_iter().fold(
            view()
                .w_full()
                .min_w(px(0.0))
                .flex_row()
                .flex_wrap()
                .gap(px(10.0)),
            |grid, (deck, stats)| {
                let id_prac = deck.id.clone();
                let id_lib = deck.id.clone();
                let id_del = deck.id.clone();
                let name_del = deck.name.clone();
                grid.child(
                    view()
                        .flex_1()
                        .min_w(px(250.0))
                        .p(px(12.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .gap(px(6.0))
                        .child(
                            text(deck.name)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().popover_foreground),
                        )
                        .child(
                            text(if deck.description.is_empty() {
                                format!(
                                    "{} words | {} mastered | {} due",
                                    stats.total, stats.mastered, stats.due
                                )
                            } else {
                                format!(
                                    "{} ({} words, {} due)",
                                    deck.description, stats.total, stats.due
                                )
                            })
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(5.0))
                                .child(pill_button(
                                    "Practice".to_owned(),
                                    10.5,
                                    PillTone::Primary,
                                    move || {
                                        ui.start_practice_in_deck(
                                            id_prac.clone(),
                                            VocabActivity::Flashcards,
                                        );
                                    },
                                ))
                                .child(pill_button(
                                    "View in Library".to_owned(),
                                    10.5,
                                    PillTone::Outline,
                                    move || {
                                        ui.library_deck_filter.set(id_lib.clone());
                                        ui.active_tab.set(VocabTab::Library);
                                    },
                                ))
                                .child(pill_button(
                                    "Delete".to_owned(),
                                    10.5,
                                    semantic_tone(PillTone::Rose, color_coding),
                                    move || {
                                        if ui.state.vocabulary.with(|v| v.remove_deck(&id_del)) {
                                            ui.state.persist_vocabulary();
                                            ui.status_note.set(format!(
                                                "Deleted custom deck \"{name_del}\"."
                                            ));
                                            ui.bump();
                                        }
                                    },
                                )),
                        ),
                )
            },
        );
        content = content
            .child(
                text("Custom Decks")
                    .text_size(px(13.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(move || theme().popover_foreground),
            )
            .child(custom_grid);
    }

    match host {
        VocabularyHost::StandaloneWindow => view()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                crate::scroll_bar::popup_scroll(content)
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0)),
            ),
        VocabularyHost::ModalFallback => view().w_full().min_w(px(0.0)).child(
            crate::scroll_bar::popup_scroll(content)
                .w_full()
                .max_h(px(470.0)),
        ),
    }
}

/// Builds the bottom studio footer bar with status note, totals, and Done button.
fn build_footer_bar(
    ui: VocabUi,
    close: impl Fn() + Copy + 'static,
    total_words: usize,
    total_due: usize,
    total_mastered: usize,
) -> View {
    let note = ui.status_note.get();
    let summary = format!(
        "{total_words} saved words | {total_due} due now | {total_mastered} mastered | FSRS-5 active"
    );

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text(if note.is_empty() { summary } else { note })
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_shrink(0.0)
                .child(action_button("ink_tools.done", Tone::Plain, close)),
        )
}

/// Retrieves or generates and caches a [`VocabularyQuestion`] for `(activity, word_id, nonce)`.
fn cached_question(
    ui: VocabUi,
    activity: VocabActivity,
    word_id: &str,
    nonce: u64,
) -> Result<VocabularyQuestion, String> {
    if let Some(cached) = ui.question_cache.with(|slot| {
        slot.as_ref().and_then(|(c_act, c_id, c_nonce, q)| {
            (*c_act == activity && c_id == word_id && *c_nonce == nonce).then(|| q.clone())
        })
    }) {
        return Ok(cached);
    }
    let generated = ui
        .state
        .vocabulary
        .with(|v| v.make_question(word_id, activity))
        .map_err(|e| e.to_string())?;
    ui.question_cache.with(|slot| {
        *slot = Some((activity, word_id.to_owned(), nonce, generated.clone()));
    });
    Ok(generated)
}

/// Retrieves or generates and caches a [`MatchPairsBoard`] for `(deck_id, nonce)`.
fn cached_match_board(ui: VocabUi, deck_id: &str, nonce: u64) -> Result<MatchPairsBoard, String> {
    if let Some(cached) = ui.match_board.with(|slot| {
        slot.as_ref().and_then(|(c_deck, c_nonce, board)| {
            (c_deck == deck_id && *c_nonce == nonce).then(|| board.clone())
        })
    }) {
        return Ok(cached);
    }
    let generated = ui.state.vocabulary.with(|v| {
        v.make_match_pairs(deck_id, 6)
            .or_else(|_| v.make_match_pairs("", 6))
    });
    match generated {
        Ok(board) => {
            ui.match_board
                .with(|slot| *slot = Some((deck_id.to_owned(), nonce, board.clone())));
            Ok(board)
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Builds a compact FSRS telemetry metric tile.
fn metric_tile(label: &str, value: String) -> View {
    view()
        .flex_1()
        .min_w(px(110.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .items_center()
        .gap(px(2.0))
        .child(
            text(value)
                .text_size(px(12.5))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().popover_foreground)
                .tabular_nums(),
        )
        .child(
            text(label.to_owned())
                .text_size(px(10.0))
                .text_color(move || theme().muted_foreground),
        )
}

/// Builds a compact styled pill button matching EcclesiaPDF's Dictionary & Study visual language.
fn pill_button(
    label: String,
    size_px: f32,
    tone: PillTone,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut b = button()
        .on_press(on_press)
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(6.0));
    b = match tone {
        PillTone::Primary => b.bg(move || theme().primary),
        PillTone::Outline => b
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background),
        PillTone::Emerald => b
            .border_1()
            .border_color(adaptive(0xA7F3D0, 0x10B981))
            .bg(adaptive(0xECFDF5, 0x064E3B)),
        PillTone::Amber => b
            .border_1()
            .border_color(adaptive(0xFDE68A, 0xD97706))
            .bg(adaptive(0xFFFBEB, 0x451A03)),
        PillTone::Rose => b
            .border_1()
            .border_color(adaptive(0xFECDD3, 0xF43F5E))
            .bg(adaptive(0xFFF1F2, 0x4C0519)),
        PillTone::Violet => b
            .border_1()
            .border_color(adaptive(0xDDD6FE, 0x9333EA))
            .bg(adaptive(0xF5F3FF, 0x3B0764)),
        PillTone::Sky => b
            .border_1()
            .border_color(adaptive(0xBAE6FD, 0x0284C7))
            .bg(adaptive(0xE0F2FE, 0x0C4A6E)),
        PillTone::Mastery(lvl, active) => {
            let (bg, border, _) = mastery_palette(lvl, active);
            b.border_1().border_color(border).bg(bg)
        }
    };
    let bold_weight = matches!(tone, PillTone::Primary | PillTone::Mastery(_, true));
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
                PillTone::Emerald => adaptive(0x047857, 0xA7F3D0),
                PillTone::Amber => adaptive(0xB45309, 0xFCD34D),
                PillTone::Rose => adaptive(0xBE123C, 0xFECDD3),
                PillTone::Violet => adaptive(0x7E22CE, 0xE9D5FF),
                PillTone::Sky => adaptive(0x0369A1, 0x7DD3FC),
                PillTone::Mastery(lvl, active) => mastery_palette(lvl, active).2,
            }),
    )
}

/// Applies the user's live Dictionary typography settings to a [`Text`] node.
fn styled_text(content: String, typo: &DictionaryTypography, size_px: f32) -> Text {
    let lh = if (size_px - typo.font_size).abs() < 0.01 {
        typo.body_line_height()
    } else {
        (size_px * typo.line_spacing).max(size_px + 2.0)
    };
    let el = text(content).text_size(px(size_px)).line_height(px(lh));
    match typo.font_family.as_deref() {
        Some(family) if !family.is_empty() => el.font_family(SharedString::from(family.to_owned())),
        _ => el,
    }
}

/// Maps semantic [`PillTone`] variants to neutral theme styling when `color_coding` is disabled.
const fn semantic_tone(tone: PillTone, color_coding: bool) -> PillTone {
    if color_coding {
        return tone;
    }
    match tone {
        PillTone::Primary | PillTone::Outline => tone,
        PillTone::Mastery(_, true) => PillTone::Primary,
        PillTone::Mastery(_, false)
        | PillTone::Emerald
        | PillTone::Amber
        | PillTone::Rose
        | PillTone::Violet
        | PillTone::Sky => PillTone::Outline,
    }
}

/// Constructs an [`AdaptiveColor`] from light and dark 24-bit RGB hex literals.
fn adaptive(light: u32, dark: u32) -> AdaptiveColor {
    AdaptiveColor::new(rgb(light), rgb(dark))
}

/// Returns `(background, border, foreground)` for a 1-5 mastery pill with WCAG AA contrast.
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
            adaptive(0xB45309, 0xB45309),
            adaptive(0x92400E, 0xFBBF24),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (2, false) => (
            adaptive(0xFEF3C7, 0x78350F),
            adaptive(0xFCD34D, 0xD97706),
            adaptive(0xB45309, 0xFDE68A),
        ),
        (3, true) => (
            adaptive(0xA16207, 0xA16207),
            adaptive(0x854D0E, 0xFACC15),
            adaptive(0xFFFFFF, 0xFFFFFF),
        ),
        (3, false) => (
            adaptive(0xFEF9C3, 0x713F12),
            adaptive(0xFDE047, 0xCA8A04),
            adaptive(0xA16207, 0xFEF08A),
        ),
        (4, true) => (
            adaptive(0x047857, 0x047857),
            adaptive(0x065F46, 0x34D399),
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
        (adaptive(0xDBEAFE, 0x1E3A8A), adaptive(0x1D4ED8, 0xBFDBFE))
    } else if low.starts_with("verb") || low == "v" || low == "v." {
        (adaptive(0xF3E8FF, 0x4C1D95), adaptive(0x7E22CE, 0xDDD6FE))
    } else if low.starts_with("adj") {
        (adaptive(0xFEF3C7, 0x78350F), adaptive(0xB45309, 0xFDE68A))
    } else if low.starts_with("adv") {
        (adaptive(0xCCFBF1, 0x134E4A), adaptive(0x0F766E, 0x99F6E4))
    } else {
        (adaptive(0xF1F5F9, 0x1E293B), adaptive(0x475569, 0xCBD5E1))
    }
}

/// Returns the status dot color for a word row in the left rail.
fn mastery_dot_color(level: u8, is_due: bool, color_coding: bool) -> AdaptiveColor {
    if !color_coding {
        return if is_due {
            theme().primary
        } else {
            theme().muted_foreground
        };
    }
    match level {
        1 => adaptive(0x0284C7, 0x38BDF8),
        2 => adaptive(0xD97706, 0xFBBF24),
        3 => adaptive(0xCA8A04, 0xFACC15),
        4 => adaptive(0x059669, 0x34D399),
        _ => adaptive(0x0F766E, 0x2DD4BF),
    }
}

/// Returns `(background, border, foreground)` for an FSRS-5 grade button.
fn grade_button_palette(
    tone: PillTone,
    color_coding: bool,
) -> (AdaptiveColor, AdaptiveColor, AdaptiveColor) {
    if !color_coding {
        return (theme().background, theme().border, theme().foreground);
    }
    match tone {
        PillTone::Rose => (
            adaptive(0xFFF1F2, 0x4C0519),
            adaptive(0xFECDD3, 0xF43F5E),
            adaptive(0xBE123C, 0xFECDD3),
        ),
        PillTone::Amber => (
            adaptive(0xFFFBEB, 0x451A03),
            adaptive(0xFDE68A, 0xD97706),
            adaptive(0xB45309, 0xFCD34D),
        ),
        PillTone::Emerald => (
            adaptive(0xECFDF5, 0x064E3B),
            adaptive(0xA7F3D0, 0x10B981),
            adaptive(0x047857, 0xA7F3D0),
        ),
        PillTone::Sky => (
            adaptive(0xE0F2FE, 0x0C4A6E),
            adaptive(0xBAE6FD, 0x0284C7),
            adaptive(0x0369A1, 0x7DD3FC),
        ),
        _ => (theme().background, theme().border, theme().foreground),
    }
}

/// Returns `(background, border, foreground)` for a Matching Pairs board tile.
fn match_tile_palette(
    matched: bool,
    selected: bool,
    color_coding: bool,
) -> (AdaptiveColor, AdaptiveColor, AdaptiveColor) {
    if matched {
        return if color_coding {
            (
                adaptive(0xECFDF5, 0x064E3B),
                adaptive(0x10B981, 0x34D399),
                adaptive(0x047857, 0xA7F3D0),
            )
        } else {
            (theme().accent, theme().border, theme().muted_foreground)
        };
    }
    if selected {
        return if color_coding {
            (
                adaptive(0xEEF2FF, 0x312E81),
                adaptive(0x4338CA, 0x818CF8),
                adaptive(0x4338CA, 0xE0E7FF),
            )
        } else {
            (theme().accent, theme().primary, theme().accent_foreground)
        };
    }
    (theme().background, theme().border, theme().foreground)
}

/// Returns the user-visible label for 1-5 familiarity level `1..=5`.
const fn mastery_label(level: u8) -> &'static str {
    match level {
        1 => "1 New",
        2 => "2 Seen",
        3 => "3 Learning",
        4 => "4 Familiar",
        _ => "5 Known",
    }
}

/// Returns a short display label for an FSRS-5 [`Rating`].
const fn rating_label(rating: Rating) -> &'static str {
    match rating {
        Rating::Again => "Again",
        Rating::Hard => "Hard",
        Rating::Good => "Good",
        Rating::Easy => "Easy",
    }
}

/// Reads the explicit familiarity for `word` from `dict_bookmarks`, or infers it from FSRS state.
fn resolved_familiarity(state: StudyState, word: &VocabularyWord) -> u8 {
    let explicit = state
        .dict_bookmarks
        .with(|store| store.explicit_familiarity(&word.word));
    explicit.unwrap_or_else(|| inferred_familiarity(word))
}

/// Infers a default 1-5 mastery level from a word's FSRS-5 scheduling state.
fn inferred_familiarity(word: &VocabularyWord) -> u8 {
    if word.srs.learned || word.srs.scheduled_days >= 30 {
        5
    } else if word.srs.scheduled_days >= 14 {
        4
    } else if word.srs.reps >= 2 {
        3
    } else if word.srs.reps == 1 {
        2
    } else {
        1
    }
}

/// Maps an FSRS-5 review outcome to a synced 1-5 mastery level for live PDF highlights.
fn familiarity_from_review(rating: Rating, scheduled_days: u32, learned: bool) -> u8 {
    if learned || scheduled_days >= 30 {
        return 5;
    }
    match rating {
        Rating::Again => 1,
        Rating::Hard => 2,
        Rating::Good => {
            if scheduled_days >= 14 {
                4
            } else {
                3
            }
        }
        Rating::Easy => 4,
    }
}

/// Formats an FSRS-5 interval in days for display on grade buttons.
fn format_interval_days(days: u32) -> String {
    match days {
        0 | 1 => "1 day".to_owned(),
        2..=29 => format!("{days} days"),
        30..=364 => format!("{} mo", (days + 15) / 30),
        _ => format!("{:.1} yr", f64::from(days) / 365.0),
    }
}

/// Formats a card's next due timestamp relative to `now` without overflowing on extreme bounds.
fn format_due_relative(due: i64, now: i64) -> String {
    let diff = due.saturating_sub(now);
    let day_secs = u64::try_from(SECONDS_PER_DAY).unwrap_or(86_400);
    if diff <= 0 {
        let overdue_days = diff.unsigned_abs() / day_secs;
        if overdue_days >= 1 {
            format!("Overdue {overdue_days}d")
        } else {
            "Due now".to_owned()
        }
    } else {
        let days = diff
            .unsigned_abs()
            .saturating_add(day_secs.saturating_sub(1))
            / day_secs;
        if days <= 1 {
            "Tomorrow".to_owned()
        } else {
            format!("In {days} days")
        }
    }
}

/// Replaces case-insensitive whole-word occurrences of `word` in `sentence` with `[ ________ ]`,
/// matching on Unicode character boundaries so case-length changes (e.g. `'İ'`) never shift offsets.
fn mask_word_in_sentence(sentence: &str, word: &str) -> String {
    let target = word.trim();
    if target.is_empty() {
        return sentence.to_owned();
    }
    let target_folded: Vec<char> = target.chars().flat_map(char::to_lowercase).collect();
    if target_folded.is_empty() {
        return sentence.to_owned();
    }

    let chars: Vec<(usize, usize, char)> = sentence
        .char_indices()
        .map(|(start, ch)| (start, start + ch.len_utf8(), ch))
        .collect();
    let mut folded: Vec<(char, usize)> = Vec::with_capacity(chars.len());
    for (orig_idx, &(_, _, ch)) in chars.iter().enumerate() {
        for lower_ch in ch.to_lowercase() {
            folded.push((lower_ch, orig_idx));
        }
    }

    let t_len = target_folded.len();
    if folded.len() < t_len {
        return sentence.to_owned();
    }

    let mut out = String::with_capacity(sentence.len() + 16);
    let mut copied_until_byte = 0_usize;
    let mut fi = 0_usize;

    while fi + t_len <= folded.len() {
        let matches = folded[fi..fi + t_len]
            .iter()
            .zip(target_folded.iter())
            .all(|((fc, _), tc)| fc == tc);

        if matches {
            let start_orig = folded[fi].1;
            let end_orig = folded[fi + t_len - 1].1;
            let starts_on_char = fi == 0 || folded[fi - 1].1 != start_orig;
            let ends_on_char = fi + t_len == folded.len() || folded[fi + t_len].1 != end_orig;

            let prev_is_word = start_orig
                .checked_sub(1)
                .and_then(|idx| chars.get(idx))
                .is_some_and(|&(_, _, ch)| ch.is_alphanumeric() || ch == '_');
            let next_is_word = chars
                .get(end_orig + 1)
                .is_some_and(|&(_, _, ch)| ch.is_alphanumeric() || ch == '_');

            if starts_on_char && ends_on_char && !prev_is_word && !next_is_word {
                let match_start_byte = chars[start_orig].0;
                let match_end_byte = chars[end_orig].1;
                if let Some(before) = sentence.get(copied_until_byte..match_start_byte) {
                    out.push_str(before);
                    out.push_str("[ ________ ]");
                    copied_until_byte = match_end_byte;
                    fi += t_len;
                    continue;
                }
            }
        }
        fi += 1;
    }

    if let Some(tail) = sentence.get(copied_until_byte..) {
        out.push_str(tail);
    }
    out
}

/// Reads a vocabulary JSON/GZ import file up to `MAX_VOCAB_BYTES`, rejecting oversized files
/// before allocating unbounded memory.
fn read_bounded_vocab_file(path: &Path) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|err| format!("Could not read {}: {err}", path.display()))?;
    let mut bytes = Vec::new();
    let max_bytes = u64::try_from(MAX_VOCAB_BYTES).unwrap_or(64 * 1024 * 1024);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read {}: {err}", path.display()))?;
    if bytes.len() > MAX_VOCAB_BYTES {
        return Err(format!(
            "Import file {} exceeds the {} MiB safety limit.",
            path.display(),
            MAX_VOCAB_BYTES / (1024 * 1024),
        ));
    }
    Ok(bytes)
}

/// Truncates `text_in` to at most `max_chars` Unicode scalar values, appending `...` when clipped.
fn truncate_chars(text_in: &str, max_chars: usize) -> String {
    let clean = text_in.trim().replace('\n', " ");
    let count = clean.chars().count();
    if count <= max_chars || max_chars < 4 {
        return clean;
    }
    let prefix: String = clean.chars().take(max_chars - 3).collect();
    format!("{}...", prefix.trim_end())
}

/// Extracts the file name from a source PDF path for compact display, handling both Windows
/// (`\`) and POSIX (`/`) separators so imported cross-platform libraries display cleanly.
fn file_name_label(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && !s.ends_with(':'))
        .map_or_else(|| path.to_owned(), str::to_owned)
}

/// Resolves a deck id to its user-facing display name.
fn deck_display_name(decks: &[VocabularyDeck], deck_id: &str) -> String {
    decks
        .iter()
        .find(|d| d.id == deck_id)
        .map(|d| d.name.clone())
        .or_else(|| {
            BUILTIN_DECKS
                .iter()
                .find(|d| d.id == deck_id)
                .map(|d| d.name.to_owned())
        })
        .unwrap_or_else(|| deck_id.to_owned())
}

/// Converts a [`VocabularyWord`] into an Anki-exportable [`Flashcard`].
fn vocab_word_to_flashcard(word: &VocabularyWord, now: i64) -> Flashcard {
    let mut back_parts = Vec::new();
    if !word.rich.part_of_speech.is_empty() {
        back_parts.push(format!(
            "({}) {}",
            word.rich.part_of_speech, word.definition
        ));
    } else {
        back_parts.push(word.definition.clone());
    }
    if !word.rich.mnemonic.is_empty() {
        back_parts.push(format!("Mnemonic: {}", word.rich.mnemonic));
    }
    if !word.rich.example.is_empty() {
        back_parts.push(format!("Example: {}", word.rich.example));
    }
    let source = (!word.source_path.is_empty()).then(|| SourceAnchor {
        path: PathBuf::from(&word.source_path),
        page: word.page.saturating_sub(1),
        quote: None,
        rect: None,
        annot_id: None,
    });
    let mut tags = word.deck_ids.clone();
    if word.rich.deck_overlap >= 3 {
        tags.push("high-yield".to_owned());
    }
    Flashcard {
        id: word.id.clone(),
        deck_id: if word.deck_id.is_empty() {
            "vocabulary".to_owned()
        } else {
            word.deck_id.clone()
        },
        kind: CardKind::Basic,
        front: word.word.clone(),
        back: back_parts.join("\n\n"),
        source,
        tags,
        media: Vec::new(),
        created: word.added_time,
        modified: word.srs.last_review.unwrap_or(now),
    }
}

/// Current UTC Unix timestamp in seconds.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_features::study::srs::CardState;
    use ecclesia_features::vocabulary::VocabRichMeta;

    #[test]
    fn familiarity_and_interval_helpers_cover_all_ranges() {
        assert_eq!(familiarity_from_review(Rating::Again, 1, false), 1);
        assert_eq!(familiarity_from_review(Rating::Hard, 2, false), 2);
        assert_eq!(familiarity_from_review(Rating::Good, 6, false), 3);
        assert_eq!(familiarity_from_review(Rating::Good, 14, false), 4);
        assert_eq!(familiarity_from_review(Rating::Easy, 8, false), 4);
        assert_eq!(familiarity_from_review(Rating::Good, 30, false), 5);
        assert_eq!(familiarity_from_review(Rating::Hard, 2, true), 5);

        assert_eq!(format_interval_days(0), "1 day");
        assert_eq!(format_interval_days(1), "1 day");
        assert_eq!(format_interval_days(6), "6 days");
        assert_eq!(format_interval_days(60), "2 mo");
        assert_eq!(format_interval_days(365), "1.0 yr");
    }

    #[test]
    fn relative_due_and_masking_behave_cleanly() {
        let now = 1_700_000_000;
        assert_eq!(format_due_relative(now, now), "Due now");
        assert_eq!(
            format_due_relative(now - 2 * SECONDS_PER_DAY, now),
            "Overdue 2d"
        );
        assert_eq!(format_due_relative(now + SECONDS_PER_DAY, now), "Tomorrow");
        assert_eq!(
            format_due_relative(now + 5 * SECONDS_PER_DAY, now),
            "In 5 days"
        );
        assert!(format_due_relative(i64::MIN, 0).starts_with("Overdue "));
        assert!(format_due_relative(i64::MAX, 0).starts_with("In "));

        let masked = mask_word_in_sentence(
            "An Aberrant eigenvalue appeared near the aberrant point.",
            "aberrant",
        );
        assert_eq!(
            masked,
            "An [ ________ ] eigenvalue appeared near the [ ________ ] point."
        );
        assert_eq!(
            mask_word_in_sentence("He started the art show and admired Art!", "art"),
            "He started the [ ________ ] show and admired [ ________ ]!",
        );
        assert_eq!(
            mask_word_in_sentence("İstanbul exhibits an Aberrant pattern.", "aberrant"),
            "İstanbul exhibits an [ ________ ] pattern.",
        );
        assert_eq!(truncate_chars("short", 10), "short");
        assert_eq!(truncate_chars("abcdefghijkl", 8), "abcde...");
        assert_eq!(
            file_name_label(r"C:\docs\Linear_Stability.pdf"),
            "Linear_Stability.pdf"
        );
        assert_eq!(
            file_name_label("/home/reader/Linear_Stability.pdf"),
            "Linear_Stability.pdf"
        );
    }

    #[test]
    fn vocab_word_converts_to_anki_flashcard_with_rich_back() {
        let word = VocabularyWord {
            id: "w-1".to_owned(),
            word: "aberrant".to_owned(),
            definition: "Departing from an accepted standard.".to_owned(),
            dictionary_id: "study-decks".to_owned(),
            context: "An aberrant mode.".to_owned(),
            source_path: r"C:\reading\paper.pdf".to_owned(),
            page: 4,
            deck_id: "b333".to_owned(),
            deck_ids: vec!["b333".to_owned(), "ws1".to_owned()],
            srs: CardState::new_at(1_000),
            added_time: 1_000,
            legacy_box: 0,
            legacy_ease: 2.5,
            rich: VocabRichMeta {
                part_of_speech: "adjective".to_owned(),
                mnemonic: "Ab (away) + errant (wandering).".to_owned(),
                example: "An aberrant result.".to_owned(),
                deck_overlap: 6,
                ..VocabRichMeta::default()
            },
        };
        let card = vocab_word_to_flashcard(&word, 2_000);
        assert_eq!(card.front, "aberrant");
        assert!(
            card.back
                .contains("(adjective) Departing from an accepted standard.")
        );
        assert!(
            card.back
                .contains("Mnemonic: Ab (away) + errant (wandering).")
        );
        assert!(card.back.contains("Example: An aberrant result."));
        assert!(card.tags.contains(&"high-yield".to_owned()));
        assert_eq!(card.source.as_ref().map(|s| s.page), Some(3));
    }
}
