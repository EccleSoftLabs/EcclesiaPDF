//! Portable dictionary word bookmarks, familiarity mastery levels, and installed EDP inventory.
//!
//! Stores user-bookmarked dictionary words and 1-5 familiarity ratings in a single
//! portable, human-readable JSON file (`dictionary_bookmarks.json`) that can be backed up, synced
//! across machines, and merged cleanly without overwriting newer notes.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use thiserror::Error;

use super::edp::{EdpReader, lookup_edp};
use super::index::{DictError, MAX_LOOKUP_RESULTS, OfflineMeaning};
use super::normalize::word_key;

/// Current portable dictionary bookmark JSON schema version.
pub const BOOKMARK_SCHEMA_VERSION: u32 = 1;

/// Default filename used inside the user's chosen dictionary backup folder.
pub const BOOKMARKS_FILE_NAME: &str = "dictionary_bookmarks.json";

/// Minimum familiarity rating (1 = New).
pub const MIN_FAMILIARITY: u8 = 1;

/// Maximum familiarity rating (5 = Known / Mastered).
pub const MAX_FAMILIARITY: u8 = 5;

/// Errors produced when loading, saving, exporting, or merging dictionary bookmarks.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BookmarkError {
    /// Filesystem I/O failure while reading or atomically writing a bookmark file.
    #[error("dictionary bookmark i/o error: {0}")]
    Io(#[from] io::Error),
    /// JSON parsing or serialization failure.
    #[error("dictionary bookmark json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Bookmark file schema was malformed or from an unsupported newer version.
    #[error("invalid dictionary bookmark format: {0}")]
    InvalidFormat(String),
}

const _: () = {
    const fn assert_error_traits<T: std::error::Error + Send + Sync + 'static>() {}
    assert_error_traits::<BookmarkError>();
};

/// Result of toggling a word bookmark in [`DictionaryBookmarkStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BookmarkToggle {
    /// Word was added to the saved bookmarks list.
    Added,
    /// Word was already bookmarked and has now been removed.
    Removed,
}

/// Summary returned after importing and merging an external bookmark backup file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// New bookmarked words added from the backup.
    pub added: usize,
    /// Existing bookmarked words updated with newer metadata or notes.
    pub updated: usize,
    /// Existing bookmarked words left unchanged because local data was equal or newer.
    pub unchanged: usize,
    /// Familiarity entries merged from the backup.
    pub familiarity_merged: usize,
}

/// One bookmarked dictionary word stored in portable JSON format.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DictionaryBookmark {
    /// Normalized lookup key (`word_key(&headword)`).
    pub key: String,
    /// Original display headword.
    pub headword: String,
    /// Part of speech summary (e.g. `"noun"`, `"adjective"`).
    pub part_of_speech: String,
    /// Primary definition snapshot saved when bookmarked.
    pub definition: String,
    /// Comma- or newline-separated synonyms snapshot.
    pub synonyms: String,
    /// Comma- or newline-separated antonyms snapshot.
    pub antonyms: String,
    /// Phonetic transcription (IPA).
    pub phonetic: String,
    /// Etymology summary snapshot.
    pub etymology: String,
    /// Source dictionary display title.
    pub dictionary: String,
    /// Optional document title where the word was encountered.
    pub source_document: String,
    /// Optional 1-based page number where the word was encountered.
    pub source_page: Option<u32>,
    /// Optional surrounding sentence captured from the document.
    pub context_sentence: String,
    /// User's personal study note on this word.
    pub note: String,
    /// Familiarity mastery level from `1` (New) to `5` (Known).
    pub familiarity: u8,
    /// Unix timestamp in seconds when first bookmarked.
    pub created_at: i64,
    /// Unix timestamp in seconds of the most recent update.
    pub updated_at: i64,
}

fn norm_key(word: &str) -> String {
    word_key(word).unwrap_or_default()
}

