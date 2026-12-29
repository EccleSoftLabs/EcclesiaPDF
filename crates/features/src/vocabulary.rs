//! Vocabulary library and practice activities built on FSRS-5 (`crate::study::srs`).
//!
//! Supports the 11 built-in academic study decks, all seven practice activities (flashcards, meaning choice, word choice,
//! spelling, word scramble, matching pairs, active upgrade), `.vocab.json.gz` rich pack installation,
//! undoable word removal, deterministic word of the day, SQLite persistence via `ecclesia_store::study`, and lossless
//! portable JSON vocabulary import/export keeping every word and its exact due dates.

pub mod study_decks;

use std::collections::HashSet;
use std::fmt;
use std::io::Read;
use std::path::Path;

use ecclesia_core::anchor;
use ecclesia_store::study::{self, CardRecord, DeckRecord};
use flate2::read::GzDecoder;
use rusqlite::{Connection, Transaction};
use serde_json::{Value, json};

use crate::study::srs::{
    CardPhase, CardState, EnhancedScheduling, FsrsScheduler, Rating, ReviewOutcome,
    SECONDS_PER_DAY, migrate_enhanced_state,
};

/// Maximum saved vocabulary words.
pub const MAX_VOCAB_WORDS: usize = 20_000;

/// Maximum vocabulary decks.
pub const MAX_VOCAB_DECKS: usize = 200;

/// Maximum JSON import payload size (64 MiB).
pub const MAX_VOCAB_BYTES: usize = 64 * 1024 * 1024;

/// Maximum undoable removals kept in memory.
const MAX_REMOVED_UNDO: usize = 20;

/// Metadata for one of the 11 built-in vocabulary study decks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinDeckInfo {
    /// Stable deck id (e.g. `"ws1"`).
    pub id: &'static str,
    /// Display name (e.g. `"Academic Foundations I"`).
    pub name: &'static str,
    /// Short description.
    pub description: &'static str,
}

/// The 11 built-in academic vocabulary study decks.
pub const BUILTIN_DECKS: [BuiltinDeckInfo; 11] = [
    BuiltinDeckInfo {
        id: "ws1",
        name: "Academic Foundations I",
        description: "Core high-utility vocabulary, Volume 1.",
    },
    BuiltinDeckInfo {
        id: "ws2",
        name: "Academic Foundations II",
        description: "Advanced academic vocabulary, Volume 2.",
    },
    BuiltinDeckInfo {
        id: "b333",
        name: "High-Frequency 333",
        description: "333 essential high-frequency graduate vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "b800",
        name: "Graduate Core 800",
        description: "800 core graduate exam vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "b1100",
        name: "Essential Lexicon 1100",
        description: "1100 foundational vocabulary words for academic reading.",
    },
    BuiltinDeckInfo {
        id: "mg1000",
        name: "Scholarly 1000",
        description: "1000 curated graduate-level academic words.",
    },
    BuiltinDeckInfo {
        id: "k900",
        name: "Analytical 900",
        description: "900 verbal reasoning vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "p700",
        name: "Precision 700",
        description: "700 frequently tested academic vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "sn1000",
        name: "Literature & Essay 1000",
        description: "1000 classic reading and essay vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "mp1000",
        name: "Advanced Graduate 1000",
        description: "1000 advanced graduate reading vocabulary words.",
    },
    BuiltinDeckInfo {
        id: "gm1100",
        name: "Mastery 1100",
        description: "1100 structured spaced-repetition study words.",
    },
];

/// The seven vocabulary practice activities including active lexical upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VocabActivity {
    /// Prompt = word, answer = definition.
    Flashcards,
    /// Prompt = word, pick the matching definition from 2-4 choices.
    MeaningChoice,
    /// Prompt = definition, pick the matching word from 2-4 choices.
    WordChoice,
    /// Prompt = definition, type the exact word.
    Spelling,
    /// Prompt = scrambled letters + definition, type the unscrambled word.
    WordScramble,
    /// Match a set of words with their definitions.
    MatchPairs,
    /// Prompt = everyday word + sharper definition, pick the vocabulary upgrade from 2-4 choices.
    ActiveUpgrade,
}

/// One everyday-word upgrade trigger from the lexical precision model.
#[derive(Debug, Clone, PartialEq)]
pub struct WordUpgradeTrigger {
    /// Everyday word that this vocabulary word upgrades (e.g. "abnormal" -> "aberrant").
    pub everyday: String,
    /// Lexical precision gap score (e.g. 1.12).
    pub gap: f32,
}

/// Rich linguistic and study metadata imported from `.vocab.json.gz` study deck packs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VocabRichMeta {
    /// Part(s) of speech (e.g. `"adjective, noun"`).
    pub part_of_speech: String,
    /// US IPA pronunciation transcription.
    pub ipa_us: String,
    /// UK IPA pronunciation transcription.
    pub ipa_uk: String,
    /// Phonetic respelling (e.g. `"uh-BER-uhnt"`).
    pub respelling: String,
    /// Syllable hyphenation (e.g. `"ab·er·rant"`).
    pub hyphenation: String,
    /// Memory hook / mnemonic.
    pub mnemonic: String,
    /// Word origin and etymology summary.
    pub etymology: String,
    /// Primary example sentence or literary quotation.
    pub example: String,
    /// Synonyms associated with the word.
    pub synonyms: Vec<String>,
    /// Antonyms associated with the word.
    pub antonyms: Vec<String>,
    /// Derived word-family entries.
    pub word_family: Vec<String>,
    /// Everyday-word lexical upgrade triggers.
    pub triggers: Vec<WordUpgradeTrigger>,
    /// Number of built-in study decks containing this word (high-yield indicator).
    pub deck_overlap: u8,
}

impl VocabRichMeta {
    /// Returns `true` when all rich metadata fields are empty/zero.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.part_of_speech.is_empty()
            && self.ipa_us.is_empty()
            && self.ipa_uk.is_empty()
            && self.respelling.is_empty()
            && self.hyphenation.is_empty()
            && self.mnemonic.is_empty()
            && self.etymology.is_empty()
            && self.example.is_empty()
            && self.synonyms.is_empty()
            && self.antonyms.is_empty()
            && self.word_family.is_empty()
            && self.triggers.is_empty()
            && self.deck_overlap == 0
    }
}

/// Per-deck mastery counts for the Decks Hub progress bars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeckProgress {
    /// Total saved words belonging to the deck.
    pub total: usize,
    /// Words marked learned or graduated to mastery.
    pub mastered: usize,
    /// Words reviewed at least once (or in active learning/review) and not yet mastered.
    pub learning: usize,
    /// Words never reviewed yet (`CardPhase::New` with zero reviews and not learned).
    pub new_count: usize,
    /// Defined words currently due at or before `now`.
    pub due: usize,
}

/// Due-queue query window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueWindow {
    /// Only words due at or before `now`.
    DueNow,
    /// Include words due within the next 24 hours ("study ahead").
    StudyAhead,
}

/// Import merge policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// Merge imported words and decks into the existing library, keeping the most recently reviewed schedule.
    Merge,
    /// Replace all existing words and non-builtin decks with the imported file.
    Replace,
}

/// Filter for [`VocabularyLibrary::search`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearnedFilter {
    /// Include both learned and unlearned words.
    All,
    /// Include only words marked learned.
    LearnedOnly,
}

/// Errors produced by vocabulary operations and JSON import/export.
#[derive(Debug)]
#[non_exhaustive]
pub enum VocabError {
    /// Invalid word, duplicate id, size limit exceeded or unsupported JSON schema.
    Invalid(String),
    /// Gzip decompression or I/O error.
    Io(std::io::Error),
    /// SQLite store error.
    Store(ecclesia_store::Error),
}

impl fmt::Display for VocabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "vocabulary error: {msg}"),
            Self::Io(e) => write!(f, "vocabulary i/o error: {e}"),
            Self::Store(e) => write!(f, "vocabulary store error: {e}"),
        }
    }
}

impl std::error::Error for VocabError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(_) => None,
            Self::Io(e) => Some(e),
            Self::Store(e) => Some(e),
        }
    }
}

impl From<std::io::Error> for VocabError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ecclesia_store::Error> for VocabError {
    fn from(e: ecclesia_store::Error) -> Self {
        Self::Store(e)
    }
}

/// One saved vocabulary word scheduled with FSRS-5 (plan S.7).
#[derive(Debug, Clone, PartialEq)]
pub struct VocabularyWord {
    /// Stable UUID.
    pub id: String,
    /// Headword as saved.
    pub word: String,
    /// Plain-text definition.
    pub definition: String,
    /// Originating dictionary pack id.
    pub dictionary_id: String,
    /// Context sentence captured while reading.
    pub context: String,
    /// Source document path.
    pub source_path: String,
    /// 1-based page number (`0` when unknown).
    pub page: usize,
    /// Primary deck id (first membership).
    pub deck_id: String,
    /// Every deck id this word belongs to.
    pub deck_ids: Vec<String>,
    /// FSRS-5 scheduling state (authoritative scheduler).
    pub srs: CardState,
    /// Timestamp when the word was added (UTC seconds since 1970).
    pub added_time: i64,
    /// Preserved legacy Enhanced Leitner box (`0..=4`) for export compatibility.
    pub legacy_box: u32,
    /// Preserved legacy Enhanced SM-2 ease (`1.3..=10.0`) for export compatibility.
    pub legacy_ease: f64,
    /// Rich linguistic and study metadata (IPA, mnemonic, etymology, triggers, etc.).
    pub rich: VocabRichMeta,
}

impl VocabularyWord {
    /// Whether this word belongs to `deck_id` (an empty `deck_id` matches every word).
    #[must_use]
    pub fn in_deck(&self, deck_id: &str) -> bool {
        deck_id.is_empty() || self.deck_id == deck_id || self.deck_ids.iter().any(|d| d == deck_id)
    }

    fn attach_deck(&mut self, deck: &str) {
        if deck.is_empty() {
            return;
        }
        if self.deck_id.is_empty() {
            self.deck_id = deck.to_owned();
        }
        if !self.deck_ids.iter().any(|d| d == deck) {
            self.deck_ids.push(deck.to_owned());
        }
    }
}

/// A vocabulary study deck (built-in or user-created).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabularyDeck {
    /// Stable deck id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Source URL or note.
    pub source: String,
    /// Licence attribution.
    pub license: String,
    /// Total words accounted for on installation.
    pub installed_total: u32,
    /// Words from a source pack that lacked definitions at install time.
    pub missing_definitions: Vec<String>,
    /// Whether this is one of the 11 built-in decks.
    pub builtin: bool,
}

/// Parameters for adding a word to the vocabulary library.
#[derive(Debug, Clone, Default)]
pub struct NewVocabularyWord<'a> {
    /// Word text.
    pub word: &'a str,
    /// Definition text.
    pub definition: &'a str,
    /// Originating dictionary id.
    pub dictionary_id: &'a str,
    /// Reading context sentence.
    pub context: &'a str,
    /// Source document path.
    pub source_path: &'a str,
    /// 1-based page number (`0` if none).
    pub page: usize,
    /// Optional deck id.
    pub deck_id: &'a str,
}

/// One generated practice prompt (plan S.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabularyQuestion {
    /// Target word id.
    pub word_id: String,
    /// Prompt text shown to the learner.
    pub prompt: String,
    /// Expected answer.
    pub answer: String,
    /// Multiple-choice options (populated for `MeaningChoice`, `WordChoice`, `MatchPairs`, `ActiveUpgrade`).
    pub choices: Vec<String>,
    /// Index of the correct option in `choices` (`None` for free-response activities).
    pub correct_index: Option<usize>,
    /// Activity kind.
    pub activity: VocabActivity,
}

