//! Offline loader and directory scanner for built-in `.vocab.json.gz` study deck packs.
//!
//! Reads the 11 bundled academic vocabulary decks and extracts their full linguistic metadata:
//! IPA transcriptions, phonetic respelling, syllable hyphenation, mnemonics, etymology, example
//! sentences, synonyms, antonyms, derived word families, cross-deck overlap counts, and
//! everyday-word lexical upgrade triggers.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde_json::Value;

use super::{
    BUILTIN_DECKS, MAX_VOCAB_BYTES, MAX_VOCAB_WORDS, VocabError, VocabRichMeta, WordUpgradeTrigger,
    clean_word, same_word,
};

/// Environment variable overriding the study-deck vocabulary pack directory.
const STUDY_DECKS_ENV_VAR: &str = "ECCLESIA_STUDY_DECKS_DIR";

/// Relative subdirectory under the application, app-data, or dictionary root containing study packs.
const STUDY_DECKS_SUBDIR: &str = "study-decks";

/// Selection policy when installing words from a `.vocab.json.gz` study deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallBatchMode {
    /// Install every word in the deck.
    All,
    /// Install the top `n` highest-yield words ranked by cross-deck overlap and study richness.
    TopHighYield(usize),
    /// Install the next `n` words from the deck that are not yet attached to that deck.
    NextBatch(usize),
}

/// Summary counts returned after installing a vocabulary study deck.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallDeckReport {
    /// Number of brand-new words added to the library.
    pub added: usize,
    /// Number of existing words updated or linked to the deck.
    pub updated: usize,
    /// Total valid word entries present in the source study deck pack.
    pub total_in_deck: usize,
}

/// Availability and richness summary for one of the 11 built-in vocabulary study decks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudyDeckSummary {
    /// Stable deck id (e.g. `"b333"`).
    pub id: &'static str,
    /// Display name (e.g. `"High-Frequency 333"`).
    pub name: &'static str,
    /// Short deck description.
    pub description: &'static str,
    /// Total valid word entries parsed from the deck pack (`0` when unavailable).
    pub word_count: usize,
    /// Number of word entries in the deck with a non-empty mnemonic.
    pub mnemonic_count: usize,
    /// Number of word entries in the deck with at least one upgrade trigger.
    pub trigger_count: usize,
    /// Whether the deck pack exists in the scanned directory and parsed cleanly.
    pub available: bool,
}

/// One parsed word entry from a `.vocab.json[.gz]` study deck pack.
#[derive(Debug, Clone, PartialEq)]
pub struct StudyWordEntry {
    /// Cleaned headword (e.g. `"aberrant"`).
    pub word: String,
    /// Primary plain-text definition taken from the first defined sense.
    pub definition: String,
    /// Rich linguistic and study metadata parsed from the pack entry.
    pub rich: VocabRichMeta,
}

/// Locates the study-deck `.vocab.json.gz` directory, checking `dict_dir` (and its parent/sibling
/// `study-decks` folders), `ECCLESIA_STUDY_DECKS_DIR`, exe-adjacent folders, app-data folders,
/// and the current working directory.
#[must_use]
pub fn study_decks_dir_from(dict_dir: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(18);

    if let Some(dir) = dict_dir {
        candidates.push(dir.to_path_buf());
        candidates.push(dir.join(STUDY_DECKS_SUBDIR));
        for ancestor in dir.ancestors().skip(1).take(2) {
            candidates.push(ancestor.join(STUDY_DECKS_SUBDIR));
            candidates.push(ancestor.join("Dictionaries").join(STUDY_DECKS_SUBDIR));
        }
    }

    if let Some(env_dir) = std::env::var_os(STUDY_DECKS_ENV_VAR)
        && !env_dir.is_empty()
    {
        let env_path = PathBuf::from(env_dir);
        candidates.push(env_path.clone());
        candidates.push(env_path.join(STUDY_DECKS_SUBDIR));
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join(STUDY_DECKS_SUBDIR));
        candidates.push(exe_dir.join("Dictionaries").join(STUDY_DECKS_SUBDIR));
        if let Some(parent) = exe_dir.parent() {
            candidates.push(parent.join("Dictionaries").join(STUDY_DECKS_SUBDIR));
            if let Some(grandparent) = parent.parent() {
                candidates.push(grandparent.join("Dictionaries").join(STUDY_DECKS_SUBDIR));
            }
        }
    }

    for env_key in ["LOCALAPPDATA", "APPDATA", "XDG_DATA_HOME"] {
        if let Some(base) = std::env::var_os(env_key)
            && !base.is_empty()
        {
            candidates.push(
                PathBuf::from(base)
                    .join("EcclesiaPDF")
                    .join("Dictionaries")
                    .join(STUDY_DECKS_SUBDIR),
            );
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("Dictionaries").join(STUDY_DECKS_SUBDIR));
        candidates.push(
            cwd.join("EcclesiaPDF")
                .join("Dictionaries")
                .join(STUDY_DECKS_SUBDIR),
        );
    }

    candidates.into_iter().find(|dir| is_study_decks_dir(dir))
}