impl DictionaryBookmark {
    /// Constructs a portable bookmark snapshot from a live [`OfflineMeaning`].
    #[must_use]
    pub fn from_meaning(meaning: &OfflineMeaning, now_secs: i64) -> Self {
        let headword = meaning.headword.trim().to_owned();
        Self {
            key: norm_key(&headword),
            headword,
            part_of_speech: meaning.part_of_speech.clone(),
            definition: meaning.definition.clone(),
            synonyms: meaning.synonyms.clone(),
            antonyms: meaning.antonyms.clone(),
            phonetic: meaning.phonetic.clone(),
            etymology: meaning.etymology.clone(),
            dictionary: meaning.dictionary.clone(),
            source_document: String::new(),
            source_page: None,
            context_sentence: String::new(),
            note: String::new(),
            familiarity: MIN_FAMILIARITY,
            created_at: now_secs,
            updated_at: now_secs,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "key": self.key,
            "headword": self.headword,
            "part_of_speech": self.part_of_speech,
            "definition": self.definition,
            "synonyms": self.synonyms,
            "antonyms": self.antonyms,
            "phonetic": self.phonetic,
            "etymology": self.etymology,
            "dictionary": self.dictionary,
            "source_document": self.source_document,
            "source_page": self.source_page,
            "context_sentence": self.context_sentence,
            "note": self.note,
            "familiarity": self.familiarity.clamp(MIN_FAMILIARITY, MAX_FAMILIARITY),
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }

    fn from_json(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let headword = str_field(obj, "headword");
        let raw_key = str_field(obj, "key");
        let key = if raw_key.is_empty() {
            norm_key(&headword)
        } else {
            norm_key(&raw_key)
        };
        if key.is_empty() {
            return None;
        }
        let display = if headword.is_empty() {
            key.clone()
        } else {
            headword
        };
        let fam = obj
            .get("familiarity")
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(MIN_FAMILIARITY)
            .clamp(MIN_FAMILIARITY, MAX_FAMILIARITY);
        let source_page = obj
            .get("source_page")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        Some(Self {
            key,
            headword: display,
            part_of_speech: str_field(obj, "part_of_speech"),
            definition: str_field(obj, "definition"),
            synonyms: str_field(obj, "synonyms"),
            antonyms: str_field(obj, "antonyms"),
            phonetic: str_field(obj, "phonetic"),
            etymology: str_field(obj, "etymology"),
            dictionary: str_field(obj, "dictionary"),
            source_document: str_field(obj, "source_document"),
            source_page,
            context_sentence: str_field(obj, "context_sentence"),
            note: str_field(obj, "note"),
            familiarity: fam,
            created_at: obj.get("created_at").and_then(Value::as_i64).unwrap_or(0),
            updated_at: obj.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
        })
    }
}

/// Portable store for bookmarked dictionary words and word familiarity ratings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DictionaryBookmarkStore {
    bookmarks: BTreeMap<String, DictionaryBookmark>,
    familiarity: BTreeMap<String, u8>,
    updated_at: i64,
}