/// One pair in a [`VocabActivity::MatchPairs`] board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchPair {
    /// Word id.
    pub word_id: String,
    /// Headword.
    pub word: String,
    /// Definition.
    pub definition: String,
}

/// Generated matching-pairs exercise board (plan S.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchPairsBoard {
    /// Pairs in display order on the word column.
    pub pairs: Vec<MatchPair>,
    /// Shuffled indices into `pairs` for the definition column.
    pub shuffled_definition_order: Vec<usize>,
}

#[derive(Debug, Clone)]
struct RemovedEntry {
    word: VocabularyWord,
    index: usize,
}

/// Whether a [`VocabularyLibrary`] was loaded cleanly from SQLite, constructed unloaded in memory,
/// or hit a load error and must never overwrite persisted rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StoreSyncState {
    /// Constructed in memory without loading from SQLite: saving upserts live items and deletes
    /// only explicitly removed ids so pre-existing SQLite cards are never silently wiped.
    #[default]
    Unloaded,
    /// Loaded cleanly from SQLite: saving may reconcile omitted words and decks authoritatively.
    Loaded,
    /// Loading from SQLite failed: saving is refused so corrupt or unreadable stores are never
    /// overwritten with an empty library.
    LoadFailed,
}

/// In-memory vocabulary library backed by FSRS-5 and convertible to/from SQLite and Enhanced JSON (plan S.7).
#[derive(Debug, Clone)]
pub struct VocabularyLibrary {
    words: Vec<VocabularyWord>,
    decks: Vec<VocabularyDeck>,
    removed: Vec<RemovedEntry>,
    scheduler: FsrsScheduler,
    rng_state: u32,
    revision: u64,
    daily_day: Option<i64>,
    daily_revision: u64,
    daily_word_id: Option<String>,
    store_sync: StoreSyncState,
    deleted_word_ids: HashSet<String>,
    deleted_deck_ids: HashSet<String>,
}

impl Default for VocabularyLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl VocabularyLibrary {
    /// Creates a new vocabulary library pre-populated with Enhanced's 11 built-in study decks.
    #[must_use]
    pub fn new() -> Self {
        let mut lib = Self {
            words: Vec::new(),
            decks: Vec::new(),
            removed: Vec::new(),
            scheduler: FsrsScheduler::new(),
            rng_state: 0x006b_8421,
            revision: 0,
            daily_day: None,
            daily_revision: 0,
            daily_word_id: None,
            store_sync: StoreSyncState::Unloaded,
            deleted_word_ids: HashSet::new(),
            deleted_deck_ids: HashSet::new(),
        };
        lib.ensure_builtin_decks();
        lib
    }

    /// Marks this library as having failed to load from persistent storage so subsequent calls to
    /// [`Self::save_to_store`] refuse to overwrite or delete existing cards.
    pub fn mark_load_failed(&mut self) {
        self.store_sync = StoreSyncState::LoadFailed;
    }

    /// Whether loading from persistent storage failed and saves are currently guarded.
    #[must_use]
    pub fn is_load_failed(&self) -> bool {
        self.store_sync == StoreSyncState::LoadFailed
    }

    /// Sets the deterministic PRNG seed used by choice/scramble activities (handy for reproducible tests).
    pub fn set_rng_seed(&mut self, seed: u32) {
        self.rng_state = if seed == 0 { 0x006b_8421 } else { seed };
    }

    /// All saved vocabulary words.
    #[must_use]
    pub fn words(&self) -> &[VocabularyWord] {
        &self.words
    }

    /// All decks (built-in and user-created).
    #[must_use]
    pub fn decks(&self) -> &[VocabularyDeck] {
        &self.decks
    }