/// Locates the default directory containing `.vocab.json.gz` study deck packs, if present on disk.
#[must_use]
pub fn default_study_decks_dir() -> Option<PathBuf> {
    study_decks_dir_from(None)
}

/// Scans `dir` and returns availability and metadata summaries for all 11 [`BUILTIN_DECKS`].
///
/// Missing or unreadable pack files are reported with `available: false` and zero counts rather
/// than failing the entire scan.
#[must_use]
pub fn scan_study_decks_dir(dir: &Path) -> Vec<StudyDeckSummary> {
    BUILTIN_DECKS
        .iter()
        .map(|info| match load_study_deck_pack(dir, info.id) {
            Ok(entries) => {
                let word_count = entries.len();
                let mnemonic_count = entries
                    .iter()
                    .filter(|e| !e.rich.mnemonic.is_empty())
                    .count();
                let trigger_count = entries
                    .iter()
                    .filter(|e| !e.rich.triggers.is_empty())
                    .count();
                StudyDeckSummary {
                    id: info.id,
                    name: info.name,
                    description: info.description,
                    word_count,
                    mnemonic_count,
                    trigger_count,
                    available: true,
                }
            }
            Err(_) => StudyDeckSummary {
                id: info.id,
                name: info.name,
                description: info.description,
                word_count: 0,
                mnemonic_count: 0,
                trigger_count: 0,
                available: false,
            },
        })
        .collect()
}

/// Loads and parses all rich word entries from `<deck_id>.vocab.json.gz` (or `.vocab.json`) in `dir`.
///
/// # Errors
///
/// Returns [`VocabError::Invalid`] if `deck_id` is invalid, the JSON schema is unsupported, or
/// size limits are exceeded; returns [`VocabError::Io`] if the pack file cannot be read or
/// decompressed.
pub fn load_study_deck_pack(dir: &Path, deck_id: &str) -> Result<Vec<StudyWordEntry>, VocabError> {
    if deck_id.is_empty() || deck_id.len() > 128 || deck_id.contains(['/', '\\', '.', '\0']) {
        return Err(VocabError::Invalid(format!("invalid deck id: {deck_id}")));
    }

    let gz_path = dir.join(format!("{deck_id}.vocab.json.gz"));
    let plain_path = dir.join(format!("{deck_id}.vocab.json"));
    let path = if gz_path.is_file() || !plain_path.is_file() {
        gz_path
    } else {
        plain_path
    };

    let mut file = File::open(&path)?;
    let mut raw = Vec::new();
    file.by_ref()
        .take(MAX_VOCAB_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.is_empty() || raw.len() > MAX_VOCAB_BYTES {
        return Err(VocabError::Invalid(
            "study deck vocabulary pack is empty or exceeds 64 MB".to_owned(),
        ));
    }

    parse_study_deck_bytes(&raw)
}

/// Parses raw (plain UTF-8 JSON or gzip-compressed) study deck bytes into [`StudyWordEntry`] items.
fn parse_study_deck_bytes(raw: &[u8]) -> Result<Vec<StudyWordEntry>, VocabError> {
    let unpacked = if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut dec = GzDecoder::new(raw);
        let mut buf = Vec::new();
        dec.by_ref()
            .take(MAX_VOCAB_BYTES as u64 + 1)
            .read_to_end(&mut buf)?;
        if buf.len() > MAX_VOCAB_BYTES {
            return Err(VocabError::Invalid(
                "compressed study deck vocabulary pack exceeds 64 MB".to_owned(),
            ));
        }
        buf
    } else {
        raw.to_vec()
    };

    let text = std::str::from_utf8(&unpacked)
        .map_err(|_| VocabError::Invalid("study deck pack is not valid UTF-8".to_owned()))?;
    let val: Value = serde_json::from_str(text)
        .map_err(|e| VocabError::Invalid(format!("invalid study deck JSON: {e}")))?;

    parse_study_deck_value(&val)
}