impl DictionaryBookmarkStore {
    /// Creates an empty bookmark store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of saved word bookmarks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bookmarks.len()
    }

    /// Returns `true` if no words are bookmarked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bookmarks.is_empty()
    }

    /// Returns `true` when `word` is currently bookmarked.
    #[must_use]
    pub fn is_bookmarked(&self, word: &str) -> bool {
        let key = norm_key(word);
        !key.is_empty() && self.bookmarks.contains_key(&key)
    }

    /// Looks up a saved bookmark by word (case- and punctuation-insensitive).
    #[must_use]
    pub fn get(&self, word: &str) -> Option<&DictionaryBookmark> {
        let key = norm_key(word);
        self.bookmarks.get(&key)
    }

    /// Returns all saved bookmarks ordered most-recently-updated first.
    #[must_use]
    pub fn list_recent(&self) -> Vec<&DictionaryBookmark> {
        let mut items: Vec<&DictionaryBookmark> = self.bookmarks.values().collect();
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.headword.cmp(&b.headword))
        });
        items
    }

    /// Adds or removes a bookmark for `bookmark.headword`.
    pub fn toggle(&mut self, mut bookmark: DictionaryBookmark, now_secs: i64) -> BookmarkToggle {
        let key = norm_key(&bookmark.headword);
        if key.is_empty() {
            return BookmarkToggle::Removed;
        }
        if self.bookmarks.remove(&key).is_some() {
            self.updated_at = now_secs;
            return BookmarkToggle::Removed;
        }
        bookmark.key = key.clone();
        if let Some(&fam) = self.familiarity.get(&key) {
            bookmark.familiarity = fam;
        } else {
            bookmark.familiarity = bookmark.familiarity.clamp(MIN_FAMILIARITY, MAX_FAMILIARITY);
            self.familiarity.insert(key.clone(), bookmark.familiarity);
        }
        if bookmark.created_at == 0 {
            bookmark.created_at = now_secs;
        }
        bookmark.updated_at = now_secs;
        self.bookmarks.insert(key, bookmark);
        self.updated_at = now_secs;
        BookmarkToggle::Added
    }

    /// Removes a bookmarked word if present. Returns `true` if removed.
    pub fn remove(&mut self, word: &str, now_secs: i64) -> bool {
        let key = norm_key(word);
        if self.bookmarks.remove(&key).is_some() {
            self.updated_at = now_secs;
            true
        } else {
            false
        }
    }

    /// Updates the personal note attached to an existing bookmarked word.
    pub fn set_note(&mut self, word: &str, note: &str, now_secs: i64) -> bool {
        let key = norm_key(word);
        if let Some(entry) = self.bookmarks.get_mut(&key) {
            entry.note = note.to_owned();
            entry.updated_at = now_secs;
            self.updated_at = now_secs;
            true
        } else {
            false
        }
    }

    /// Returns the explicitly stored familiarity level (`1..=5`) for `word`, if any, in O(1).
    #[must_use]
    pub fn explicit_familiarity(&self, word: &str) -> Option<u8> {
        let key = norm_key(word);
        if key.is_empty() {
            return None;
        }
        self.familiarity
            .get(&key)
            .copied()
            .or_else(|| self.bookmarks.get(&key).map(|b| b.familiarity))
            .map(|level| level.clamp(MIN_FAMILIARITY, MAX_FAMILIARITY))
    }

    /// Returns the stored familiarity rating (`1..=5`), defaulting to `1` (New).
    #[must_use]
    pub fn familiarity(&self, word: &str) -> u8 {
        self.explicit_familiarity(word).unwrap_or(MIN_FAMILIARITY)
    }

    /// Returns all stored familiarity entries as `(normalized_key, level)` pairs.
    pub fn familiarity_entries(&self) -> impl Iterator<Item = (&str, u8)> {
        self.familiarity.iter().map(|(k, &v)| (k.as_str(), v))
    }

    /// Persists a familiarity mastery level (`1..=5`) for `word`.
    pub fn set_familiarity(&mut self, word: &str, level: u8, now_secs: i64) {
        let key = norm_key(word);
        if key.is_empty() {
            return;
        }
        let clamped = level.clamp(MIN_FAMILIARITY, MAX_FAMILIARITY);
        self.familiarity.insert(key.clone(), clamped);
        if let Some(entry) = self.bookmarks.get_mut(&key) {
            entry.familiarity = clamped;
            entry.updated_at = now_secs;
        }
        self.updated_at = now_secs;
    }

    /// Serializes the full store to pretty-printed portable JSON.
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError::Json`] if serialization fails.
    pub fn to_json_pretty(&self) -> Result<String, BookmarkError> {
        let mut fam_map = Map::new();
        for (k, v) in &self.familiarity {
            fam_map.insert(k.clone(), json!(v));
        }
        let items: Vec<Value> = self
            .list_recent()
            .into_iter()
            .map(DictionaryBookmark::to_json)
            .collect();
        let doc = json!({
            "app": "EcclesiaPDF",
            "version": BOOKMARK_SCHEMA_VERSION,
            "updated_at": self.updated_at,
            "bookmarks": items,
            "familiarity": Value::Object(fam_map),
        });
        Ok(serde_json::to_string_pretty(&doc)?)
    }

    /// Parses a portable JSON bookmark backup string.
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError::Json`] or [`BookmarkError::InvalidFormat`] on malformed input.
    pub fn from_json_str(raw: &str) -> Result<Self, BookmarkError> {
        let root: Value = serde_json::from_str(raw)?;
        let obj = root.as_object().ok_or_else(|| {
            BookmarkError::InvalidFormat("root value must be a JSON object".to_owned())
        })?;
        let version = obj
            .get("version")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(BOOKMARK_SCHEMA_VERSION));
        if version > u64::from(BOOKMARK_SCHEMA_VERSION) {
            return Err(BookmarkError::InvalidFormat(format!(
                "unsupported bookmark backup version {version}"
            )));
        }

        let mut store = Self {
            updated_at: obj.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
            ..Self::default()
        };

        if let Some(fam_obj) = obj.get("familiarity").and_then(Value::as_object) {
            for (k, v) in fam_obj {
                let norm = norm_key(k);
                if !norm.is_empty()
                    && let Some(n) = v.as_u64().and_then(|n| u8::try_from(n).ok())
                {
                    store
                        .familiarity
                        .insert(norm, n.clamp(MIN_FAMILIARITY, MAX_FAMILIARITY));
                }
            }
        }

        if let Some(arr) = obj.get("bookmarks").and_then(Value::as_array) {
            for item in arr {
                if let Some(bm) = DictionaryBookmark::from_json(item) {
                    store
                        .familiarity
                        .entry(bm.key.clone())
                        .or_insert(bm.familiarity);
                    store.bookmarks.insert(bm.key.clone(), bm);
                }
            }
        }

        Ok(store)
    }

    /// Loads the bookmark store from `path`, returning an empty store if the file does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError`] if reading or parsing an existing file fails.
    pub fn load_from_file(path: &Path) -> Result<Self, BookmarkError> {
        match fs::read_to_string(path) {
            Ok(raw) => Self::from_json_str(&raw),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::new()),
            Err(err) => Err(BookmarkError::Io(err)),
        }
    }

    /// Atomically writes the bookmark store to `path` (creating parent directories as needed).
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError`] if directory creation, serialization, or file rename fails.
    pub fn save_to_file(&self, path: &Path) -> Result<(), BookmarkError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let body = self.to_json_pretty()?;
        let tmp = path.with_extension("json.tmp");
        {
            let mut file = File::create(&tmp)?;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
        }
        if fs::rename(&tmp, path).is_err() {
            fs::copy(&tmp, path)?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }

    /// Exports a portable backup snapshot to `dest_path` for transfer to another machine.
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError`] if writing the backup file fails.
    pub fn export_backup(&self, dest_path: &Path) -> Result<(), BookmarkError> {
        self.save_to_file(dest_path)
    }

    /// Imports and merges an external backup file into this store without losing newer local edits.
    ///
    /// # Errors
    ///
    /// Returns [`BookmarkError`] if the backup file cannot be read or parsed.
    pub fn import_merge_file(&mut self, src_path: &Path) -> Result<ImportReport, BookmarkError> {
        let raw = fs::read_to_string(src_path)?;
        let incoming = Self::from_json_str(&raw)?;
        Ok(self.merge_from(incoming))
    }

    /// Merges another [`DictionaryBookmarkStore`] into `self`, preferring newer timestamps.
    pub fn merge_from(&mut self, incoming: Self) -> ImportReport {
        let mut report = ImportReport::default();
        for (key, level) in incoming.familiarity {
            match self.familiarity.get(&key).copied() {
                None => {
                    self.familiarity.insert(key, level);
                    report.familiarity_merged += 1;
                }
                Some(existing) if level > existing => {
                    self.familiarity.insert(key, level);
                    report.familiarity_merged += 1;
                }
                Some(_) => {}
            }
        }
        for (key, bm) in incoming.bookmarks {
            match self.bookmarks.get(&key) {
                None => {
                    self.bookmarks.insert(key, bm);
                    report.added += 1;
                }
                Some(existing) if bm.updated_at > existing.updated_at => {
                    self.bookmarks.insert(key, bm);
                    report.updated += 1;
                }
                Some(_) => {
                    report.unchanged += 1;
                }
            }
        }
        if incoming.updated_at > self.updated_at {
            self.updated_at = incoming.updated_at;
        }
        report
    }
}