    /// Looks up a word by id.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&VocabularyWord> {
        self.words.iter().find(|w| w.id == id)
    }

    /// Adds a word (or merges into an existing case-insensitive match with the same `dictionary_id`) and returns its id.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if the word is blank/over-length or the 20,000-word cap is reached.
    pub fn add(&mut self, input: NewVocabularyWord<'_>, now: i64) -> Result<String, VocabError> {
        let word = clean_word(input.word)
            .ok_or_else(|| VocabError::Invalid("word is empty or invalid".to_owned()))?;
        if input.definition.len() > 16_000
            || input.context.len() > 8_192
            || input.source_path.len() > 2_048
            || input.dictionary_id.len() > 256
            || input.deck_id.len() > 128
        {
            return Err(VocabError::Invalid(
                "word metadata exceeds allowed limits".to_owned(),
            ));
        }

        if let Some(existing) = self
            .words
            .iter_mut()
            .find(|w| same_word(&w.word, &word) && w.dictionary_id == input.dictionary_id)
        {
            if !input.definition.is_empty() {
                existing.definition = input.definition.to_owned();
            }
            if !input.context.is_empty() {
                existing.context = input.context.to_owned();
            }
            if !input.source_path.is_empty() {
                existing.source_path = input.source_path.to_owned();
                existing.page = input.page;
            }
            existing.attach_deck(input.deck_id);
            let id = existing.id.clone();
            self.bump_revision();
            return Ok(id);
        }

        if self.words.len() >= MAX_VOCAB_WORDS {
            return Err(VocabError::Invalid(
                "vocabulary limit is 20,000 saved words".to_owned(),
            ));
        }

        let id = anchor::new_id();
        let mut entry = VocabularyWord {
            id: id.clone(),
            word,
            definition: input.definition.to_owned(),
            dictionary_id: input.dictionary_id.to_owned(),
            context: input.context.to_owned(),
            source_path: input.source_path.to_owned(),
            page: input.page,
            deck_id: String::new(),
            deck_ids: Vec::new(),
            srs: CardState::new_at(now),
            added_time: now,
            legacy_box: 0,
            legacy_ease: 2.5,
            rich: VocabRichMeta::default(),
        };
        entry.attach_deck(input.deck_id);
        self.deleted_word_ids.remove(&id);
        self.words.push(entry);
        self.bump_revision();
        Ok(id)
    }

    /// Removes a word by id and pushes it onto the undo stack (depth 20). Returns `true` if removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(index) = self.words.iter().position(|w| w.id == id) else {
            return false;
        };
        let word = self.words.remove(index);
        self.deleted_word_ids.insert(word.id.clone());
        if self.removed.len() == MAX_REMOVED_UNDO {
            self.removed.remove(0);
        }
        self.removed.push(RemovedEntry { word, index });
        self.bump_revision();
        true
    }

    /// Whether an undoable removal is available.
    #[must_use]
    pub fn can_undo_remove(&self) -> bool {
        !self.removed.is_empty()
    }

    /// Restores the most recently removed word at its original index.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if nothing can be undone, the word/id was re-added, or the library is full.
    pub fn undo_remove(&mut self) -> Result<String, VocabError> {
        let Some(last) = self.removed.last() else {
            return Err(VocabError::Invalid("nothing to undo".to_owned()));
        };
        if self.words.iter().any(|w| {
            w.id == last.word.id
                || (same_word(&w.word, &last.word.word)
                    && w.dictionary_id == last.word.dictionary_id)
        }) {
            return Err(VocabError::Invalid(
                "cannot undo removal because the word was added again".to_owned(),
            ));
        }
        if self.words.len() >= MAX_VOCAB_WORDS {
            return Err(VocabError::Invalid(
                "cannot undo removal at the 20,000 saved words limit".to_owned(),
            ));
        }
        let Some(entry) = self.removed.pop() else {
            return Err(VocabError::Invalid("nothing to undo".to_owned()));
        };
        let id = entry.word.id.clone();
        self.deleted_word_ids.remove(&id);
        let idx = entry.index.min(self.words.len());
        self.words.insert(idx, entry.word);
        self.bump_revision();
        Ok(id)
    }

    /// Marks a word learned (30-day stability/interval, box 4) or resets it to due immediately.
    pub fn set_learned(&mut self, id: &str, learned: bool, now: i64) -> bool {
        let Some(word) = self.words.iter_mut().find(|w| w.id == id) else {
            return false;
        };
        word.srs.learned = learned;
        if learned {
            word.srs.phase = CardPhase::Review;
            word.srs.stability = word.srs.stability.max(30.0);
            if word.srs.difficulty <= 0.0 {
                word.srs.difficulty = 5.0;
            }
            word.srs.scheduled_days = 30;
            word.srs.due = now.saturating_add(30 * SECONDS_PER_DAY);
            word.legacy_box = 4;
        } else {
            word.srs.phase = CardPhase::New;
            word.srs.scheduled_days = 0;
            word.srs.due = now;
            word.legacy_box = 0;
        }
        self.bump_revision();
        true
    }

    /// Reviews a vocabulary word using the unified FSRS-5 scheduler (plan S.4, S.7) and returns its [`ReviewOutcome`].
    pub fn review(
        &mut self,
        id: &str,
        rating: Rating,
        now: i64,
        duration_ms: u64,
    ) -> Option<ReviewOutcome> {
        let word = self.words.iter_mut().find(|w| w.id == id)?;
        let outcome = self
            .scheduler
            .review(&word.id, word.srs, rating, now, duration_ms);
        word.srs = outcome.state;
        word.legacy_box = match word.srs.scheduled_days {
            0..=2 => 0,
            3..=6 => 1,
            7..=13 => 2,
            14..=29 => 3,
            _ => 4,
        };
        self.bump_revision();
        Some(outcome)
    }

    /// Searches words by substring (case-insensitive across word, definition, context), deck and learned filter.
    #[must_use]
    pub fn search(
        &self,
        query: &str,
        deck_id: &str,
        learned: LearnedFilter,
    ) -> Vec<&VocabularyWord> {
        let q = query.trim().to_lowercase();
        self.words
            .iter()
            .filter(|w| {
                if !w.in_deck(deck_id) {
                    return false;
                }
                if learned == LearnedFilter::LearnedOnly && !w.srs.learned {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                w.word.to_lowercase().contains(&q)
                    || w.definition.to_lowercase().contains(&q)
                    || w.context.to_lowercase().contains(&q)
            })
            .collect()
    }

    /// Returns words due within `window` for `deck_id` (empty = all decks), sorted by `(due, word)`.
    #[must_use]
    pub fn due_words(&self, deck_id: &str, now: i64, window: DueWindow) -> Vec<&VocabularyWord> {
        let cutoff = match window {
            DueWindow::DueNow => now,
            DueWindow::StudyAhead => now.saturating_add(SECONDS_PER_DAY),
        };
        let mut out: Vec<&VocabularyWord> = self
            .words
            .iter()
            .filter(|w| w.in_deck(deck_id) && w.srs.due <= cutoff && !w.definition.is_empty())
            .collect();
        out.sort_by(|a, b| {
            a.srs
                .due
                .cmp(&b.srs.due)
                .then_with(|| a.word.to_lowercase().cmp(&b.word.to_lowercase()))
        });
        out
    }

    /// Counts words currently due for `deck_id`.
    #[must_use]
    pub fn due_count(&self, deck_id: &str, now: i64) -> usize {
        self.words
            .iter()
            .filter(|w| w.in_deck(deck_id) && w.srs.due <= now && !w.definition.is_empty())
            .count()
    }

    /// Computes per-deck mastery and due counts for `deck_id` (empty = all decks) at `now`.
    #[must_use]
    pub fn deck_stats(&self, deck_id: &str, now: i64) -> DeckProgress {
        let mut stats = DeckProgress::default();
        for w in self.words.iter().filter(|w| w.in_deck(deck_id)) {
            stats.total += 1;
            if w.srs.learned {
                stats.mastered += 1;
            } else if w.srs.phase == CardPhase::New && w.srs.reps == 0 {
                stats.new_count += 1;
            } else {
                stats.learning += 1;
            }
            if w.srs.due <= now && !w.definition.is_empty() {
                stats.due += 1;
            }
        }
        stats
    }

    /// Installs words from a `.vocab.json.gz` study deck pack in `dir` according to `mode`.
    ///
    /// Existing words in the library are attached to `deck_id` and enriched with any missing rich
    /// metadata; new words are created due immediately at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if `deck_id` is invalid, the pack JSON is malformed, or
    /// adding words exceeds `MAX_VOCAB_WORDS` / `MAX_VOCAB_DECKS`; returns [`VocabError::Io`] if
    /// the pack file cannot be read.
    pub fn install_study_deck(
        &mut self,
        dir: &Path,
        deck_id: &str,
        mode: study_decks::InstallBatchMode,
        now: i64,
    ) -> Result<study_decks::InstallDeckReport, VocabError> {
        let entries = study_decks::load_study_deck_pack(dir, deck_id)?;
        let total_in_deck = entries.len();

        let selected_indices: Vec<usize> = match mode {
            study_decks::InstallBatchMode::All => (0..entries.len()).collect(),
            study_decks::InstallBatchMode::TopHighYield(limit) => {
                study_decks::high_yield_order(&entries)
                    .into_iter()
                    .take(limit)
                    .collect()
            }
            study_decks::InstallBatchMode::NextBatch(limit) => {
                study_decks::high_yield_order(&entries)
                    .into_iter()
                    .filter(|&idx| {
                        let candidate = &entries[idx].word;
                        !self
                            .words
                            .iter()
                            .any(|w| same_word(&w.word, candidate) && w.in_deck(deck_id))
                    })
                    .take(limit)
                    .collect()
            }
        };

        let missing_builtins = BUILTIN_DECKS
            .iter()
            .filter(|b| !self.decks.iter().any(|d| d.id == b.id))
            .count();
        let needs_custom_deck = !self.decks.iter().any(|d| d.id == deck_id)
            && !BUILTIN_DECKS.iter().any(|b| b.id == deck_id);
        if needs_custom_deck && self.decks.len() + missing_builtins >= MAX_VOCAB_DECKS {
            return Err(VocabError::Invalid("deck limit reached".to_owned()));
        }

        let new_count = {
            let existing_words: HashSet<String> =
                self.words.iter().map(|w| w.word.to_lowercase()).collect();
            let mut new_words: HashSet<String> = HashSet::new();
            for &idx in &selected_indices {
                let key = entries[idx].word.to_lowercase();
                if !existing_words.contains(&key) {
                    new_words.insert(key);
                }
            }
            new_words.len()
        };
        if self.words.len() + new_count > MAX_VOCAB_WORDS {
            return Err(VocabError::Invalid(
                "vocabulary limit is 20,000 saved words".to_owned(),
            ));
        }

        self.ensure_builtin_decks();
        if !self.decks.iter().any(|d| d.id == deck_id) {
            self.decks.push(VocabularyDeck {
                id: deck_id.to_owned(),
                name: deck_id.to_owned(),
                description: String::new(),
                source: "Built-in offline study deck pack".to_owned(),
                license: "Word lists: MIT; Meanings: Wiktionary CC BY-SA 3.0; WordNet license."
                    .to_owned(),
                installed_total: 0,
                missing_definitions: Vec::new(),
                builtin: false,
            });
        }

        let mut added = 0_usize;
        let mut updated = 0_usize;

        for idx in selected_indices {
            let entry = &entries[idx];
            let existing_pos = self
                .words
                .iter()
                .position(|w| same_word(&w.word, &entry.word) && w.dictionary_id == "study-decks")
                .or_else(|| {
                    self.words
                        .iter()
                        .position(|w| same_word(&w.word, &entry.word))
                });

            if let Some(pos) = existing_pos {
                let existing = &mut self.words[pos];
                existing.attach_deck(deck_id);
                if existing.definition.is_empty() && !entry.definition.is_empty() {
                    existing.definition.clone_from(&entry.definition);
                }
                merge_rich_meta(&mut existing.rich, &entry.rich);
                updated += 1;
            } else {
                let mut word = VocabularyWord {
                    id: anchor::new_id(),
                    word: entry.word.clone(),
                    definition: entry.definition.clone(),
                    dictionary_id: "study-decks".to_owned(),
                    context: String::new(),
                    source_path: String::new(),
                    page: 0,
                    deck_id: String::new(),
                    deck_ids: Vec::new(),
                    srs: CardState::new_at(now),
                    added_time: now,
                    legacy_box: 0,
                    legacy_ease: 2.5,
                    rich: entry.rich.clone(),
                };
                word.attach_deck(deck_id);
                self.words.push(word);
                added += 1;
            }
        }

        if let Some(deck) = self.decks.iter_mut().find(|d| d.id == deck_id) {
            deck.installed_total = u32::try_from(total_in_deck).unwrap_or(u32::MAX);
        }
        if added > 0 || updated > 0 {
            self.bump_revision();
        }

        Ok(study_decks::InstallDeckReport {
            added,
            updated,
            total_in_deck,
        })
    }

    /// Creates a new custom vocabulary deck.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if the name/description is empty/over-length or the 200-deck cap is reached.
    pub fn create_deck(&mut self, name: &str, description: &str) -> Result<String, VocabError> {
        if name.trim().is_empty() || name.len() > 256 || description.len() > 8_192 {
            return Err(VocabError::Invalid(
                "invalid deck name or description".to_owned(),
            ));
        }
        if self.decks.len() >= MAX_VOCAB_DECKS {
            return Err(VocabError::Invalid("deck limit reached".to_owned()));
        }
        let id = anchor::new_id();
        self.deleted_deck_ids.remove(&id);
        self.decks.push(VocabularyDeck {
            id: id.clone(),
            name: name.to_owned(),
            description: description.to_owned(),
            source: String::new(),
            license: String::new(),
            installed_total: 0,
            missing_definitions: Vec::new(),
            builtin: false,
        });
        self.bump_revision();
        Ok(id)
    }

    /// Removes a user-created deck (built-in decks cannot be removed) and strips it from all saved and undoable words.
    pub fn remove_deck(&mut self, id: &str) -> bool {
        let Some(pos) = self.decks.iter().position(|d| d.id == id && !d.builtin) else {
            return false;
        };
        self.decks.remove(pos);
        self.deleted_deck_ids.insert(id.to_owned());
        for word in &mut self.words {
            detach_deck(word, id);
        }
        for entry in &mut self.removed {
            detach_deck(&mut entry.word, id);
        }
        self.bump_revision();
        true
    }

    /// Deterministic Word of the Day, cached per UTC day and revision.
    #[must_use]
    pub fn word_of_day(&mut self, now: i64) -> Option<&VocabularyWord> {
        let day = now.div_euclid(SECONDS_PER_DAY);
        if self.daily_day != Some(day) || self.daily_revision != self.revision {
            self.daily_word_id = self.compute_word_of_day(day);
            self.daily_day = Some(day);
            self.daily_revision = self.revision;
        }
        let id = self.daily_word_id.as_deref()?;
        self.find(id)
    }

    /// Returns the saved library's deterministic Word of the Day, or falls back to a deterministic
    /// high-yield word from `b333.vocab.json.gz` in `dir` (or the default study-decks pack
    /// directory when `dir` is `None`) when the library is empty.
    #[must_use]
    pub fn word_of_day_or_study_deck(
        &self,
        dir: Option<&Path>,
        now: i64,
    ) -> Option<VocabularyWord> {
        let day = now.div_euclid(SECONDS_PER_DAY);
        if !self.words.is_empty() {
            let id = self.compute_word_of_day(day)?;
            return self.find(&id).cloned();
        }

        let pack_dir = match dir {
            Some(explicit) => explicit.to_path_buf(),
            None => study_decks::default_study_decks_dir()?,
        };
        let entries = study_decks::load_study_deck_pack(&pack_dir, "b333").ok()?;
        let defined: Vec<&study_decks::StudyWordEntry> = entries
            .iter()
            .filter(|e| !e.definition.is_empty())
            .collect();
        if defined.is_empty() {
            return None;
        }

        let mut pool: Vec<&study_decks::StudyWordEntry> = defined
            .iter()
            .copied()
            .filter(|e| e.rich.deck_overlap >= 4 && !e.rich.mnemonic.is_empty())
            .collect();
        if pool.is_empty() {
            pool = defined
                .iter()
                .copied()
                .filter(|e| e.rich.deck_overlap >= 2)
                .collect();
        }
        if pool.is_empty() {
            pool = defined;
        }

        pool.sort_by(|a, b| {
            daily_word_hash(&a.word)
                .cmp(&daily_word_hash(&b.word))
                .then_with(|| a.word.to_lowercase().cmp(&b.word.to_lowercase()))
        });
        let idx = usize::try_from(day.rem_euclid(pool.len() as i64)).unwrap_or(0);
        let entry = pool[idx];

        Some(VocabularyWord {
            id: format!("study-wotd-{}", entry.word.to_lowercase()),
            word: entry.word.clone(),
            definition: entry.definition.clone(),
            dictionary_id: "study-decks".to_owned(),
            context: String::new(),
            source_path: String::new(),
            page: 0,
            deck_id: "b333".to_owned(),
            deck_ids: vec!["b333".to_owned()],
            srs: CardState::new_at(now),
            added_time: now,
            legacy_box: 0,
            legacy_ease: 2.5,
            rich: entry.rich.clone(),
        })
    }

    fn compute_word_of_day(&self, day: i64) -> Option<String> {
        if self.words.is_empty() {
            return None;
        }
        let mut ordered: Vec<&VocabularyWord> = self.words.iter().collect();
        ordered.sort_by(|a, b| {
            daily_word_hash(&a.word)
                .cmp(&daily_word_hash(&b.word))
                .then_with(|| a.word.to_lowercase().cmp(&b.word.to_lowercase()))
        });
        let count = ordered.len();
        let start = usize::try_from(day.rem_euclid(count as i64)).unwrap_or(0);
        for offset in 0..count {
            let candidate = ordered[(start + offset) % count];
            if !candidate.srs.learned {
                return Some(candidate.id.clone());
            }
        }
        Some(ordered[start].id.clone())
    }

    /// Builds a practice question for `word_id` in any of the 7 activities (plan S.7 plus active upgrade).
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if the word is missing/undefined or fewer than two distinct words exist for
    /// choice activities.
    pub fn make_question(
        &mut self,
        word_id: &str,
        activity: VocabActivity,
    ) -> Result<VocabularyQuestion, VocabError> {
        let Some(target) = self.find(word_id).cloned() else {
            return Err(VocabError::Invalid("word not found".to_owned()));
        };
        if target.definition.is_empty() {
            return Err(VocabError::Invalid("word has no definition".to_owned()));
        }

        if activity == VocabActivity::ActiveUpgrade {
            let everyday_word = target
                .rich
                .triggers
                .iter()
                .map(|t| t.everyday.trim())
                .find(|s| !s.is_empty())
                .or_else(|| {
                    target
                        .rich
                        .synonyms
                        .iter()
                        .map(|s| s.trim())
                        .find(|s| !s.is_empty() && !same_word(s, &target.word))
                });
            let upgrade_prompt = match everyday_word {
                Some(everyday) => format!(
                    "Replace the everyday word \"{everyday}\" with the sharper vocabulary upgrade: {}",
                    target.definition
                ),
                None => format!(
                    "Choose the sharper vocabulary upgrade for: {}",
                    target.definition
                ),
            };
            let mut choices = vec![target.word.clone()];
            let total = self.words.len();
            if total > 0 {
                let start = (self.next_rand() as usize) % total;
                for offset in 0..total {
                    if choices.len() >= 4 {
                        break;
                    }
                    let alt = &self.words[(start + offset) % total];
                    let is_everyday = everyday_word.is_some_and(|ev| same_word(&alt.word, ev));
                    if !alt.word.is_empty()
                        && !is_everyday
                        && !choices.iter().any(|c| same_word(c, &alt.word))
                    {
                        choices.push(alt.word.clone());
                    }
                }
            }
            if choices.len() < 2 {
                return Err(VocabError::Invalid(
                    "save at least two different words to start a choice activity".to_owned(),
                ));
            }
            let dest = (self.next_rand() as usize) % choices.len();
            choices.swap(0, dest);
            return Ok(VocabularyQuestion {
                word_id: target.id,
                prompt: upgrade_prompt,
                answer: target.word,
                choices,
                correct_index: Some(dest),
                activity,
            });
        }

        let is_meaning_choice = activity == VocabActivity::MeaningChoice;
        let prompt = if matches!(
            activity,
            VocabActivity::Flashcards | VocabActivity::MeaningChoice
        ) {
            target.word.clone()
        } else {
            target.definition.clone()
        };
        let answer = if matches!(
            activity,
            VocabActivity::Flashcards | VocabActivity::MeaningChoice
        ) {
            target.definition.clone()
        } else {
            target.word.clone()
        };

        if activity == VocabActivity::WordScramble {
            let orig_chars: Vec<char> = target.word.chars().collect();
            if orig_chars.is_empty() {
                return Err(VocabError::Invalid("word is empty".to_owned()));
            }
            let mut letters = orig_chars.clone();
            for i in (1..letters.len()).rev() {
                let j = (self.next_rand() as usize) % (i + 1);
                letters.swap(i, j);
            }
            if letters == orig_chars && letters.len() > 1 {
                letters.rotate_left(1);
            }
            let scrambled: String = letters.into_iter().collect();
            return Ok(VocabularyQuestion {
                word_id: target.id,
                prompt: format!("{scrambled}\n\n{}", target.definition),
                answer: target.word,
                choices: Vec::new(),
                correct_index: None,
                activity,
            });
        }

        if matches!(
            activity,
            VocabActivity::MeaningChoice | VocabActivity::WordChoice | VocabActivity::MatchPairs
        ) {
            let mut choices = vec![answer.clone()];
            let total = self.words.len();
            if total > 0 {
                let start = (self.next_rand() as usize) % total;
                for offset in 0..total {
                    if choices.len() >= 4 {
                        break;
                    }
                    let alt = &self.words[(start + offset) % total];
                    let option = if is_meaning_choice {
                        &alt.definition
                    } else {
                        &alt.word
                    };
                    if !option.is_empty() && !choices.iter().any(|c| same_word(c, option)) {
                        choices.push(option.clone());
                    }
                }
            }
            if choices.len() < 2 {
                return Err(VocabError::Invalid(
                    "save at least two different words to start a choice activity".to_owned(),
                ));
            }
            let dest = (self.next_rand() as usize) % choices.len();
            choices.swap(0, dest);
            return Ok(VocabularyQuestion {
                word_id: target.id,
                prompt,
                answer,
                choices,
                correct_index: Some(dest),
                activity,
            });
        }

        Ok(VocabularyQuestion {
            word_id: target.id,
            prompt,
            answer,
            choices: Vec::new(),
            correct_index: None,
            activity,
        })
    }

    /// Builds a [`MatchPairsBoard`] with up to `max_pairs` (minimum 2) words from `deck_id`,
    /// randomly sampling unlearned words before learned words.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if fewer than two defined words are available.
    pub fn make_match_pairs(
        &mut self,
        deck_id: &str,
        max_pairs: usize,
    ) -> Result<MatchPairsBoard, VocabError> {
        let cap = max_pairs.clamp(2, 8);
        let mut unlearned: Vec<usize> = Vec::new();
        let mut learned: Vec<usize> = Vec::new();
        for (idx, w) in self.words.iter().enumerate() {
            if w.in_deck(deck_id) && !w.definition.is_empty() {
                if w.srs.learned {
                    learned.push(idx);
                } else {
                    unlearned.push(idx);
                }
            }
        }
        self.shuffle_slice(&mut unlearned);
        self.shuffle_slice(&mut learned);

        let pool: Vec<MatchPair> = unlearned
            .into_iter()
            .chain(learned)
            .take(cap)
            .filter_map(|idx| self.words.get(idx))
            .map(|w| MatchPair {
                word_id: w.id.clone(),
                word: w.word.clone(),
                definition: w.definition.clone(),
            })
            .collect();
        if pool.len() < 2 {
            return Err(VocabError::Invalid(
                "need at least two defined words for matching pairs".to_owned(),
            ));
        }
        let mut order: Vec<usize> = (0..pool.len()).collect();
        self.shuffle_slice(&mut order);
        if order.iter().enumerate().all(|(i, &v)| i == v) {
            order.rotate_left(1);
        }
        Ok(MatchPairsBoard {
            pairs: pool,
            shuffled_definition_order: order,
        })
    }

    /// Checks a learner's answer against `question` (trimmed, Unicode case-insensitive, matching Enhanced).
    #[must_use]
    pub fn check_answer(question: &VocabularyQuestion, input: &str) -> bool {
        if input.len() > 16_000 || question.answer.len() > 16_000 {
            return false;
        }
        let a = input.trim();
        let b = question.answer.trim();
        !a.is_empty() && !b.is_empty() && same_word(a, b)
    }

    /// Serializes the library to the portable `ecclesia-vocabulary` v1 JSON format.
    #[must_use]
    pub fn export_json(&self) -> String {
        let decks: Vec<Value> = self
            .decks
            .iter()
            .map(|d| {
                json!({
                    "id": d.id,
                    "name": d.name,
                    "description": d.description,
                    "source": d.source,
                    "license": d.license,
                    "installedTotal": d.installed_total,
                    "missingDefinitions": d.missing_definitions,
                })
            })
            .collect();
        let words: Vec<Value> = self
            .words
            .iter()
            .map(|w| {
                let mut obj = json!({
                    "id": w.id,
                    "word": w.word,
                    "definition": w.definition,
                    "dictionaryId": w.dictionary_id,
                    "context": w.context,
                    "sourcePath": w.source_path,
                    "deckId": w.deck_id,
                    "deckIds": w.deck_ids,
                    "page": w.page,
                    "box": w.legacy_box,
                    "repetitions": w.srs.reps,
                    "reviews": w.srs.reps,
                    "lapses": w.srs.lapses,
                    "intervalDays": w.srs.scheduled_days,
                    "ease": w.legacy_ease,
                    "dueTime": w.srs.due,
                    "lastReviewed": w.srs.last_review.unwrap_or(0),
                    "addedTime": w.added_time,
                    "learned": w.srs.learned,
                });
                if !w.rich.is_empty()
                    && let Some(map) = obj.as_object_mut()
                {
                    map.insert("rich".to_owned(), rich_meta_to_json(&w.rich));
                }
                obj
            })
            .collect();
        format!(
            "{}\n",
            json!({
                "format": "ecclesia-vocabulary",
                "version": 1,
                "decks": decks,
                "words": words,
            })
        )
    }

    /// Imports an `ecclesia-vocabulary` or `study-decks` / `ecclesia-vocab-pack` JSON file (plain or gzip),
    /// migrating every word's Leitner/SM-2 state onto FSRS-5 while preserving every word and its exact due date.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if the file is corrupt, unsupported, exceeds limits, or contains duplicate ids.
    /// On error, the existing library is left untouched.
    pub fn import_enhanced_json(
        &mut self,
        raw: &[u8],
        mode: ImportMode,
        now: i64,
    ) -> Result<usize, VocabError> {
        if raw.is_empty() || raw.len() > MAX_VOCAB_BYTES {
            return Err(VocabError::Invalid(
                "vocabulary file is empty or exceeds 64 MB".to_owned(),
            ));
        }
        let unpacked = if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
            let mut dec = GzDecoder::new(raw);
            let mut buf = Vec::new();
            dec.by_ref()
                .take(MAX_VOCAB_BYTES as u64 + 1)
                .read_to_end(&mut buf)?;
            if buf.len() > MAX_VOCAB_BYTES {
                return Err(VocabError::Invalid(
                    "compressed vocabulary exceeds 64 MB".to_owned(),
                ));
            }
            buf
        } else {
            raw.to_vec()
        };
        let text = std::str::from_utf8(&unpacked)
            .map_err(|_| VocabError::Invalid("vocabulary file is not UTF-8".to_owned()))?;
        let val: Value = serde_json::from_str(text)
            .map_err(|e| VocabError::Invalid(format!("invalid JSON: {e}")))?;

        let version = val.get("version").and_then(Value::as_i64).unwrap_or(0);
        let format = val.get("format").and_then(Value::as_str).unwrap_or("");
        if version != 1
            || !matches!(
                format,
                "ecclesia-vocabulary" | "study-decks" | "ecclesia-vocab-pack"
            )
        {
            return Err(VocabError::Invalid(
                "unsupported vocabulary format or version".to_owned(),
            ));
        }

        let (parsed_decks, parsed_words) =
            if matches!(format, "study-decks" | "ecclesia-vocab-pack") {
                parse_study_deck_vocab(&val, now)?
            } else {
                parse_enhanced_vocab(&val)?
            };

        let mut next_words = if mode == ImportMode::Merge {
            self.words.clone()
        } else {
            Vec::new()
        };
        let mut next_decks = if mode == ImportMode::Merge {
            self.decks.clone()
        } else {
            Vec::new()
        };

        let new_word_count = {
            let existing_keys: HashSet<(String, String)> = next_words
                .iter()
                .map(|w| (w.word.to_lowercase(), w.dictionary_id.clone()))
                .collect();
            let mut new_keys: HashSet<(String, String)> = HashSet::new();
            for word in &parsed_words {
                let key = (word.word.to_lowercase(), word.dictionary_id.clone());
                if !existing_keys.contains(&key) {
                    new_keys.insert(key);
                }
            }
            new_keys.len()
        };
        let new_deck_count = {
            let existing_decks: HashSet<&str> = next_decks.iter().map(|d| d.id.as_str()).collect();
            let mut new_decks: HashSet<&str> = HashSet::new();
            for deck in &parsed_decks {
                if !existing_decks.contains(deck.id.as_str()) {
                    new_decks.insert(deck.id.as_str());
                }
            }
            new_decks.len()
        };

        if next_words.len() + new_word_count > MAX_VOCAB_WORDS
            || next_decks.len() + new_deck_count > MAX_VOCAB_DECKS
        {
            return Err(VocabError::Invalid(
                "import exceeds vocabulary size limits".to_owned(),
            ));
        }

        let imported_count = parsed_words.len();
        for mut word in parsed_words {
            if let Some(existing) = next_words
                .iter_mut()
                .find(|w| same_word(&w.word, &word.word) && w.dictionary_id == word.dictionary_id)
            {
                for d in &word.deck_ids {
                    existing.attach_deck(d);
                }
                if word.srs.last_review.unwrap_or(0) > existing.srs.last_review.unwrap_or(0) {
                    existing.srs = word.srs;
                    existing.legacy_box = word.legacy_box;
                    existing.legacy_ease = word.legacy_ease;
                }
                if existing.definition.is_empty() && !word.definition.is_empty() {
                    existing.definition = word.definition;
                }
                merge_rich_meta(&mut existing.rich, &word.rich);
            } else {
                if next_words.iter().any(|w| w.id == word.id) {
                    word.id = anchor::new_id();
                }
                next_words.push(word);
            }
        }

        for deck in parsed_decks {
            if let Some(existing) = next_decks.iter_mut().find(|d| d.id == deck.id) {
                if existing.installed_total == 0 {
                    existing.installed_total = deck.installed_total;
                    existing.missing_definitions = deck.missing_definitions;
                }
            } else {
                next_decks.push(deck);
            }
        }

        if mode == ImportMode::Replace {
            let next_word_ids: HashSet<&str> = next_words.iter().map(|w| w.id.as_str()).collect();
            for old in &self.words {
                if !next_word_ids.contains(old.id.as_str()) {
                    self.deleted_word_ids.insert(old.id.clone());
                }
            }
            let next_deck_ids: HashSet<&str> = next_decks.iter().map(|d| d.id.as_str()).collect();
            for old in &self.decks {
                if !old.builtin && !next_deck_ids.contains(old.id.as_str()) {
                    self.deleted_deck_ids.insert(old.id.clone());
                }
            }
        }
        for w in &next_words {
            self.deleted_word_ids.remove(&w.id);
        }
        for d in &next_decks {
            self.deleted_deck_ids.remove(&d.id);
        }

        self.words = next_words;
        self.decks = next_decks;
        self.ensure_builtin_decks();
        self.removed.clear();
        self.bump_revision();
        Ok(imported_count)
    }

    /// Persists all decks and vocabulary words (with FSRS state) into SQLite via `ecclesia_store::study`.
    ///
    /// Refuses to overwrite the database when [`Self::mark_load_failed`] is active, and when the
    /// library was never loaded from SQLite, only deletes explicitly removed ids rather than
    /// wiping pre-existing database rows.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Invalid`] if saving is blocked by a failed load guard, or
    /// [`VocabError::Store`] if SQLite fails.
    pub fn save_to_store(&self, tx: &Transaction<'_>) -> Result<(), VocabError> {
        if self.store_sync == StoreSyncState::LoadFailed {
            return Err(VocabError::Invalid(
                "refusing to overwrite vocabulary store after a failed load".to_owned(),
            ));
        }
        study::ensure_schema(tx)?;
        for deck in &self.decks {
            let rec = DeckRecord {
                id: deck.id.clone(),
                name: deck.name.clone(),
                description: deck.description.clone(),
                source: deck.source.clone(),
                license: deck.license.clone(),
                builtin: deck.builtin,
                installed_total: deck.installed_total,
                missing_definitions_json: serde_json::to_string(&deck.missing_definitions)
                    .unwrap_or_else(|_| "[]".to_owned()),
                created: 0,
            };
            study::upsert_deck(tx, &rec)?;
        }
        for word in &self.words {
            let mut extra_val = json!({
                "dictionary_id": word.dictionary_id,
                "context": word.context,
                "deck_ids": word.deck_ids,
                "legacy_box": word.legacy_box,
                "legacy_ease": word.legacy_ease,
            });
            if !word.rich.is_empty()
                && let Some(map) = extra_val.as_object_mut()
            {
                map.insert("rich".to_owned(), rich_meta_to_json(&word.rich));
            }
            let extra_json = extra_val.to_string();
            let card = CardRecord {
                id: word.id.clone(),
                deck_id: word.deck_id.clone(),
                kind: "vocab".to_owned(),
                front: word.word.clone(),
                back: word.definition.clone(),
                cloze_ordinal: None,
                occlusion_json: None,
                source_path: (!word.source_path.is_empty()).then(|| word.source_path.clone()),
                source_page: word.page.checked_sub(1),
                anchor_json: None,
                media_json: "[]".to_owned(),
                tags_json: "[]".to_owned(),
                extra_json,
                created: word.added_time,
                modified: word.srs.last_review.unwrap_or(word.added_time),
            };
            study::upsert_card(tx, &card)?;
            study::save_srs(tx, &word.id, &word.srs.to_record())?;
        }

        let live_word_ids: HashSet<&str> = self.words.iter().map(|w| w.id.as_str()).collect();
        let mut referenced_deck_ids: HashSet<String> = HashSet::new();
        for card in study::list_cards(tx, None)? {
            let should_delete = match self.store_sync {
                StoreSyncState::Loaded => !live_word_ids.contains(card.id.as_str()),
                StoreSyncState::Unloaded => {
                    !live_word_ids.contains(card.id.as_str())
                        && self.deleted_word_ids.contains(card.id.as_str())
                }
                StoreSyncState::LoadFailed => false,
            };
            if card.kind == "vocab" && should_delete {
                study::delete_card(tx, &card.id)?;
            } else if !card.deck_id.is_empty() {
                referenced_deck_ids.insert(card.deck_id);
            }
        }

        let live_deck_ids: HashSet<&str> = self.decks.iter().map(|d| d.id.as_str()).collect();
        for deck in study::list_decks(tx)? {
            let is_builtin = deck.builtin || BUILTIN_DECKS.iter().any(|b| b.id == deck.id);
            let should_delete = match self.store_sync {
                StoreSyncState::Loaded => !live_deck_ids.contains(deck.id.as_str()),
                StoreSyncState::Unloaded => {
                    !live_deck_ids.contains(deck.id.as_str())
                        && self.deleted_deck_ids.contains(deck.id.as_str())
                }
                StoreSyncState::LoadFailed => false,
            };
            if !is_builtin && should_delete && !referenced_deck_ids.contains(&deck.id) {
                study::delete_deck(tx, &deck.id)?;
            }
        }

        Ok(())
    }

    /// Loads vocabulary decks and words from SQLite (`ecclesia_store::study`).
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Store`] if SQLite fails.
    pub fn load_from_store(conn: &Connection) -> Result<Self, VocabError> {
        study::ensure_schema(conn)?;
        let mut lib = Self::new();
        for rec in study::list_decks(conn)? {
            let missing: Vec<String> =
                serde_json::from_str(&rec.missing_definitions_json).unwrap_or_default();
            if let Some(existing) = lib.decks.iter_mut().find(|d| d.id == rec.id) {
                existing.installed_total = rec.installed_total;
                existing.missing_definitions = missing;
            } else {
                lib.decks.push(VocabularyDeck {
                    id: rec.id,
                    name: rec.name,
                    description: rec.description,
                    source: rec.source,
                    license: rec.license,
                    installed_total: rec.installed_total,
                    missing_definitions: missing,
                    builtin: rec.builtin,
                });
            }
        }
        for card in study::list_cards(conn, None)? {
            if card.kind != "vocab" {
                continue;
            }
            let srs = study::load_srs(conn, &card.id)?
                .map(CardState::from_record)
                .unwrap_or_else(|| CardState::new_at(card.created));
            let extra: Value = serde_json::from_str(&card.extra_json).unwrap_or(Value::Null);
            let dictionary_id = extra
                .get("dictionary_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let context = extra
                .get("context")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let deck_ids: Vec<String> = extra
                .get("deck_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_else(|| {
                    if card.deck_id.is_empty() {
                        Vec::new()
                    } else {
                        vec![card.deck_id.clone()]
                    }
                });
            let legacy_box = extra
                .get("legacy_box")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let legacy_ease = extra
                .get("legacy_ease")
                .and_then(Value::as_f64)
                .unwrap_or(2.5);
            let rich = parse_rich_meta_from_json(extra.get("rich"));
            lib.words.push(VocabularyWord {
                id: card.id,
                word: card.front,
                definition: card.back,
                dictionary_id,
                context,
                source_path: card.source_path.unwrap_or_default(),
                page: card.source_page.map_or(0, |p| p + 1),
                deck_id: card.deck_id,
                deck_ids,
                srs,
                added_time: card.created,
                legacy_box,
                legacy_ease,
                rich,
            });
        }
        lib.store_sync = StoreSyncState::Loaded;
        lib.bump_revision();
        Ok(lib)
    }

    /// Appends a vocabulary review's [`ecclesia_store::study::ReviewLogRecord`] to SQLite.
    ///
    /// # Errors
    ///
    /// Returns [`VocabError::Store`] if SQLite fails.
    pub fn record_review_in_store(
        tx: &Transaction<'_>,
        outcome: &ReviewOutcome,
    ) -> Result<i64, VocabError> {
        study::save_srs(tx, &outcome.log.card_id, &outcome.state.to_record())?;
        Ok(study::append_review_log(tx, &outcome.log)?)
    }

    fn ensure_builtin_decks(&mut self) {
        for info in BUILTIN_DECKS {
            if let Some(existing) = self.decks.iter_mut().find(|d| d.id == info.id) {
                existing.builtin = true;
            } else {
                self.decks.push(VocabularyDeck {
                    id: info.id.to_owned(),
                    name: info.name.to_owned(),
                    description: info.description.to_owned(),
                    source: format!("Offline study deck pack ({}.vocab.json.gz)", info.id),
                    license: "Word lists: MIT; Meanings: Wiktionary CC BY-SA 3.0; WordNet license."
                        .to_owned(),
                    installed_total: 0,
                    missing_definitions: Vec::new(),
                    builtin: true,
                });
            }
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn shuffle_slice<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_rand() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }

    fn next_rand(&mut self) -> u32 {
        let mut x = self.rng_state;
        if x == 0 {
            x = 0x006b_8421;
        }
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        x
    }
}

fn parse_enhanced_vocab(
    val: &Value,
) -> Result<(Vec<VocabularyDeck>, Vec<VocabularyWord>), VocabError> {
    let mut decks = Vec::new();
    if let Some(arr) = val.get("decks").and_then(Value::as_array) {
        if arr.len() > MAX_VOCAB_DECKS {
            return Err(VocabError::Invalid("too many decks".to_owned()));
        }
        for item in arr {
            let id = read_str(item, "id", 128)?;
            let name = read_str(item, "name", 256)?;
            if id.is_empty() || name.is_empty() || decks.iter().any(|d: &VocabularyDeck| d.id == id)
            {
                return Err(VocabError::Invalid("invalid or duplicate deck".to_owned()));
            }
            let missing_definitions = item
                .get("missingDefinitions")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .filter_map(clean_word)
                        .collect()
                })
                .unwrap_or_default();
            decks.push(VocabularyDeck {
                id,
                name,
                description: read_str(item, "description", 8_192)?,
                source: read_str(item, "source", 2_048)?,
                license: read_str(item, "license", 32_000)?,
                installed_total: read_u32(item, "installedTotal", MAX_VOCAB_WORDS as u32),
                missing_definitions,
                builtin: false,
            });
        }
    }

    let mut words = Vec::new();
    let mut seen_ids = HashSet::new();
    if let Some(arr) = val.get("words").and_then(Value::as_array) {
        if arr.len() > MAX_VOCAB_WORDS {
            return Err(VocabError::Invalid("too many words".to_owned()));
        }
        for item in arr {
            let id = read_str(item, "id", 128)?;
            let raw_word = read_str(item, "word", 256)?;
            let word = clean_word(&raw_word).ok_or_else(|| {
                VocabError::Invalid("vocabulary contains invalid word".to_owned())
            })?;
            if id.is_empty() || !seen_ids.insert(id.clone()) {
                return Err(VocabError::Invalid(
                    "vocabulary contains missing or duplicate word IDs".to_owned(),
                ));
            }
            let legacy_box = read_u32(item, "box", 4);
            let legacy_ease = item
                .get("ease")
                .and_then(Value::as_f64)
                .filter(|e| e.is_finite())
                .map_or(2.5, |e| e.clamp(1.3, 10.0));
            let legacy = EnhancedScheduling {
                box_index: legacy_box,
                ease: legacy_ease,
                repetitions: read_u32(item, "repetitions", 1_000_000),
                reviews: read_u32(item, "reviews", 1_000_000),
                lapses: read_u32(item, "lapses", 1_000_000),
                interval_days: read_u32(item, "intervalDays", 3_650),
                due_time: read_i64(item, "dueTime", 4_102_444_800),
                last_reviewed: read_i64(item, "lastReviewed", 4_102_444_800),
                learned: item
                    .get("learned")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let srs = migrate_enhanced_state(legacy);
            let mut entry = VocabularyWord {
                id,
                word,
                definition: read_str(item, "definition", 16_000)?,
                dictionary_id: read_str(item, "dictionaryId", 256)?,
                context: read_str(item, "context", 8_192)?,
                source_path: read_str(item, "sourcePath", 2_048)?,
                page: usize::try_from(read_u32(item, "page", 10_000_000)).unwrap_or(0),
                deck_id: read_str(item, "deckId", 128)?,
                deck_ids: Vec::new(),
                srs,
                added_time: read_i64(item, "addedTime", 4_102_444_800),
                legacy_box,
                legacy_ease,
                rich: parse_rich_meta_from_json(item.get("rich")),
            };
            let primary = entry.deck_id.clone();
            entry.attach_deck(&primary);
            if let Some(dids) = item.get("deckIds").and_then(Value::as_array) {
                for d in dids.iter().filter_map(Value::as_str) {
                    if d.len() > 128 {
                        return Err(VocabError::Invalid("deckId too long".to_owned()));
                    }
                    entry.attach_deck(d);
                }
            }
            words.push(entry);
        }
    }
    Ok((decks, words))
}

fn parse_study_deck_vocab(
    val: &Value,
    now: i64,
) -> Result<(Vec<VocabularyDeck>, Vec<VocabularyWord>), VocabError> {
    let pack = val.get("pack");
    let pack_id = pack
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(anchor::new_id, str::to_owned);
    let builtin_info = BUILTIN_DECKS.iter().find(|b| b.id == pack_id);
    let (deck_id, builtin) = match builtin_info {
        Some(info) => (info.id.to_owned(), true),
        None => (format!("import-{pack_id}"), false),
    };
    if deck_id.len() > 128 || deck_id.contains('\0') {
        return Err(VocabError::Invalid("deckId exceeds limit".to_owned()));
    }
    let pack_name = pack
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| builtin_info.map(|info| info.name))
        .unwrap_or("Imported vocabulary")
        .to_owned();
    if pack_name.len() > 256 || pack_name.contains('\0') {
        return Err(VocabError::Invalid("deck name exceeds limit".to_owned()));
    }
    let license = pack
        .and_then(|p| p.get("attribution"))
        .map(Value::to_string)
        .unwrap_or_default();
    if license.len() > 32_000 || license.contains('\0') {
        return Err(VocabError::Invalid("deck license exceeds limit".to_owned()));
    }
    let deck = VocabularyDeck {
        id: deck_id.clone(),
        name: pack_name,
        description: String::new(),
        source: "Imported offline study deck pack".to_owned(),
        license,
        installed_total: 0,
        missing_definitions: Vec::new(),
        builtin,
    };

    let mut words = Vec::new();
    if let Some(arr) = val.get("words").and_then(Value::as_array) {
        if arr.len() > MAX_VOCAB_WORDS {
            return Err(VocabError::Invalid(
                "study deck vocabulary exceeds limit".to_owned(),
            ));
        }
        for item in arr {
            let raw_word = read_str(item, "word", 256)?;
            let word = clean_word(&raw_word)
                .ok_or_else(|| VocabError::Invalid("invalid study deck word".to_owned()))?;
            let mut defs = Vec::new();
            if let Some(senses) = item.get("senses").and_then(Value::as_array) {
                for s in senses {
                    if let Some(d) = s.get("definition").and_then(Value::as_str)
                        && !d.is_empty()
                    {
                        defs.push(d);
                    }
                }
            }
            let definition = defs.join("\n");
            if definition.len() > 16_000 || definition.contains('\0') {
                return Err(VocabError::Invalid(
                    "study deck definition exceeds limit".to_owned(),
                ));
            }
            let mut entry = VocabularyWord {
                id: anchor::new_id(),
                word,
                definition,
                dictionary_id: "study-decks".to_owned(),
                context: String::new(),
                source_path: String::new(),
                page: 0,
                deck_id: String::new(),
                deck_ids: Vec::new(),
                srs: CardState::new_at(now),
                added_time: now,
                legacy_box: 0,
                legacy_ease: 2.5,
                rich: study_decks::parse_rich_meta(item),
            };
            entry.attach_deck(&deck_id);
            words.push(entry);
        }
    }
    Ok((vec![deck], words))
}

fn read_str(obj: &Value, key: &str, max_len: usize) -> Result<String, VocabError> {
    let Some(val) = obj.get(key) else {
        return Ok(String::new());
    };
    let Some(s) = val.as_str() else {
        return Err(VocabError::Invalid(format!("field {key} must be a string")));
    };
    if s.len() > max_len || s.contains('\0') {
        return Err(VocabError::Invalid(format!("field {key} exceeds limit")));
    }
    Ok(s.to_owned())
}

fn read_u32(obj: &Value, key: &str, max: u32) -> u32 {
    obj.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(0, |v| (v as u64).min(u64::from(max)) as u32)
}

fn read_i64(obj: &Value, key: &str, max: i64) -> i64 {
    obj.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(0, |v| (v as i64).min(max))
}

fn clean_word(input: &str) -> Option<String> {
    if input.len() > 256 {
        return None;
    }
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\n', '\r']) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn same_word(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    a.to_lowercase() == b.to_lowercase()
}

fn detach_deck(word: &mut VocabularyWord, deck_id: &str) {
    word.deck_ids.retain(|d| d != deck_id);
    if word.deck_id == deck_id {
        word.deck_id = word.deck_ids.first().cloned().unwrap_or_default();
    }
}

/// FNV-1a hash matching Enhanced's `DailyWordHash`.
fn daily_word_hash(word: &str) -> u64 {
    let mut hash: u64 = 1_469_598_103_934_665_603;
    for &b in word.as_bytes() {
        let ch = b.to_ascii_lowercase();
        hash = (hash ^ u64::from(ch)).wrapping_mul(1_099_511_628_211);
    }
    hash
}

fn rich_meta_to_json(rich: &VocabRichMeta) -> Value {
    let triggers: Vec<Value> = rich
        .triggers
        .iter()
        .map(|t| {
            json!({
                "everyday": t.everyday,
                "gap": t.gap,
            })
        })
        .collect();
    json!({
        "partOfSpeech": rich.part_of_speech,
        "ipaUs": rich.ipa_us,
        "ipaUk": rich.ipa_uk,
        "respelling": rich.respelling,
        "hyphenation": rich.hyphenation,
        "mnemonic": rich.mnemonic,
        "etymology": rich.etymology,
        "example": rich.example,
        "synonyms": rich.synonyms,
        "antonyms": rich.antonyms,
        "wordFamily": rich.word_family,
        "triggers": triggers,
        "deckOverlap": rich.deck_overlap,
    })
}

fn parse_rich_meta_from_json(val: Option<&Value>) -> VocabRichMeta {
    let Some(obj) = val.and_then(Value::as_object) else {
        return VocabRichMeta::default();
    };
    let get_str = |camel: &str, snake: &str| -> String {
        obj.get(camel)
            .or_else(|| obj.get(snake))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned()
    };
    let get_vec = |camel: &str, snake: &str| -> Vec<String> {
        obj.get(camel)
            .or_else(|| obj.get(snake))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let triggers = obj
        .get("triggers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let everyday = item
                        .get("everyday")
                        .or_else(|| item.get("w"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let gap = item
                        .get("gap")
                        .and_then(Value::as_f64)
                        .filter(|g| g.is_finite())
                        .map_or(0.0, |g| g as f32);
                    Some(WordUpgradeTrigger {
                        everyday: everyday.to_owned(),
                        gap,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let deck_overlap = obj
        .get("deckOverlap")
        .or_else(|| obj.get("deck_overlap"))
        .and_then(Value::as_u64)
        .map_or(0, |n| u8::try_from(n).unwrap_or(u8::MAX));

    VocabRichMeta {
        part_of_speech: get_str("partOfSpeech", "part_of_speech"),
        ipa_us: get_str("ipaUs", "ipa_us"),
        ipa_uk: get_str("ipaUk", "ipa_uk"),
        respelling: get_str("respelling", "respelling"),
        hyphenation: get_str("hyphenation", "hyphenation"),
        mnemonic: get_str("mnemonic", "mnemonic"),
        etymology: get_str("etymology", "etymology"),
        example: get_str("example", "example"),
        synonyms: get_vec("synonyms", "synonyms"),
        antonyms: get_vec("antonyms", "antonyms"),
        word_family: get_vec("wordFamily", "word_family"),
        triggers,
        deck_overlap,
    }
}

fn merge_rich_meta(dst: &mut VocabRichMeta, src: &VocabRichMeta) {
    if dst.part_of_speech.is_empty() && !src.part_of_speech.is_empty() {
        dst.part_of_speech.clone_from(&src.part_of_speech);
    }
    if dst.ipa_us.is_empty() && !src.ipa_us.is_empty() {
        dst.ipa_us.clone_from(&src.ipa_us);
    }
    if dst.ipa_uk.is_empty() && !src.ipa_uk.is_empty() {
        dst.ipa_uk.clone_from(&src.ipa_uk);
    }
    if dst.respelling.is_empty() && !src.respelling.is_empty() {
        dst.respelling.clone_from(&src.respelling);
    }
    if dst.hyphenation.is_empty() && !src.hyphenation.is_empty() {
        dst.hyphenation.clone_from(&src.hyphenation);
    }
    if dst.mnemonic.is_empty() && !src.mnemonic.is_empty() {
        dst.mnemonic.clone_from(&src.mnemonic);
    }
    if dst.etymology.is_empty() && !src.etymology.is_empty() {
        dst.etymology.clone_from(&src.etymology);
    }
    if dst.example.is_empty() && !src.example.is_empty() {
        dst.example.clone_from(&src.example);
    }
    if dst.synonyms.is_empty() && !src.synonyms.is_empty() {
        dst.synonyms.clone_from(&src.synonyms);
    }
    if dst.antonyms.is_empty() && !src.antonyms.is_empty() {
        dst.antonyms.clone_from(&src.antonyms);
    }
    if dst.word_family.is_empty() && !src.word_family.is_empty() {
        dst.word_family.clone_from(&src.word_family);
    }
    if dst.triggers.is_empty() && !src.triggers.is_empty() {
        dst.triggers.clone_from(&src.triggers);
    }
    dst.deck_overlap = dst.deck_overlap.max(src.deck_overlap);
}

#[cfg(test)]
mod tests {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;

    use super::*;

    /// Importing a portable `ecclesia-vocabulary` JSON file keeps every word and its exact
    /// due dates while scheduling future reviews on FSRS-5.
    #[test]
    fn importing_enhanced_vocabulary_keeps_every_word_and_exact_due_dates() {
        let enhanced_json = r#"{
            "format": "ecclesia-vocabulary",
            "version": 1,
            "decks": [
                {"id": "custom-1", "name": "Seminar Reading", "description": "Paper terms", "source": "", "license": "", "installedTotal": 0, "missingDefinitions": []}
            ],
            "words": [
                {
                    "id": "w-1",
                    "word": "abhor",
                    "definition": "To regard with disgust and hatred.",
                    "dictionaryId": "study-vocab-en",
                    "context": "She came to abhor shortcuts.",
                    "sourcePath": "C:\\reading\\essay.pdf",
                    "deckId": "custom-1",
                    "deckIds": ["custom-1", "ws1"],
                    "page": 12,
                    "box": 3,
                    "repetitions": 4,
                    "reviews": 7,
                    "lapses": 1,
                    "intervalDays": 14,
                    "ease": 2.35,
                    "dueTime": 1701200000,
                    "lastReviewed": 1700000000,
                    "addedTime": 1699000000,
                    "learned": false
                },
                {
                    "id": "w-2",
                    "word": "ephemeral",
                    "definition": "Lasting for a very short time.",
                    "dictionaryId": "wordnet-en",
                    "context": "Ephemeral blossoms.",
                    "sourcePath": "C:\\reading\\poems.pdf",
                    "deckId": "ws1",
                    "deckIds": ["ws1"],
                    "page": 4,
                    "box": 4,
                    "repetitions": 6,
                    "reviews": 6,
                    "lapses": 0,
                    "intervalDays": 60,
                    "ease": 2.7,
                    "dueTime": 1705184000,
                    "lastReviewed": 1700000000,
                    "addedTime": 1698000000,
                    "learned": true
                }
            ]
        }"#;

        let mut lib = VocabularyLibrary::new();
        assert_eq!(lib.decks().len(), 11);

        let count = lib
            .import_enhanced_json(enhanced_json.as_bytes(), ImportMode::Replace, 1_700_000_000)
            .expect("import enhanced JSON");
        assert_eq!(count, 2);
        assert_eq!(lib.words().len(), 2);

        let w1 = lib.find("w-1").expect("abhor kept");
        assert_eq!(w1.word, "abhor");
        assert_eq!(w1.srs.due, 1_701_200_000, "exact due date preserved");
        assert_eq!(w1.srs.last_review, Some(1_700_000_000));
        assert_eq!(w1.srs.reps, 7);
        assert_eq!(w1.srs.lapses, 1);
        assert_eq!(w1.page, 12);
        assert_eq!(w1.deck_ids, ["custom-1", "ws1"]);

        let w2 = lib.find("w-2").expect("ephemeral kept");
        assert_eq!(w2.srs.due, 1_705_184_000, "exact due date preserved");
        assert!(w2.srs.learned);

        // Next review runs on FSRS-5.
        let outcome = lib
            .review("w-1", Rating::Good, 1_701_200_000, 1_800)
            .expect("fsrs review");
        assert!(outcome.state.scheduled_days > 14);
        assert_eq!(outcome.state.reps, 8);

        // Gzipped study-deck pack import also succeeds.
        let pack = r#"{"format":"study-decks","version":1,"pack":{"id":"custom","name":"Custom","attribution":[{"license":"MIT"}]},"words":[{"word":"abate","senses":[{"definition":"Become less intense"}]}]}"#;
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(pack.as_bytes()).expect("gz");
        let compressed = gz.finish().expect("finish gz");
        let pack_added = lib
            .import_enhanced_json(&compressed, ImportMode::Merge, 1_701_200_100)
            .expect("import gzipped study pack");
        assert_eq!(pack_added, 1);
        assert_eq!(lib.words().len(), 3);

        // Corrupt import fails without altering library state.
        assert!(
            lib.import_enhanced_json(b"{broken", ImportMode::Replace, 1_701_200_200)
                .is_err()
        );
        assert_eq!(lib.words().len(), 3);
    }

    #[test]
    fn all_seven_practice_activities_undo_remove_and_sqlite_round_trip() {
        let mut lib = VocabularyLibrary::new();
        lib.set_rng_seed(42);
        let deck_id = lib.create_deck("Physics", "Core terms").expect("deck");
        let id1 = lib
            .add(
                NewVocabularyWord {
                    word: "  entropy  ",
                    definition: "Measure of disorder.",
                    dictionary_id: "test",
                    context: "Entropy increases.",
                    source_path: "C:/phys.pdf",
                    page: 5,
                    deck_id: &deck_id,
                },
                1_700_000_000,
            )
            .expect("add 1");
        let id2 = lib
            .add(
                NewVocabularyWord {
                    word: "enthalpy",
                    definition: "Total heat content.",
                    dictionary_id: "test",
                    deck_id: &deck_id,
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 2");
        let _id3 = lib
            .add(
                NewVocabularyWord {
                    word: "adiabatic",
                    definition: "Without heat transfer.",
                    dictionary_id: "test",
                    deck_id: &deck_id,
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 3");

        // All 7 practice activities.
        for activity in [
            VocabActivity::Flashcards,
            VocabActivity::MeaningChoice,
            VocabActivity::WordChoice,
            VocabActivity::Spelling,
            VocabActivity::WordScramble,
            VocabActivity::MatchPairs,
            VocabActivity::ActiveUpgrade,
        ] {
            let q = lib.make_question(&id1, activity).expect("make question");
            assert!(VocabularyLibrary::check_answer(&q, &q.answer));
            if let Some(idx) = q.correct_index {
                assert!(VocabularyLibrary::check_answer(&q, &q.choices[idx]));
            }
        }
        let board = lib.make_match_pairs(&deck_id, 4).expect("match pairs");
        assert_eq!(board.pairs.len(), 3);
        assert_eq!(board.shuffled_definition_order.len(), 3);

        // Undo remove restores exact position.
        assert!(lib.remove(&id2));
        assert!(lib.find(&id2).is_none());
        assert!(lib.can_undo_remove());
        assert_eq!(lib.undo_remove().expect("undo"), id2);
        assert_eq!(lib.words()[1].id, id2);

        // Word of the day is stable within the same UTC day.
        let wotd = lib.word_of_day(1_700_000_100).expect("wotd").id.clone();
        assert_eq!(
            lib.word_of_day(1_700_000_500).expect("wotd cached").id,
            wotd
        );

        // SQLite persistence round-trip.
        let mut conn = Connection::open_in_memory().expect("in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE file (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE) STRICT;",
        )
        .expect("file table");
        let tx = conn.transaction().expect("tx");
        lib.save_to_store(&tx).expect("save to sqlite");
        tx.commit().expect("commit");

        let loaded = VocabularyLibrary::load_from_store(&conn).expect("load from sqlite");
        assert_eq!(loaded.words().len(), 3);
        assert_eq!(loaded.find(&id1).expect("w1").word, "entropy");
        assert_eq!(loaded.find(&id1).expect("w1").page, 5);
    }

    #[test]
    fn rich_meta_round_trips_through_json_and_sqlite() {
        let pack = r#"{
            "format": "study-decks",
            "version": 1,
            "pack": {"id": "b333", "name": "High-Frequency 333"},
            "words": [{
                "word": "aberrant",
                "pos": ["adjective"],
                "ipa": {"us": "/əˈbɛɹ.ənt/", "uk": "/əˈbɛr.ənt/"},
                "respelling": "uh-BER-uhnt",
                "hyphenation": ["ab", "er", "rant"],
                "senses": [{"definition": "Straying from the normal way.", "example": "An aberrant reading."}],
                "synonyms": ["abnormal"],
                "antonyms": ["normal"],
                "family": {"derived": ["aberration"]},
                "mnemonic": "Ab + errant.",
                "etymology": "Latin aberrans.",
                "sources": ["b333", "b800", "ws1"],
                "triggers": [{"w": "abnormal", "gap": 1.12}]
            }]
        }"#;

        let mut lib = VocabularyLibrary::new();
        lib.import_enhanced_json(pack.as_bytes(), ImportMode::Replace, 1_700_000_000)
            .expect("import study deck");
        let orig = lib.words()[0].clone();
        assert_eq!(orig.rich.part_of_speech, "adjective");
        assert_eq!(orig.rich.ipa_us, "/əˈbɛɹ.ənt/");
        assert_eq!(orig.rich.deck_overlap, 3);
        assert_eq!(orig.rich.triggers.len(), 1);
        assert_eq!(orig.rich.triggers[0].everyday, "abnormal");

        // JSON export/import round-trip preserves rich metadata.
        let exported = lib.export_json();
        let mut from_json = VocabularyLibrary::new();
        from_json
            .import_enhanced_json(exported.as_bytes(), ImportMode::Replace, 1_700_000_100)
            .expect("reimport json");
        assert_eq!(from_json.words()[0].rich, orig.rich);

        // SQLite save/load round-trip preserves rich metadata.
        let mut conn = Connection::open_in_memory().expect("sqlite");
        conn.execute_batch(
            "CREATE TABLE file (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE) STRICT;",
        )
        .expect("file table");
        let tx = conn.transaction().expect("tx");
        lib.save_to_store(&tx).expect("save");
        tx.commit().expect("commit");

        let from_db = VocabularyLibrary::load_from_store(&conn).expect("load");
        assert_eq!(from_db.words()[0].rich, orig.rich);
    }

    #[test]
    fn match_pairs_rotates_across_deck_and_prefers_unlearned() {
        let mut lib = VocabularyLibrary::new();
        lib.set_rng_seed(7);
        let deck_id = lib
            .create_deck("Rotation", "More than six words")
            .expect("deck");
        let mut ids = Vec::new();
        for i in 0..12 {
            let id = lib
                .add(
                    NewVocabularyWord {
                        word: &format!("term{i:02}"),
                        definition: &format!("Definition for term {i}."),
                        dictionary_id: "test",
                        deck_id: &deck_id,
                        ..NewVocabularyWord::default()
                    },
                    1_700_000_000,
                )
                .expect("add word");
            ids.push(id);
        }

        let first_six: HashSet<String> = ids[..6].iter().cloned().collect();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut saw_non_first_six_board = false;
        for _ in 0..10 {
            let board = lib.make_match_pairs(&deck_id, 6).expect("match pairs");
            assert_eq!(board.pairs.len(), 6);
            assert_eq!(board.shuffled_definition_order.len(), 6);
            let board_ids: HashSet<String> =
                board.pairs.iter().map(|p| p.word_id.clone()).collect();
            if board_ids != first_six {
                saw_non_first_six_board = true;
            }
            seen_ids.extend(board_ids);
        }
        assert!(
            saw_non_first_six_board,
            "match pairs should sample beyond the first 6 words"
        );
        assert!(
            seen_ids.len() > 6,
            "repeated match pairs boards should rotate across the deck"
        );

        // Mark first 9 words learned so only the last 3 remain unlearned.
        for id in &ids[..9] {
            assert!(lib.set_learned(id, true, 1_700_000_100));
        }
        let prioritized = lib
            .make_match_pairs(&deck_id, 6)
            .expect("prioritized board");
        assert_eq!(prioritized.pairs.len(), 6);
        let picked: HashSet<&str> = prioritized
            .pairs
            .iter()
            .map(|p| p.word_id.as_str())
            .collect();
        for unlearned_id in &ids[9..] {
            assert!(
                picked.contains(unlearned_id.as_str()),
                "unlearned word {unlearned_id} should be prioritized ahead of learned words"
            );
        }
    }

    #[test]
    fn sqlite_save_prunes_removed_words_and_custom_decks() {
        let mut lib = VocabularyLibrary::new();
        let custom_deck = lib.create_deck("Ephemeral Deck", "Temp").expect("deck");
        let id1 = lib
            .add(
                NewVocabularyWord {
                    word: "keepme",
                    definition: "Remains saved.",
                    dictionary_id: "test",
                    deck_id: &custom_deck,
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 1");
        let id2 = lib
            .add(
                NewVocabularyWord {
                    word: "deleteme",
                    definition: "Will be removed.",
                    dictionary_id: "test",
                    deck_id: &custom_deck,
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 2");

        let mut conn = Connection::open_in_memory().expect("sqlite");
        conn.execute_batch(
            "CREATE TABLE file (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE) STRICT;",
        )
        .expect("file table");

        // Save initial vocabulary plus an unrelated flashcard & flashcard deck.
        {
            let tx = conn.transaction().expect("tx1");
            lib.save_to_store(&tx).expect("save 1");
            study::upsert_deck(
                &tx,
                &DeckRecord {
                    id: "flashcard-deck".to_owned(),
                    name: "Flashcards".to_owned(),
                    description: String::new(),
                    source: String::new(),
                    license: String::new(),
                    builtin: false,
                    installed_total: 0,
                    missing_definitions_json: "[]".to_owned(),
                    created: 0,
                },
            )
            .expect("upsert flashcard deck");
            study::upsert_card(
                &tx,
                &CardRecord {
                    id: "fc-1".to_owned(),
                    deck_id: "flashcard-deck".to_owned(),
                    kind: "basic".to_owned(),
                    front: "Q".to_owned(),
                    back: "A".to_owned(),
                    cloze_ordinal: None,
                    occlusion_json: None,
                    source_path: None,
                    source_page: None,
                    anchor_json: None,
                    media_json: "[]".to_owned(),
                    tags_json: "[]".to_owned(),
                    extra_json: "{}".to_owned(),
                    created: 1_700_000_000,
                    modified: 1_700_000_000,
                },
            )
            .expect("upsert flashcard");
            tx.commit().expect("commit 1");
        }

        // Remove one word and remove the custom deck, then re-save.
        assert!(lib.remove(&id2));
        assert!(lib.remove_deck(&custom_deck));
        {
            let tx = conn.transaction().expect("tx2");
            lib.save_to_store(&tx).expect("save 2");
            tx.commit().expect("commit 2");
        }

        let loaded = VocabularyLibrary::load_from_store(&conn).expect("load after delete");
        assert_eq!(loaded.words().len(), 1);
        assert!(loaded.find(&id1).is_some());
        assert!(loaded.find(&id2).is_none());
        assert!(
            !loaded.decks().iter().any(|d| d.id == custom_deck),
            "deleted custom deck should be pruned from SQLite"
        );
        // Non-vocab flashcard and its deck remain intact.
        assert!(study::get_card(&conn, "fc-1").expect("get fc").is_some());
        assert!(
            study::list_decks(&conn)
                .expect("list decks")
                .iter()
                .any(|d| d.id == "flashcard-deck")
        );
    }

    #[test]
    fn word_choice_deduplicates_case_insensitive_distractors() {
        let mut lib = VocabularyLibrary::new();
        lib.set_rng_seed(11);
        let id_alpha = lib
            .add(
                NewVocabularyWord {
                    word: "Alpha",
                    definition: "First letter.",
                    dictionary_id: "dict-a",
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add Alpha");
        lib.add(
            NewVocabularyWord {
                word: "alpha",
                definition: "Duplicate case variant.",
                dictionary_id: "dict-b",
                ..NewVocabularyWord::default()
            },
            1_700_000_000,
        )
        .expect("add alpha");
        lib.add(
            NewVocabularyWord {
                word: "Beta",
                definition: "Second letter.",
                dictionary_id: "dict-a",
                ..NewVocabularyWord::default()
            },
            1_700_000_000,
        )
        .expect("add Beta");
        lib.add(
            NewVocabularyWord {
                word: "BETA",
                definition: "Second letter uppercase.",
                dictionary_id: "dict-b",
                ..NewVocabularyWord::default()
            },
            1_700_000_000,
        )
        .expect("add BETA");
        lib.add(
            NewVocabularyWord {
                word: "Gamma",
                definition: "Third letter.",
                dictionary_id: "dict-a",
                ..NewVocabularyWord::default()
            },
            1_700_000_000,
        )
        .expect("add Gamma");

        let q = lib
            .make_question(&id_alpha, VocabActivity::WordChoice)
            .expect("word choice");
        assert_eq!(q.choices.len(), 3);
        let lowered: HashSet<String> = q.choices.iter().map(|c| c.to_lowercase()).collect();
        assert_eq!(
            lowered.len(),
            q.choices.len(),
            "WordChoice options must be case-insensitively unique"
        );
    }

    #[test]
    fn capacity_atomicity_merge_overlap_and_study_deck_import_consistency() {
        // Canonical builtin deck id, dictionary_id = "study-decks", and length bounds.
        let canonical_pack = r#"{
            "format": "study-decks",
            "version": 1,
            "pack": {"id": "b333", "name": "High-Frequency 333"},
            "words": [{"word": "abate", "senses": [{"definition": "Become less intense."}]}]
        }"#;
        let mut lib = VocabularyLibrary::new();
        lib.import_enhanced_json(canonical_pack.as_bytes(), ImportMode::Merge, 1_700_000_000)
            .expect("import canonical study pack");
        assert_eq!(lib.decks().len(), BUILTIN_DECKS.len());
        assert_eq!(lib.words()[0].deck_id, "b333");
        assert_eq!(lib.words()[0].dictionary_id, "study-decks");

        let huge_def = "x".repeat(16_001);
        let bad_def = format!(
            r#"{{"format":"study-decks","version":1,"pack":{{"id":"b333","name":"B"}},"words":[{{"word":"big","senses":[{{"definition":"{huge_def}"}}]}}]}}"#
        );
        assert!(
            lib.import_enhanced_json(bad_def.as_bytes(), ImportMode::Merge, 1_700_000_000)
                .is_err()
        );

        let huge_pack_id = "d".repeat(125);
        let bad_deck_id = format!(
            r#"{{"format":"study-decks","version":1,"pack":{{"id":"{huge_pack_id}","name":"Long"}},"words":[]}}"#
        );
        assert!(
            lib.import_enhanced_json(bad_deck_id.as_bytes(), ImportMode::Merge, 1_700_000_000)
                .is_err()
        );

        // Near-capacity atomicity for install_study_deck and overlapping ImportMode::Merge.
        let mut full_lib = VocabularyLibrary::new();
        full_lib
            .words
            .extend((0..MAX_VOCAB_WORDS - 1).map(|i| VocabularyWord {
                id: format!("id-{i}"),
                word: format!("word{i}"),
                definition: "Def.".to_owned(),
                dictionary_id: "test".to_owned(),
                context: String::new(),
                source_path: String::new(),
                page: 0,
                deck_id: "ws1".to_owned(),
                deck_ids: vec!["ws1".to_owned()],
                srs: CardState::new_at(1_700_000_000),
                added_time: 1_700_000_000,
                legacy_box: 0,
                legacy_ease: 2.5,
                rich: VocabRichMeta::default(),
            }));

        let tmp_dir = std::env::temp_dir().join(format!(
            "ecclesia_vocab_atomic_test_{}_{}",
            std::process::id(),
            anchor::new_id()
        ));
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");
        let pack_json = r#"{
            "format": "study-decks",
            "version": 1,
            "pack": {"id": "b333", "name": "High-Frequency 333"},
            "words": [
                {"word": "word0", "senses": [{"definition": "Existing word."}]},
                {"word": "freshone", "senses": [{"definition": "New 1."}]},
                {"word": "freshtwo", "senses": [{"definition": "New 2."}]}
            ]
        }"#;
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(pack_json.as_bytes()).expect("gz write");
        std::fs::write(
            tmp_dir.join("b333.vocab.json.gz"),
            gz.finish().expect("gz finish"),
        )
        .expect("write pack");

        let install_res = full_lib.install_study_deck(
            &tmp_dir,
            "b333",
            study_decks::InstallBatchMode::All,
            1_700_000_000,
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(install_res.is_err(), "exceeding MAX_VOCAB_WORDS must error");
        assert_eq!(full_lib.words().len(), MAX_VOCAB_WORDS - 1);
        assert!(
            !full_lib.words()[0].in_deck("b333"),
            "failed install_study_deck must not mutate existing words"
        );

        // Merging an overlapping backup with 2 existing words + 1 genuinely new word succeeds at cap.
        let overlap_backup = r#"{
            "format": "ecclesia-vocabulary",
            "version": 1,
            "decks": [],
            "words": [
                {"id": "b-0", "word": "word0", "definition": "Def.", "dictionaryId": "test", "deckId": "ws1"},
                {"id": "b-1", "word": "word1", "definition": "Def.", "dictionaryId": "test", "deckId": "ws1"},
                {"id": "b-new", "word": "brandnew", "definition": "Fits at cap.", "dictionaryId": "test", "deckId": "ws1"}
            ]
        }"#;
        let merged = full_lib
            .import_enhanced_json(overlap_backup.as_bytes(), ImportMode::Merge, 1_700_000_010)
            .expect("overlapping merge within capacity should succeed");
        assert_eq!(merged, 3);
        assert_eq!(full_lib.words().len(), MAX_VOCAB_WORDS);
    }

    #[test]
    fn failed_load_guard_refuses_save_and_preserves_existing_store_cards() {
        let mut initial = VocabularyLibrary::new();
        let id1 = initial
            .add(
                NewVocabularyWord {
                    word: "ephemeral",
                    definition: "Lasting for a very short time.",
                    dictionary_id: "dict",
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 1");
        let id2 = initial
            .add(
                NewVocabularyWord {
                    word: "ubiquitous",
                    definition: "Present everywhere.",
                    dictionary_id: "dict",
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add 2");

        let mut conn = Connection::open_in_memory().expect("sqlite");
        conn.execute_batch(
            "CREATE TABLE file (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE) STRICT;",
        )
        .expect("file table");
        {
            let tx = conn.transaction().expect("tx seed");
            initial.save_to_store(&tx).expect("seed save");
            tx.commit().expect("commit seed");
        }

        // Simulate a failed load: an empty library marked load-failed must refuse to overwrite.
        let mut failed = VocabularyLibrary::new();
        failed.mark_load_failed();
        assert!(failed.is_load_failed());
        {
            let tx = conn.transaction().expect("tx failed");
            let err = failed.save_to_store(&tx);
            assert!(
                matches!(err, Err(VocabError::Invalid(_))),
                "load-failed library must refuse to save over existing store"
            );
            tx.commit().expect("commit noop");
        }

        let after_failed = VocabularyLibrary::load_from_store(&conn).expect("reload");
        assert_eq!(after_failed.words().len(), 2);
        assert!(after_failed.find(&id1).is_some());
        assert!(after_failed.find(&id2).is_some());

        // Even an unloaded library that was never loaded from SQLite must not wipe existing rows
        // when saving a newly added word.
        let mut unloaded = VocabularyLibrary::new();
        let id3 = unloaded
            .add(
                NewVocabularyWord {
                    word: "lucid",
                    definition: "Expressed clearly.",
                    dictionary_id: "dict",
                    ..NewVocabularyWord::default()
                },
                1_700_000_010,
            )
            .expect("add 3");
        {
            let tx = conn.transaction().expect("tx unloaded");
            unloaded.save_to_store(&tx).expect("save unloaded");
            tx.commit().expect("commit unloaded");
        }

        let after_unloaded = VocabularyLibrary::load_from_store(&conn).expect("reload 2");
        assert_eq!(
            after_unloaded.words().len(),
            3,
            "unloaded library save must preserve pre-existing cards in SQLite"
        );
        assert!(after_unloaded.find(&id1).is_some());
        assert!(after_unloaded.find(&id2).is_some());
        assert!(after_unloaded.find(&id3).is_some());
    }
}