/// Parses a decoded study deck JSON root [`Value`] into [`StudyWordEntry`] items.
fn parse_study_deck_value(val: &Value) -> Result<Vec<StudyWordEntry>, VocabError> {
    if let Some(format) = val.get("format").and_then(Value::as_str)
        && !format.is_empty()
        && format != "study-decks"
        && format != "ecclesia-vocab-pack"
    {
        return Err(VocabError::Invalid(format!(
            "unsupported study deck pack format: {format}"
        )));
    }
    let Some(arr) = val.get("words").and_then(Value::as_array) else {
        return Err(VocabError::Invalid(
            "study deck pack is missing a 'words' array".to_owned(),
        ));
    };
    if arr.len() > MAX_VOCAB_WORDS {
        return Err(VocabError::Invalid(
            "study deck pack exceeds maximum word limit".to_owned(),
        ));
    }

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(entry) = parse_study_word_item(item) {
            out.push(entry);
        }
    }
    Ok(out)
}

/// Extracts a [`VocabRichMeta`] record from a single study deck word JSON object.
pub(super) fn parse_rich_meta(item: &Value) -> VocabRichMeta {
    let senses = item
        .get("senses")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let first_sense = senses.and_then(|arr| arr.first());

    let part_of_speech = extract_pos(item, first_sense);

    let ipa_us = item
        .get("ipa")
        .and_then(|ipa| ipa.get("us"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let ipa_uk = item
        .get("ipa")
        .and_then(|ipa| ipa.get("uk"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let respelling = item
        .get("respelling")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let hyphenation = extract_hyphenation(item.get("hyphenation"));
    let mnemonic = item
        .get("mnemonic")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let etymology = item
        .get("etymology")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let example = extract_example(senses);

    let mut synonyms = collect_strings(item.get("synonyms"));
    let mut antonyms = collect_strings(item.get("antonyms"));
    if let Some(sense_arr) = senses {
        for sense in sense_arr {
            for s in collect_strings(sense.get("synonyms")) {
                push_unique_ci(&mut synonyms, s);
            }
            for a in collect_strings(sense.get("antonyms")) {
                push_unique_ci(&mut antonyms, a);
            }
        }
    }

    let word_family = collect_strings(item.get("family").and_then(|f| f.get("derived")));

    let deck_overlap = item
        .get("sources")
        .and_then(Value::as_array)
        .map_or(0, |arr| u8::try_from(arr.len()).unwrap_or(u8::MAX));

    let triggers = extract_triggers(item.get("triggers"));

    VocabRichMeta {
        part_of_speech,
        ipa_us,
        ipa_uk,
        respelling,
        hyphenation,
        mnemonic,
        etymology,
        example,
        synonyms,
        antonyms,
        word_family,
        triggers,
        deck_overlap,
    }
}

/// Returns entry indices sorted in descending high-yield priority:
/// higher `deck_overlap`, presence of upgrade triggers, presence of a mnemonic, then pack order.
pub(super) fn high_yield_order(entries: &[StudyWordEntry]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..entries.len()).collect();
    indices.sort_by(|&a, &b| {
        let ea = &entries[a];
        let eb = &entries[b];
        eb.rich
            .deck_overlap
            .cmp(&ea.rich.deck_overlap)
            .then_with(|| (!eb.rich.triggers.is_empty()).cmp(&(!ea.rich.triggers.is_empty())))
            .then_with(|| (!eb.rich.mnemonic.is_empty()).cmp(&(!ea.rich.mnemonic.is_empty())))
            .then_with(|| a.cmp(&b))
    });
    indices
}

fn parse_study_word_item(item: &Value) -> Option<StudyWordEntry> {
    let raw_word = item.get("word").and_then(Value::as_str)?;
    let word = clean_word(raw_word)?;
    let definition = extract_primary_definition(
        item.get("senses")
            .and_then(Value::as_array)
            .map(Vec::as_slice),
    );
    let rich = parse_rich_meta(item);
    Some(StudyWordEntry {
        word,
        definition,
        rich,
    })
}

fn extract_primary_definition(senses: Option<&[Value]>) -> String {
    let Some(sense_arr) = senses else {
        return String::new();
    };
    for sense in sense_arr {
        if let Some(def) = sense
            .get("definition")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return def.to_owned();
        }
    }
    String::new()
}

fn extract_pos(item: &Value, first_sense: Option<&Value>) -> String {
    if let Some(pos_val) = item.get("pos") {
        if let Some(s) = pos_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
        if let Some(arr) = pos_val.as_array() {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return parts.join(", ");
            }
        }
    }
    first_sense
        .and_then(|s| s.get("pos"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

fn extract_hyphenation(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_owned();
    }
    if let Some(arr) = v.as_array() {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return parts.join("\u{00b7}");
        }
    }
    String::new()
}

fn extract_example(senses: Option<&[Value]>) -> String {
    let Some(sense_arr) = senses else {
        return String::new();
    };
    for sense in sense_arr {
        if let Some(ex) = sense
            .get("example")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return ex.to_owned();
        }
    }
    for sense in sense_arr {
        if let Some(quotes) = sense.get("quotations").and_then(Value::as_array) {
            for quote in quotes {
                if let Some(text) = quote
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return text.to_owned();
                }
            }
        }
    }
    String::new()
}