/// Summary metadata for one installed `.edp` pack discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledEdpInfo {
    /// Stable pack identifier (e.g. `"kaikki-full-english"`).
    pub id: String,
    /// Human-readable pack title.
    pub title: String,
    /// Language or bilingual pair tag (e.g. `"en"`, `"en-de"`).
    pub language: String,
    /// License notice recorded in the pack header.
    pub license: String,
    /// Total dictionary entries indexed in the pack.
    pub entry_count: u64,
    /// Unique headwords indexed in the pack.
    pub headword_count: u64,
    /// Size of the `.edp` file on disk in bytes.
    pub file_bytes: u64,
    /// Full filesystem path to the `.edp` pack.
    pub path: PathBuf,
}

/// Scans `dir` (and an optional `installed/` subdirectory) for valid `.edp` packs.
#[must_use]
pub fn scan_edp_directory(dir: &Path) -> Vec<InstalledEdpInfo> {
    let mut candidate_dirs = vec![dir.to_path_buf()];
    let nested = dir.join("installed");
    if nested.is_dir() {
        candidate_dirs.push(nested);
    }

    let mut seen_paths = HashSet::new();
    let mut packs = Vec::new();
    for folder in candidate_dirs {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_edp = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("edp"));
            if !is_edp || !seen_paths.insert(path.clone()) {
                continue;
            }
            let file_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if let Ok(reader) = EdpReader::open(&path) {
                let meta = reader.metadata();
                packs.push(InstalledEdpInfo {
                    id: meta.id.clone(),
                    title: meta.title.clone(),
                    language: meta.language.clone(),
                    license: meta.license.clone(),
                    entry_count: meta.entry_count,
                    headword_count: meta.headword_count,
                    file_bytes,
                    path,
                });
            }
        }
    }
    packs.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
    packs
}

/// Queries all enabled `.edp` packs inside `edp_dir` (including `edp_dir/installed/`).
///
/// # Errors
///
/// Returns [`DictError`] only if no results were produced and at least one enabled pack failed.
pub fn lookup_edp_dir_filtered(
    edp_dir: &Path,
    word: &str,
    disabled_pack_ids: &[String],
) -> Result<Vec<OfflineMeaning>, DictError> {
    let installed = scan_edp_directory(edp_dir);
    let mut out = Vec::new();
    let mut last_error: Option<String> = None;

    for info in installed {
        if disabled_pack_ids
            .iter()
            .any(|disabled| disabled.eq_ignore_ascii_case(&info.id))
        {
            continue;
        }
        if out.len() >= MAX_LOOKUP_RESULTS {
            break;
        }
        match lookup_edp(&info.path, word) {
            Ok(meanings) => {
                for meaning in meanings {
                    if out.len() >= MAX_LOOKUP_RESULTS {
                        break;
                    }
                    let dup = out.iter().any(|existing: &OfflineMeaning| {
                        existing.dictionary_id == meaning.dictionary_id
                            && existing.headword == meaning.headword
                            && existing.part_of_speech == meaning.part_of_speech
                            && existing.definition == meaning.definition
                    });
                    if !dup {
                        out.push(meaning);
                    }
                }
            }
            Err(err) => {
                last_error = Some(err.to_string());
            }
        }
    }
    if out.is_empty()
        && let Some(msg) = last_error
    {
        return Err(DictError::Malformed(msg));
    }
    Ok(out)
}