fn extract_triggers(val: Option<&Value>) -> Vec<WordUpgradeTrigger> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let everyday = item
            .get("w")
            .or_else(|| item.get("everyday"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if everyday.is_empty() {
            continue;
        }
        let gap = item
            .get("gap")
            .and_then(Value::as_f64)
            .filter(|g| g.is_finite())
            .map_or(0.0, |g| g as f32);
        out.push(WordUpgradeTrigger {
            everyday: everyday.to_owned(),
            gap,
        });
    }
    out
}

fn collect_strings(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            push_unique_ci(&mut out, s.to_owned());
        }
    }
    out
}

fn push_unique_ci(list: &mut Vec<String>, candidate: String) {
    if !list.iter().any(|existing| same_word(existing, &candidate)) {
        list.push(candidate);
    }
}

fn is_study_decks_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        entry.path().is_file()
            && (name.ends_with(".vocab.json.gz") || name.ends_with(".vocab.json"))
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;
    use crate::study::srs::Rating;
    use crate::vocabulary::{NewVocabularyWord, VocabActivity, VocabularyLibrary};

    fn sample_pack_json() -> &'static str {
        r#"{
            "format": "study-decks",
            "version": 1,
            "pack": {
                "id": "b333",
                "name": "High-Frequency 333",
                "description": "333 essential high-frequency graduate vocabulary words."
            },
            "words": [
                {
                    "word": "aberrant",
                    "pos": ["adjective", "noun"],
                    "ipa": {"us": "/əˈbɛɹ.ənt/", "uk": "/əˈbɛr.ənt/"},
                    "respelling": "uh-BER-uhnt",
                    "hyphenation": ["ab", "er", "rant"],
                    "senses": [
                        {
                            "pos": "adjective",
                            "definition": "Straying from the right or normal way.",
                            "example": "His aberrant conduct puzzled the committee."
                        },
                        {
                            "pos": "noun",
                            "definition": "A person or object that deviates from the norm."
                        }
                    ],
                    "synonyms": ["abnormal", "deviant"],
                    "antonyms": ["normal", "regular"],
                    "family": {"derived": ["aberrance", "aberration"]},
                    "mnemonic": "Ab + errant: erring away from the normal path.",
                    "etymology": "From Latin aberrans, from ab + erro.",
                    "sources": ["b333", "b800", "mg1000", "p700", "mp1000"],
                    "triggers": [
                        {"w": "abnormal", "forms": ["abnormals"], "gap": 1.12},
                        {"w": "unusual", "forms": ["unusuals"], "gap": 1.99}
                    ]
                },
                {
                    "word": "laconic",
                    "pos": ["adjective"],
                    "ipa": {"us": "/ləˈkɑn.ɪk/"},
                    "respelling": "luh-KON-ik",
                    "hyphenation": ["la", "con", "ic"],
                    "senses": [
                        {
                            "pos": "adjective",
                            "definition": "Using very few words; concise to the point of seeming rude.",
                            "quotations": [
                                {"text": "Her laconic reply settled the debate in three words."}
                            ]
                        }
                    ],
                    "synonyms": ["terse", "concise"],
                    "antonyms": ["verbose"],
                    "family": {"derived": ["laconically"]},
                    "mnemonic": "Laconia (Sparta) was famous for brief replies.",
                    "etymology": "From Greek Lakonikos.",
                    "sources": ["b333", "ws1", "b800", "mg1000", "k900", "p700"],
                    "triggers": [
                        {"w": "brief", "gap": 1.45}
                    ]
                },
                {
                    "word": "alacrity",
                    "pos": ["noun"],
                    "ipa": {"us": "/əˈlæk.ɹɪ.ti/"},
                    "respelling": "uh-LAK-ri-tee",
                    "hyphenation": ["a", "lac", "ri", "ty"],
                    "senses": [
                        {
                            "pos": "noun",
                            "definition": "Brisk and cheerful readiness.",
                            "example": "She accepted the invitation with alacrity."
                        }
                    ],
                    "synonyms": ["eagerness", "readiness"],
                    "antonyms": ["apathy"],
                    "family": {"derived": ["alacritous"]},
                    "mnemonic": "A-lack-of-grit? No, eager readiness!",
                    "etymology": "From Latin alacritas.",
                    "sources": ["b333", "ws1"],
                    "triggers": []
                },
                {
                    "word": "naïve",
                    "pos": "adjective",
                    "ipa": {"us": "/naɪˈiːv/"},
                    "respelling": "nye-EEV",
                    "hyphenation": "na·ive",
                    "senses": [
                        {
                            "pos": "adjective",
                            "definition": "Lacking worldly experience or sophistication."
                        }
                    ],
                    "synonyms": ["innocent"],
                    "antonyms": ["worldly"],
                    "family": {"derived": ["naïveté"]},
                    "mnemonic": "",
                    "etymology": "From French naive.",
                    "sources": ["b333"],
                    "triggers": []
                }
            ]
        }"#
    }

    fn write_temp_pack(dir: &Path, deck_id: &str, json_text: &str) {
        fs::create_dir_all(dir).expect("create temp dir");
        let path = dir.join(format!("{deck_id}.vocab.json.gz"));
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(json_text.as_bytes()).expect("gzip write");
        let bytes = gz.finish().expect("gzip finish");
        fs::write(path, bytes).expect("write gz pack");
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ecclesia_study_decks_test_{label}_{}_{}",
            std::process::id(),
            ecclesia_core::anchor::new_id()
        ));
        fs::create_dir_all(&dir).expect("mkdir temp");
        dir
    }

    #[test]
    fn parses_all_rich_fields_from_sample_study_deck_payload() {
        let entries =
            parse_study_deck_bytes(sample_pack_json().as_bytes()).expect("parse sample json");
        assert_eq!(entries.len(), 4);

        let aberrant = &entries[0];
        assert_eq!(aberrant.word, "aberrant");
        assert_eq!(
            aberrant.definition,
            "Straying from the right or normal way."
        );
        assert_eq!(aberrant.rich.part_of_speech, "adjective, noun");
        assert_eq!(aberrant.rich.ipa_us, "/əˈbɛɹ.ənt/");
        assert_eq!(aberrant.rich.ipa_uk, "/əˈbɛr.ənt/");
        assert_eq!(aberrant.rich.respelling, "uh-BER-uhnt");
        assert_eq!(aberrant.rich.hyphenation, "ab\u{00b7}er\u{00b7}rant");
        assert_eq!(
            aberrant.rich.example,
            "His aberrant conduct puzzled the committee."
        );
        assert_eq!(
            aberrant.rich.mnemonic,
            "Ab + errant: erring away from the normal path."
        );
        assert_eq!(
            aberrant.rich.etymology,
            "From Latin aberrans, from ab + erro."
        );
        assert_eq!(aberrant.rich.synonyms, ["abnormal", "deviant"]);
        assert_eq!(aberrant.rich.antonyms, ["normal", "regular"]);
        assert_eq!(aberrant.rich.word_family, ["aberrance", "aberration"]);
        assert_eq!(aberrant.rich.deck_overlap, 5);
        assert_eq!(aberrant.rich.triggers.len(), 2);
        assert_eq!(aberrant.rich.triggers[0].everyday, "abnormal");
        assert!((aberrant.rich.triggers[0].gap - 1.12).abs() < 1e-5);

        // Falls back to quotation text when senses[0].example is absent.
        let laconic = &entries[1];
        assert_eq!(
            laconic.rich.example,
            "Her laconic reply settled the debate in three words."
        );
        assert_eq!(laconic.rich.deck_overlap, 6);

        // Accepts string pos and string hyphenation cleanly.
        let naive = &entries[3];
        assert_eq!(naive.rich.part_of_speech, "adjective");
        assert_eq!(naive.rich.hyphenation, "na\u{00b7}ive");
    }

    #[test]
    fn install_batch_modes_top_high_yield_next_batch_and_all() {
        let dir = unique_temp_dir("batch_modes");
        write_temp_pack(&dir, "b333", sample_pack_json());

        let summaries = scan_study_decks_dir(&dir);
        assert_eq!(summaries.len(), BUILTIN_DECKS.len());
        let b333 = summaries
            .iter()
            .find(|s| s.id == "b333")
            .expect("b333 summary");
        assert!(b333.available);
        assert_eq!(b333.word_count, 4);
        assert_eq!(b333.mnemonic_count, 3);
        assert_eq!(b333.trigger_count, 2);
        let ws1 = summaries
            .iter()
            .find(|s| s.id == "ws1")
            .expect("ws1 summary");
        assert!(!ws1.available);
        assert_eq!(ws1.word_count, 0);

        // TopHighYield(2) picks laconic (overlap 6) and aberrant (overlap 5).
        let mut lib = VocabularyLibrary::new();
        let r1 = lib
            .install_study_deck(
                &dir,
                "b333",
                InstallBatchMode::TopHighYield(2),
                1_700_000_000,
            )
            .expect("top 2");
        assert_eq!(
            r1,
            InstallDeckReport {
                added: 2,
                updated: 0,
                total_in_deck: 4,
            }
        );
        let words_after_top2: Vec<&str> = lib.words().iter().map(|w| w.word.as_str()).collect();
        assert_eq!(words_after_top2, ["laconic", "aberrant"]);

        // NextBatch(1) skips already-attached words and adds alacrity (overlap 2).
        let r2 = lib
            .install_study_deck(&dir, "b333", InstallBatchMode::NextBatch(1), 1_700_000_010)
            .expect("next 1");
        assert_eq!(
            r2,
            InstallDeckReport {
                added: 1,
                updated: 0,
                total_in_deck: 4,
            }
        );
        assert_eq!(lib.words().len(), 3);
        assert_eq!(lib.words()[2].word, "alacrity");

        // All installs the remaining 1 word and updates the 3 already present.
        let r3 = lib
            .install_study_deck(&dir, "b333", InstallBatchMode::All, 1_700_000_020)
            .expect("install all");
        assert_eq!(
            r3,
            InstallDeckReport {
                added: 1,
                updated: 3,
                total_in_deck: 4,
            }
        );
        assert_eq!(lib.words().len(), 4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_upgrade_unicode_scramble_deck_stats_and_wotd() {
        let dir = unique_temp_dir("activities");
        write_temp_pack(&dir, "b333", sample_pack_json());

        // Empty library falls back deterministically to b333 high-yield Word of the Day.
        let mut lib = VocabularyLibrary::new();
        lib.set_rng_seed(99);
        let wotd_a = lib
            .word_of_day_or_study_deck(Some(&dir), 1_700_000_100)
            .expect("fallback wotd");
        let wotd_b = lib
            .word_of_day_or_study_deck(Some(&dir), 1_700_000_500)
            .expect("same day wotd");
        assert_eq!(wotd_a.word, wotd_b.word);
        assert!(!wotd_a.rich.mnemonic.is_empty());

        // Install all 4 words.
        lib.install_study_deck(&dir, "b333", InstallBatchMode::All, 1_700_000_000)
            .expect("install all");

        // ActiveUpgrade with a trigger uses the exact everyday-word upgrade prompt.
        let aberrant_id = lib
            .words()
            .iter()
            .find(|w| w.word == "aberrant")
            .expect("aberrant")
            .id
            .clone();
        let q_trig = lib
            .make_question(&aberrant_id, VocabActivity::ActiveUpgrade)
            .expect("active upgrade with trigger");
        assert_eq!(
            q_trig.prompt,
            "Replace the everyday word \"abnormal\" with the sharper vocabulary upgrade: Straying from the right or normal way."
        );
        assert_eq!(q_trig.answer, "aberrant");
        assert_eq!(q_trig.choices.len(), 4);
        let idx = q_trig.correct_index.expect("correct index");
        assert_eq!(q_trig.choices[idx], "aberrant");

        // ActiveUpgrade without a trigger falls back cleanly to synonym or definition prompt.
        let alacrity_id = lib
            .words()
            .iter()
            .find(|w| w.word == "alacrity")
            .expect("alacrity")
            .id
            .clone();
        let q_syn = lib
            .make_question(&alacrity_id, VocabActivity::ActiveUpgrade)
            .expect("active upgrade synonym fallback");
        assert!(q_syn.prompt.contains("\"eagerness\""));
        assert_eq!(q_syn.answer, "alacrity");
        assert_eq!(q_syn.choices.len(), 4);

        // Word with neither triggers nor synonyms falls back to definition prompt.
        let bare_id = lib
            .add(
                NewVocabularyWord {
                    word: "quixotic",
                    definition: "Exceedingly idealistic and impractical.",
                    deck_id: "ws1",
                    ..NewVocabularyWord::default()
                },
                1_700_000_000,
            )
            .expect("add bare");
        let q_def = lib
            .make_question(&bare_id, VocabActivity::ActiveUpgrade)
            .expect("active upgrade definition fallback");
        assert!(q_def.prompt.contains("Exceedingly idealistic"));
        assert_eq!(q_def.answer, "quixotic");
        assert_eq!(q_def.choices.len(), 4);

        // WordScramble is Unicode-safe on words with diacritics.
        let naive_id = lib
            .words()
            .iter()
            .find(|w| w.word == "naïve")
            .expect("naive")
            .id
            .clone();
        let q_unicode = lib
            .make_question(&naive_id, VocabActivity::WordScramble)
            .expect("unicode word scramble");
        assert_eq!(q_unicode.answer, "naïve");
        assert!(VocabularyLibrary::check_answer(&q_unicode, "NAÏVE"));

        // deck_stats tracks new, learning, mastered, and due accurately.
        let s0 = lib.deck_stats("b333", 1_700_000_000);
        assert_eq!(s0.total, 4);
        assert_eq!(s0.new_count, 4);
        assert_eq!(s0.learning, 0);
        assert_eq!(s0.mastered, 0);
        assert_eq!(s0.due, 4);

        lib.set_learned(&aberrant_id, true, 1_700_000_000);
        lib.review(&alacrity_id, Rating::Good, 1_700_000_000, 1_200);
        let s1 = lib.deck_stats("b333", 1_700_000_000);
        assert_eq!(s1.total, 4);
        assert_eq!(s1.mastered, 1);
        assert_eq!(s1.learning, 1);
        assert_eq!(s1.new_count, 2);
        assert_eq!(s1.due, 2);

        // Once library has words, word_of_day_or_study_deck uses the saved library word.
        let saved_wotd = lib
            .word_of_day_or_study_deck(Some(&dir), 1_700_000_100)
            .expect("saved wotd");
        let expected_wotd = lib
            .word_of_day(1_700_000_100)
            .expect("word_of_day")
            .id
            .clone();
        assert_eq!(saved_wotd.id, expected_wotd);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn study_decks_dir_from_finds_direct_child_and_sibling_folders() {
        let root = unique_temp_dir("dir_from");
        let pack_dir = root.join(STUDY_DECKS_SUBDIR);
        let sibling_dict_dir = root.join("edp");
        fs::create_dir_all(&sibling_dict_dir).expect("create sibling dir");
        write_temp_pack(&pack_dir, "b333", sample_pack_json());

        // Direct pack directory.
        assert_eq!(
            study_decks_dir_from(Some(&pack_dir)),
            Some(pack_dir.clone())
        );
        // Parent directory containing study-decks/.
        assert_eq!(study_decks_dir_from(Some(&root)), Some(pack_dir.clone()));
        // Sibling dictionary directory whose parent contains study-decks/.
        assert_eq!(
            study_decks_dir_from(Some(&sibling_dict_dir)),
            Some(pack_dir.clone())
        );

        let _ = fs::remove_dir_all(&root);
    }
}