fn str_field(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_path(name: &str) -> PathBuf {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!(
                "ecclesia-dict-bookmarks-test-{}-{n}",
                std::process::id()
            ))
            .join(name)
    }

    #[test]
    fn toggle_save_load_and_merge_portable_bookmarks() {
        let mut store = DictionaryBookmarkStore::new();
        let meaning = OfflineMeaning {
            headword: "Epistemology".to_owned(),
            part_of_speech: "noun".to_owned(),
            definition: "The branch of philosophy studying knowledge.".to_owned(),
            synonyms: "gnosiology, theory of knowledge".to_owned(),
            antonyms: "dogmatism".to_owned(),
            phonetic: "/ɪˌpɪs.təˈmɑː.lə.dʒi/".to_owned(),
            etymology: "Greek episteme + -logia".to_owned(),
            dictionary: "Wiktionary Full".to_owned(),
            ..OfflineMeaning::default()
        };

        let bm = DictionaryBookmark::from_meaning(&meaning, 100);
        assert_eq!(store.toggle(bm.clone(), 100), BookmarkToggle::Added);
        assert!(store.is_bookmarked("epistemology"));
        assert_eq!(store.len(), 1);
        store.set_familiarity("epistemology", 4, 110);
        assert_eq!(store.familiarity("Epistemology"), 4);

        let path = temp_path(BOOKMARKS_FILE_NAME);
        store.save_to_file(&path).expect("save portable bookmarks");

        let loaded = DictionaryBookmarkStore::load_from_file(&path).expect("load bookmarks");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.familiarity("epistemology"), 4);
        assert_eq!(
            loaded.get("epistemology").expect("saved entry").definition,
            meaning.definition
        );

        // Cross-system import merge keeps newer notes and adds missing words.
        let mut other = DictionaryBookmarkStore::new();
        let mut updated_bm = DictionaryBookmark::from_meaning(&meaning, 200);
        updated_bm.note = "Reviewed on laptop".to_owned();
        other.toggle(updated_bm, 200);
        let second = OfflineMeaning {
            headword: "Laconic".to_owned(),
            definition: "Using very few words.".to_owned(),
            ..OfflineMeaning::default()
        };
        other.toggle(DictionaryBookmark::from_meaning(&second, 210), 210);
        let backup = temp_path("transfer_backup.json");
        other.export_backup(&backup).expect("export backup");

        let mut merged = loaded;
        let report = merged.import_merge_file(&backup).expect("import merge");
        assert_eq!(report.added, 1);
        assert_eq!(report.updated, 1);
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged.get("epistemology").expect("updated").note,
            "Reviewed on laptop"
        );
        assert_eq!(merged.toggle(bm, 300), BookmarkToggle::Removed);
        assert!(!merged.is_bookmarked("epistemology"));

        let _ = fs::remove_dir_all(path.parent().expect("tmp parent"));
        let _ = fs::remove_dir_all(backup.parent().expect("tmp parent"));
    }

    #[test]
    fn missing_bookmark_file_returns_empty_store() {
        let missing = temp_path("does_not_exist.json");
        let store = DictionaryBookmarkStore::load_from_file(&missing).expect("missing is ok");
        assert!(store.is_empty());
    }

    #[test]
    fn explicit_familiarity_handles_unseen_unicode_and_bookmark_fallback() {
        let mut store = DictionaryBookmarkStore::new();
        assert_eq!(store.explicit_familiarity("unseen"), None);
        assert_eq!(store.explicit_familiarity("..."), None);
        assert_eq!(store.familiarity("unseen"), MIN_FAMILIARITY);

        // Word stored in familiarity map is found across Unicode case and punctuation.
        store.set_familiarity("café", 4, 100);
        assert_eq!(store.explicit_familiarity("  (CAFÉ). "), Some(4));
        assert_eq!(store.explicit_familiarity("café"), Some(4));

        // Word present only in bookmarks falls back to bookmark familiarity and clamps into 1..=5.
        let key = norm_key("naïve");
        store.bookmarks.insert(
            key.clone(),
            DictionaryBookmark {
                key,
                headword: "naïve".to_owned(),
                familiarity: 9,
                ..DictionaryBookmark::default()
            },
        );
        assert_eq!(
            store.explicit_familiarity("\"NAÏVE!\""),
            Some(MAX_FAMILIARITY)
        );
        assert_eq!(store.familiarity("naïve"), MAX_FAMILIARITY);
    }
}
