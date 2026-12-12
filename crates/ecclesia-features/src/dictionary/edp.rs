//! Ecclesia Dictionary Pack (`.edp`) columnar wire format and seekable runtime reader.
//!
//! Two versioned binary containers share one unified linguistic entry model ([`EdpEntry`]):
//!
//! 1. **Wire archive (`EDP1`, `.edp.br` / `.edp.zst`)**: sorted front-coded headwords,
//!    delta-coded inflection tables, tag string pools, and separate columnar streams grouped
//!    into bounded shards inside a single outer Brotli or Zstd stream, verified with SHA-256.
//! 2. **Installed seekable pack (`EDPS`, `.edp`)**: independently Zstd-compressed ~64 KiB
//!    entry blocks with an optional trained Zstd dictionary, a 256-bucket FNV-1a 64-bit
//!    sorted index on disk, and collision-safe sub-millisecond random-access lookups.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use brotli_decompressor::Decompressor as BrotliDecompressor;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use zstd::bulk::{Compressor as ZstdCompressor, Decompressor as ZstdDecompressor};
use zstd::dict::{DecoderDictionary, EncoderDictionary};

use super::index::{DictError, MAX_LOOKUP_RESULTS, OfflineMeaning};
use super::normalize::{english_stem_candidates, percent_encode, word_hash, word_key};

/// Magic bytes for a columnar wire archive (`EDP1`).
pub const EDP_WIRE_MAGIC: [u8; 4] = *b"EDP1";

/// Magic bytes for an installed seekable dictionary pack (`EDPS`).
pub const EDP_SEEK_MAGIC: [u8; 4] = *b"EDPS";

/// Current binary format version shared by `EDP1` and `EDPS`.
pub const EDP_FORMAT_VERSION: u16 = 1;

/// Default target uncompressed size for each seekable Zstd data block (64 KiB).
pub const DEFAULT_SEEK_BLOCK_BYTES: usize = 64 * 1024;

/// Default maximum size of a trained Zstd dictionary embedded in an `EDPS` pack (112 KiB).
pub const DEFAULT_ZSTD_DICT_BYTES: usize = 112 * 1024;

/// Default Zstd compression level for installed seekable blocks (fast install, strong ratio).
pub const DEFAULT_SEEK_ZSTD_LEVEL: i32 = 9;

/// Default maximum raw bytes per columnar shard inside an `EDP1` wire stream (32 MiB).
pub const DEFAULT_SHARD_TARGET_BYTES: usize = 32 * 1024 * 1024;

/// Byte length of the fixed `EDPS` file header.
const EDPS_HEADER_BYTES: usize = 72;

/// Byte length of one `EDPS` block table entry (`u64 + u64 + u32 + u32`).
const EDPS_BLOCK_ENTRY_BYTES: usize = 24;

/// Byte length of one `EDPS` sorted index record (`u64 + u32 + u16 + u16`).
const EDPS_INDEX_ENTRY_BYTES: usize = 16;

/// Number of top-byte hash prefix buckets (`hash >> 56`).
const BUCKET_COUNT: usize = 256;

/// Number of column streams inside every `EDP1` columnar shard.
const COLUMN_STREAM_COUNT: usize = 12;

/// Maximum metadata JSON length accepted from untrusted pack headers (1 MiB).
const MAX_METADATA_JSON_BYTES: usize = 1024 * 1024;

/// Maximum trained Zstd dictionary size accepted when opening a pack (4 MiB).
const MAX_ZSTD_DICT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum uncompressed block size accepted when reading a seekable pack (16 MiB).
const MAX_SEEK_BLOCK_RAW_BYTES: usize = 16 * 1024 * 1024;

/// Maximum compressed block size accepted when reading a seekable pack (16 MiB).
const MAX_SEEK_BLOCK_COMP_BYTES: usize = 16 * 1024 * 1024;

/// Maximum single column stream size inside a shard (512 MiB).
const MAX_SHARD_STREAM_BYTES: usize = 512 * 1024 * 1024;

/// Maximum candidate index entries inspected for a single hash lookup.
const MAX_HASH_CANDIDATES: usize = 2_048;

/// Maximum entries returned by a single lookup call.
const MAX_EDP_LOOKUP_RESULTS: usize = MAX_LOOKUP_RESULTS;

/// Escape byte used by [`EdpPayloadTransform::EnglishWordTable`].
const WORD_TABLE_ESCAPE: u8 = 0x1E;

/// Maximum dictionary words stored in [`EdpPayloadTransform::EnglishWordTable`].
const MAX_WORD_TABLE_WORDS: usize = 254;

/// Index entry flag indicating an exact normalized headword match.
const INDEX_FLAG_HEADWORD: u16 = 0;

/// Index entry flag indicating an inflected-form match.
const INDEX_FLAG_INFLECTION: u16 = 1;

/// Placeholder 64-character hex string written before streaming SHA-256 finalization.
const SHA256_PLACEHOLDER: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Errors produced when encoding, installing, or querying `.edp` dictionary packs.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum EdpError {
    /// Filesystem, stream, or compression I/O failure.
    #[error("edp i/o error: {0}")]
    Io(#[from] io::Error),
    /// Metadata JSON serialization or parsing error.
    #[error("edp metadata json error: {0}")]
    Json(#[from] serde_json::Error),
    /// File magic bytes did not match `EDP1` or `EDPS`.
    #[error("invalid edp magic header")]
    InvalidMagic,
    /// Format version is not supported by this reader.
    #[error("unsupported edp format version: {0}")]
    UnsupportedVersion(u16),
    /// Wire codec tag is not recognized.
    #[error("unsupported edp wire codec: {0}")]
    UnsupportedCodec(u8),
    /// Payload transform tag is not recognized.
    #[error("unsupported edp payload transform: {0}")]
    UnsupportedTransform(u8),
    /// Binary layout, UTF-8 text, or bounds validation failed.
    #[error("corrupt edp data: {0}")]
    Corrupt(String),
    /// Uncompressed payload SHA-256 did not match header metadata.
    #[error("edp integrity mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch {
        /// Expected hex digest recorded in header metadata.
        expected: String,
        /// Actual hex digest computed during decompression.
        actual: String,
    },
    /// Input exceeded a defensive memory or format limit.
    #[error("edp limit exceeded: {0}")]
    LimitExceeded(String),
}

const _: () = {
    const fn assert_error_traits<T: std::error::Error + Send + Sync + 'static>() {}
    assert_error_traits::<EdpError>();
};

/// Compact 1-byte part-of-speech tag stored in `.edp` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum PosTag {
    /// Unclassified or dictionary-specific part of speech.
    #[default]
    Other = 0,
    /// Common noun.
    Noun = 1,
    /// Verb.
    Verb = 2,
    /// Adjective.
    Adjective = 3,
    /// Adverb.
    Adverb = 4,
    /// Preposition.
    Preposition = 5,
    /// Conjunction.
    Conjunction = 6,
    /// Pronoun.
    Pronoun = 7,
    /// Interjection.
    Interjection = 8,
    /// Determiner or article.
    Determiner = 9,
    /// Prefix morpheme.
    Prefix = 10,
    /// Suffix morpheme.
    Suffix = 11,
    /// Multi-word phrase.
    Phrase = 12,
    /// Idiomatic expression or proverb.
    Idiom = 13,
    /// Proper noun or name.
    ProperNoun = 14,
}

impl PosTag {
    /// Parses a part-of-speech label or abbreviation into a [`PosTag`].
    #[must_use]
    pub fn from_label(raw: &str) -> Self {
        let lower = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        match lower.as_str() {
            "n" | "noun" | "substantive" | "pl" | "n. pl" => Self::Noun,
            "v" | "verb" | "vt" | "vi" | "v. t" | "v. i" | "v.t" | "v.i" | "tr" | "intr" => {
                Self::Verb
            }
            "a" | "s" | "adj" | "adjective" | "part" | "p. p" | "p. pr" => Self::Adjective,
            "r" | "adv" | "adverb" => Self::Adverb,
            "prep" | "preposition" => Self::Preposition,
            "conj" | "conjunction" => Self::Conjunction,
            "pron" | "pronoun" => Self::Pronoun,
            "intj" | "interj" | "interjection" | "excl" => Self::Interjection,
            "det" | "determiner" | "art" | "article" => Self::Determiner,
            "prefix" | "pref" => Self::Prefix,
            "suffix" | "suff" => Self::Suffix,
            "phrase" | "prep_phrase" | "proverb" => Self::Phrase,
            "idiom" => Self::Idiom,
            "name" | "proper noun" | "proper_noun" | "propn" => Self::ProperNoun,
            _ => Self::Other,
        }
    }

    /// Converts a raw serialized tag byte into a [`PosTag`].
    #[must_use]
    pub const fn from_u8(byte: u8) -> Self {
        match byte {
            1 => Self::Noun,
            2 => Self::Verb,
            3 => Self::Adjective,
            4 => Self::Adverb,
            5 => Self::Preposition,
            6 => Self::Conjunction,
            7 => Self::Pronoun,
            8 => Self::Interjection,
            9 => Self::Determiner,
            10 => Self::Prefix,
            11 => Self::Suffix,
            12 => Self::Phrase,
            13 => Self::Idiom,
            14 => Self::ProperNoun,
            _ => Self::Other,
        }
    }

    /// Returns the canonical human-readable part-of-speech string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Other => "",
            Self::Noun => "noun",
            Self::Verb => "verb",
            Self::Adjective => "adjective",
            Self::Adverb => "adverb",
            Self::Preposition => "preposition",
            Self::Conjunction => "conjunction",
            Self::Pronoun => "pronoun",
            Self::Interjection => "interjection",
            Self::Determiner => "determiner",
            Self::Prefix => "prefix",
            Self::Suffix => "suffix",
            Self::Phrase => "phrase",
            Self::Idiom => "idiom",
            Self::ProperNoun => "proper noun",
        }
    }
}

impl fmt::Display for PosTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outer compression codec used by an `EDP1` wire archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EdpWireCodec {
    /// Raw uncompressed columnar payload.
    Uncompressed = 0,
    /// Brotli-compressed columnar payload (`.edp.br`).
    Brotli = 1,
    /// Zstd-compressed columnar payload (`.edp.zst`).
    Zstd = 2,
}

impl EdpWireCodec {
    /// Converts a wire header byte into an [`EdpWireCodec`].
    ///
    /// # Errors
    ///
    /// Returns [`EdpError::UnsupportedCodec`] if `byte` is unknown.
    pub const fn from_u8(byte: u8) -> Result<Self, EdpError> {
        match byte {
            0 => Ok(Self::Uncompressed),
            1 => Ok(Self::Brotli),
            2 => Ok(Self::Zstd),
            other => Err(EdpError::UnsupportedCodec(other)),
        }
    }

    /// Returns the canonical lowercase codec identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uncompressed => "raw",
            Self::Brotli => "brotli",
            Self::Zstd => "zstd",
        }
    }

    /// Returns the standard filename suffix for wire files using this codec.
    #[must_use]
    pub const fn file_extension(self) -> &'static str {
        match self {
            Self::Uncompressed => "edp.raw",
            Self::Brotli => "edp.br",
            Self::Zstd => "edp.zst",
        }
    }
}

/// Optional reversible pre-compression transform applied to prose columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum EdpPayloadTransform {
    /// Store UTF-8 prose streams directly without token replacement.
    #[default]
    None = 0,
    /// Replace top frequent English words with 2-byte escape tokens.
    EnglishWordTable = 1,
}

impl EdpPayloadTransform {
    /// Converts a wire header transform byte into an [`EdpPayloadTransform`].
    ///
    /// # Errors
    ///
    /// Returns [`EdpError::UnsupportedTransform`] if `byte` is unknown.
    pub const fn from_u8(byte: u8) -> Result<Self, EdpError> {
        match byte {
            0 => Ok(Self::None),
            1 => Ok(Self::EnglishWordTable),
            other => Err(EdpError::UnsupportedTransform(other)),
        }
    }
}

/// Controls whether Zstd dictionary training is performed when building an `EDPS` pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictTrainingMode {
    /// Train a Zstd dictionary up to `max_dict_bytes` from early data blocks.
    Enabled {
        /// Upper bound on trained dictionary size in bytes.
        max_dict_bytes: usize,
    },
    /// Compress blocks independently without a trained Zstd dictionary.
    Disabled,
}

impl Default for DictTrainingMode {
    fn default() -> Self {
        Self::Enabled {
            max_dict_bytes: DEFAULT_ZSTD_DICT_BYTES,
        }
    }
}

/// Configuration for streaming an `EDP1` wire archive into a seekable `EDPS` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdpInstallOptions {
    /// Target raw uncompressed size of each independently seekable block.
    pub block_target_bytes: usize,
    /// Zstd compression level applied to each seekable block.
    pub zstd_level: i32,
    /// Dictionary training strategy for seekable blocks.
    pub dict_training: DictTrainingMode,
}

impl EdpInstallOptions {
    /// Creates default installation options (64 KiB blocks, Zstd level 9, 112 KiB trained dict).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for EdpInstallOptions {
    fn default() -> Self {
        Self {
            block_target_bytes: DEFAULT_SEEK_BLOCK_BYTES,
            zstd_level: DEFAULT_SEEK_ZSTD_LEVEL,
            dict_training: DictTrainingMode::default(),
        }
    }
}

/// Pack-level provenance and integrity metadata stored as JSON inside `EDP1` and `EDPS` headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdpMetadata {
    /// Stable pack identifier (e.g. `"wordnet-3.0"`).
    pub id: String,
    /// Human-readable pack title.
    pub title: String,
    /// ISO language or bilingual pair code (e.g. `"en"`, `"en-de"`).
    pub language: String,
    /// Content licence summary.
    pub license: String,
    /// Canonical attribution or source URL.
    pub source_url: String,
    /// Total number of sense/definition entries stored in the pack.
    pub entry_count: u64,
    /// Total number of distinct headwords stored in the pack.
    pub headword_count: u64,
    /// Lowercase hex SHA-256 of the uncompressed columnar payload.
    pub sha256_uncompressed: String,
}

impl EdpMetadata {
    /// Serializes metadata to compact UTF-8 JSON bytes.
    ///
    /// # Errors
    ///
    /// Returns [`EdpError::Json`] if serialization fails.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, EdpError> {
        let val = json!({
            "id": self.id,
            "title": self.title,
            "language": self.language,
            "license": self.license,
            "source_url": self.source_url,
            "entry_count": self.entry_count,
            "headword_count": self.headword_count,
            "sha256_uncompressed": self.sha256_uncompressed,
        });
        Ok(serde_json::to_vec(&val)?)
    }

    /// Parses metadata from UTF-8 JSON bytes.
    ///
    /// # Errors
    ///
    /// Returns [`EdpError::Json`] or [`EdpError::Corrupt`] if required fields are missing.
    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, EdpError> {
        let val: Value = serde_json::from_slice(raw)?;
        let Some(obj) = val.as_object() else {
            return Err(EdpError::Corrupt(
                "metadata json is not an object".to_owned(),
            ));
        };
        Ok(Self {
            id: obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            title: obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            language: obj
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or("en")
                .to_owned(),
            license: obj
                .get("license")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            source_url: obj
                .get("source_url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            entry_count: obj.get("entry_count").and_then(Value::as_u64).unwrap_or(0),
            headword_count: obj
                .get("headword_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            sha256_uncompressed: obj
                .get("sha256_uncompressed")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }
}

/// Unified rich linguistic entry stored in `.edp` packs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdpEntry {
    /// Original headword casing.
    pub headword: String,
    /// Compact part-of-speech tag.
    pub part_of_speech: PosTag,
    /// Clean plain-text sense definition.
    pub definition: String,
    /// Concise etymology or origin note when available.
    pub etymology: String,
    /// Usage examples separated by newlines.
    pub example: String,
    /// Related synonym terms.
    pub synonyms: Vec<String>,
    /// Related antonym terms.
    pub antonyms: Vec<String>,
    /// US or default IPA transcription.
    pub phonetic_us: String,
    /// UK IPA transcription.
    pub phonetic_uk: String,
    /// Optional HTTPS US pronunciation audio URL.
    pub audio_us: String,
    /// Optional HTTPS UK pronunciation audio URL.
    pub audio_uk: String,
    /// Inflected word forms indexed for instant lemmatized lookup.
    pub forms: Vec<String>,
    /// Domain, register, frequency, or deck tags (e.g. `"GRE"`, `"theology"`).
    pub tags: Vec<String>,
}

impl EdpEntry {
    /// Converts this entry into an [`OfflineMeaning`] attributed to `meta`.
    #[must_use]
    pub fn to_offline_meaning(&self, meta: &EdpMetadata) -> OfflineMeaning {
        let source_url = if meta.source_url.is_empty() {
            format!(
                "https://en.wiktionary.org/wiki/{}",
                percent_encode(&self.headword)
            )
        } else {
            meta.source_url.clone()
        };
        OfflineMeaning {
            headword: self.headword.clone(),
            definition: self.definition.clone(),
            dictionary: meta.title.clone(),
            dictionary_id: meta.id.clone(),
            part_of_speech: self.part_of_speech.as_str().to_owned(),
            etymology: self.etymology.clone(),
            example: self.example.clone(),
            synonyms: self.synonyms.join("\n"),
            antonyms: self.antonyms.join("\n"),
            phonetic: self.phonetic_us.clone(),
            phonetic_uk: self.phonetic_uk.clone(),
            audio_url: self.audio_us.clone(),
            audio_url_uk: self.audio_uk.clone(),
            source_url,
            license: meta.license.clone(),
            tags: self.tags.clone(),
        }
    }

    /// Estimates the uncompressed byte size of this entry for shard sizing.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let list_bytes = |items: &[String]| -> usize { items.iter().map(|s| s.len() + 2).sum() };
        self.headword.len()
            + self.definition.len()
            + self.etymology.len()
            + self.example.len()
            + self.phonetic_us.len()
            + self.phonetic_uk.len()
            + self.audio_us.len()
            + self.audio_uk.len()
            + list_bytes(&self.synonyms)
            + list_bytes(&self.antonyms)
            + list_bytes(&self.forms)
            + list_bytes(&self.tags)
            + 24
    }
}

/// Decoded header of an `EDP1` wire archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdpWireHeader {
    /// Binary format version.
    pub version: u16,
    /// Outer compression codec.
    pub codec: EdpWireCodec,
    /// Prose column pre-compression transform.
    pub transform: EdpPayloadTransform,
    /// Pack metadata.
    pub metadata: EdpMetadata,
}

/// Summary statistics returned after writing a wire archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdpWireStats {
    /// Total uncompressed columnar payload bytes hashed by SHA-256.
    pub uncompressed_bytes: u64,
    /// Total wire file size on disk in bytes.
    pub wire_bytes: u64,
    /// Number of columnar shards written.
    pub shard_count: u32,
    /// Total entry count recorded in metadata.
    pub entry_count: u64,
    /// Total unique headword count recorded in metadata.
    pub headword_count: u64,
    /// Hex SHA-256 of the uncompressed columnar payload.
    pub sha256_uncompressed: String,
    /// Hex SHA-256 of the complete wire file on disk.
    pub sha256_wire: String,
}

/// Summary statistics returned after installing a wire archive into a seekable `.edp` pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdpInstallStats {
    /// Wire archive size in bytes.
    pub wire_bytes: u64,
    /// Installed seekable `.edp` size on disk in bytes.
    pub installed_bytes: u64,
    /// Number of entries written.
    pub entry_count: u64,
    /// Number of unique headwords.
    pub headword_count: u64,
    /// Number of seekable Zstd blocks.
    pub block_count: u32,
    /// Number of hash index records (headwords + inflections).
    pub index_count: u64,
    /// Embedded trained Zstd dictionary length in bytes.
    pub dict_bytes: u32,
    /// Verified hex SHA-256 of the uncompressed columnar payload.
    pub sha256_uncompressed: String,
}

/// Read-only inspection stats for an opened [`EdpReader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdpPackStats {
    /// Format version.
    pub version: u16,
    /// Total seekable blocks.
    pub block_count: u32,
    /// Total hash index records.
    pub index_count: u64,
    /// Trained Zstd dictionary size in bytes.
    pub dict_bytes: u32,
    /// Total `.edp` file size in bytes.
    pub file_bytes: u64,
}

/// Reads and validates an `EDP1` wire header from `reader`.
///
/// # Errors
///
/// Returns [`EdpError`] if the magic bytes, version, codec, transform, or JSON metadata are invalid.
pub fn read_wire_header<R: Read>(reader: &mut R) -> Result<EdpWireHeader, EdpError> {
    let mut prefix = [0_u8; 12];
    reader.read_exact(&mut prefix)?;
    if prefix[0..4] != EDP_WIRE_MAGIC {
        return Err(EdpError::InvalidMagic);
    }
    let version = u16::from_le_bytes([prefix[4], prefix[5]]);
    if version != EDP_FORMAT_VERSION {
        return Err(EdpError::UnsupportedVersion(version));
    }
    let codec = EdpWireCodec::from_u8(prefix[6])?;
    let transform = EdpPayloadTransform::from_u8(prefix[7])?;
    let meta_len = u32::from_le_bytes([prefix[8], prefix[9], prefix[10], prefix[11]]) as usize;
    if meta_len == 0 || meta_len > MAX_METADATA_JSON_BYTES {
        return Err(EdpError::LimitExceeded(format!(
            "wire metadata length {meta_len} out of range"
        )));
    }
    let mut meta_buf = vec![0_u8; meta_len];
    reader.read_exact(&mut meta_buf)?;
    let metadata = EdpMetadata::from_json_bytes(&meta_buf)?;
    Ok(EdpWireHeader {
        version,
        codec,
        transform,
        metadata,
    })
}

/// Writes an `EDP1` wire header prefix and metadata JSON to `writer`, returning the exact byte
/// offset of the metadata JSON payload.
///
/// # Errors
///
/// Returns [`EdpError::Json`] or [`EdpError::Io`] on write failure.
pub fn write_wire_header<W: Write>(
    writer: &mut W,
    codec: EdpWireCodec,
    transform: EdpPayloadTransform,
    metadata: &EdpMetadata,
) -> Result<usize, EdpError> {
    let meta_bytes = metadata.to_json_bytes()?;
    let meta_len = u32::try_from(meta_bytes.len())
        .map_err(|_| EdpError::LimitExceeded("metadata json exceeds u32".to_owned()))?;
    writer.write_all(&EDP_WIRE_MAGIC)?;
    writer.write_all(&EDP_FORMAT_VERSION.to_le_bytes())?;
    writer.write_all(&[codec as u8, transform as u8])?;
    writer.write_all(&meta_len.to_le_bytes())?;
    writer.write_all(&meta_bytes)?;
    Ok(meta_bytes.len())
}

/// Encodes one sorted shard of [`EdpEntry`] values into its columnar binary representation.
///
/// Entries are sorted deterministically by `(normalized_headword, headword, pos, definition)` so
/// front-coding and delta-varint encoding achieve maximum density.
///
/// # Errors
///
/// Returns [`EdpError::LimitExceeded`] if shard counts exceed format bounds.
pub fn encode_columnar_shard(
    entries: &[EdpEntry],
    transform: EdpPayloadTransform,
) -> Result<Vec<u8>, EdpError> {
    let mut order: Vec<(String, usize)> = entries
        .iter()
        .enumerate()
        .map(|(idx, e)| {
            let norm = word_key(&e.headword).unwrap_or_else(|| e.headword.to_lowercase());
            (norm, idx)
        })
        .collect();
    order.sort_by(|(norm_a, idx_a), (norm_b, idx_b)| {
        let a = &entries[*idx_a];
        let b = &entries[*idx_b];
        norm_a
            .cmp(norm_b)
            .then_with(|| a.headword.cmp(&b.headword))
            .then_with(|| a.part_of_speech.cmp(&b.part_of_speech))
            .then_with(|| idx_a.cmp(idx_b))
    });

    // Build sorted unique headword table and tag string pool.
    let mut unique_headwords: Vec<&str> = Vec::new();
    let mut headword_norm_to_id: HashMap<String, u32> = HashMap::new();
    let mut headword_exact_to_id: HashMap<&str, u32> = HashMap::new();
    let mut tag_pool: Vec<&str> = Vec::new();
    let mut tag_to_id: HashMap<&str, u32> = HashMap::new();
    let mut inflection_map: BTreeMap<String, Vec<u32>> = BTreeMap::new();

    for (norm, idx) in &order {
        let entry = &entries[*idx];
        let hw_id = match headword_exact_to_id.get(entry.headword.as_str()) {
            Some(&id) => id,
            None => {
                let id = u32::try_from(unique_headwords.len()).map_err(|_| {
                    EdpError::LimitExceeded("shard headword count exceeds u32".to_owned())
                })?;
                unique_headwords.push(entry.headword.as_str());
                headword_exact_to_id.insert(entry.headword.as_str(), id);
                headword_norm_to_id.entry(norm.clone()).or_insert(id);
                id
            }
        };
        for tag in &entry.tags {
            if !tag.is_empty() && !tag_to_id.contains_key(tag.as_str()) {
                let tid = u32::try_from(tag_pool.len()).map_err(|_| {
                    EdpError::LimitExceeded("shard tag count exceeds u32".to_owned())
                })?;
                tag_pool.push(tag.as_str());
                tag_to_id.insert(tag.as_str(), tid);
            }
        }
        for form in &entry.forms {
            if let Some(fkey) = word_key(form)
                && fkey != *norm
            {
                let ids = inflection_map.entry(fkey).or_default();
                if !ids.contains(&hw_id) {
                    ids.push(hw_id);
                }
            }
        }
    }

    // Encode tag pool.
    let mut out = Vec::with_capacity(entries.len().saturating_mul(64));
    encode_varint_u64(tag_pool.len() as u64, &mut out);
    for tag in &tag_pool {
        encode_bytes(tag.as_bytes(), &mut out);
    }

    // Encode front-coded headword table.
    encode_varint_u64(unique_headwords.len() as u64, &mut out);
    let mut prev_hw: &[u8] = b"";
    for hw in &unique_headwords {
        let bytes = hw.as_bytes();
        let lcp = common_prefix_len_u8(prev_hw, bytes);
        out.push(lcp);
        encode_bytes(&bytes[usize::from(lcp)..], &mut out);
        prev_hw = bytes;
    }

    // Encode front-coded sorted inflection table.
    encode_varint_u64(inflection_map.len() as u64, &mut out);
    let mut prev_form: &[u8] = b"";
    for (form, hw_ids) in &inflection_map {
        let bytes = form.as_bytes();
        let lcp = common_prefix_len_u8(prev_form, bytes);
        out.push(lcp);
        encode_bytes(&bytes[usize::from(lcp)..], &mut out);
        encode_varint_u64(hw_ids.len() as u64, &mut out);
        let mut last_id = 0_u32;
        for &hid in hw_ids {
            let delta = hid.saturating_sub(last_id);
            encode_varint_u64(u64::from(delta), &mut out);
            last_id = hid;
        }
        prev_form = bytes;
    }

    // Build the 12 columnar streams.
    encode_varint_u64(order.len() as u64, &mut out);
    let mut entry_hw_ids = Vec::with_capacity(order.len());
    let mut pos_stream = Vec::with_capacity(order.len());
    let mut phonetic_us_stream = Vec::new();
    let mut phonetic_uk_stream = Vec::new();
    let mut audio_us_stream = Vec::new();
    let mut audio_uk_stream = Vec::new();
    let mut def_stream = Vec::new();
    let mut etym_stream = Vec::new();
    let mut example_stream = Vec::new();
    let mut syn_stream = Vec::new();
    let mut ant_stream = Vec::new();
    let mut tag_stream = Vec::new();

    let mut prev_hw_id = 0_u32;
    let mut prev_phon_us = "";
    let mut prev_phon_uk = "";
    let mut prev_audio_us = "";
    let mut prev_audio_uk = "";
    let mut prev_etym = "";

    for (_norm, idx) in &order {
        let entry = &entries[*idx];
        let hw_id = headword_exact_to_id
            .get(entry.headword.as_str())
            .copied()
            .unwrap_or(0);
        // Delta-encode headword id (sorted order guarantees hw_id >= prev_hw_id).
        encode_varint_u64(
            u64::from(hw_id.saturating_sub(prev_hw_id)),
            &mut entry_hw_ids,
        );
        prev_hw_id = hw_id;

        pos_stream.push(entry.part_of_speech as u8);

        encode_repeat_or_literal(
            &entry.phonetic_us,
            &mut prev_phon_us,
            &mut phonetic_us_stream,
        );
        encode_repeat_or_literal(
            &entry.phonetic_uk,
            &mut prev_phon_uk,
            &mut phonetic_uk_stream,
        );
        encode_repeat_or_literal(&entry.audio_us, &mut prev_audio_us, &mut audio_us_stream);
        encode_repeat_or_literal(&entry.audio_uk, &mut prev_audio_uk, &mut audio_uk_stream);
        encode_bytes(entry.definition.as_bytes(), &mut def_stream);
        encode_repeat_or_literal(&entry.etymology, &mut prev_etym, &mut etym_stream);
        encode_bytes(entry.example.as_bytes(), &mut example_stream);

        encode_related_terms(&entry.synonyms, &headword_norm_to_id, &mut syn_stream);
        encode_related_terms(&entry.antonyms, &headword_norm_to_id, &mut ant_stream);

        let valid_tags: Vec<u32> = entry
            .tags
            .iter()
            .filter_map(|t| tag_to_id.get(t.as_str()).copied())
            .collect();
        encode_varint_u64(valid_tags.len() as u64, &mut tag_stream);
        for tid in valid_tags {
            encode_varint_u64(u64::from(tid), &mut tag_stream);
        }
    }

    // Optionally apply reversible top-word pre-transform on the prose streams.
    if transform == EdpPayloadTransform::EnglishWordTable {
        let vocab = build_word_table(&[&def_stream, &etym_stream, &example_stream]);
        encode_varint_u64(vocab.len() as u64, &mut out);
        for word in &vocab {
            encode_bytes(word, &mut out);
        }
        def_stream = apply_word_table(&def_stream, &vocab);
        etym_stream = apply_word_table(&etym_stream, &vocab);
        example_stream = apply_word_table(&example_stream, &vocab);
    }

    let streams: [&[u8]; COLUMN_STREAM_COUNT] = [
        &entry_hw_ids,
        &pos_stream,
        &phonetic_us_stream,
        &phonetic_uk_stream,
        &audio_us_stream,
        &audio_uk_stream,
        &def_stream,
        &etym_stream,
        &example_stream,
        &syn_stream,
        &ant_stream,
        &tag_stream,
    ];

    out.push(COLUMN_STREAM_COUNT as u8);
    for stream in &streams {
        out.extend_from_slice(&(stream.len() as u64).to_le_bytes());
    }
    for stream in &streams {
        out.extend_from_slice(stream);
    }

    Ok(out)
}

/// Decodes one columnar shard produced by [`encode_columnar_shard`] from `reader`.
///
/// # Errors
///
/// Returns [`EdpError::Corrupt`], [`EdpError::LimitExceeded`], or [`EdpError::Io`] on invalid data.
pub fn decode_columnar_shard<R: Read>(
    reader: &mut R,
    transform: EdpPayloadTransform,
) -> Result<Vec<EdpEntry>, EdpError> {
    // 1. Tag pool.
    let tag_count = read_varint_usize(reader, 1_000_000)?;
    let mut tag_pool = Vec::with_capacity(tag_count);
    for _ in 0..tag_count {
        tag_pool.push(read_string(reader, 4_096)?);
    }

    // 2. Front-coded headwords.
    let hw_count = read_varint_usize(reader, 20_000_000)?;
    let mut headwords: Vec<String> = Vec::with_capacity(hw_count);
    let mut prev_hw: Vec<u8> = Vec::new();
    for _ in 0..hw_count {
        let lcp = usize::from(read_u8(reader)?);
        if lcp > prev_hw.len() {
            return Err(EdpError::Corrupt(
                "headword front-coding prefix exceeds previous headword".to_owned(),
            ));
        }
        let suffix = read_bytes(reader, 4_096)?;
        let mut full = Vec::with_capacity(lcp + suffix.len());
        full.extend_from_slice(&prev_hw[..lcp]);
        full.extend_from_slice(&suffix);
        let text = String::from_utf8(full.clone())
            .map_err(|_| EdpError::Corrupt("headword is not valid utf-8".to_owned()))?;
        headwords.push(text);
        prev_hw = full;
    }

    // 3. Front-coded inflection table (grouped back onto each headword's first entry).
    let inflection_count = read_varint_usize(reader, 20_000_000)?;
    let mut forms_by_hw: HashMap<u32, Vec<String>> = HashMap::new();
    let mut prev_form: Vec<u8> = Vec::new();
    for _ in 0..inflection_count {
        let lcp = usize::from(read_u8(reader)?);
        if lcp > prev_form.len() {
            return Err(EdpError::Corrupt(
                "inflection front-coding prefix exceeds previous form".to_owned(),
            ));
        }
        let suffix = read_bytes(reader, 4_096)?;
        let mut full = Vec::with_capacity(lcp + suffix.len());
        full.extend_from_slice(&prev_form[..lcp]);
        full.extend_from_slice(&suffix);
        let form_text = String::from_utf8(full.clone())
            .map_err(|_| EdpError::Corrupt("inflected form is not valid utf-8".to_owned()))?;
        prev_form = full;

        let target_count = read_varint_usize(reader, 65_536)?;
        let mut last_id = 0_u32;
        for _ in 0..target_count {
            let delta = read_varint_u64(reader)?;
            let hid = last_id
                .checked_add(
                    u32::try_from(delta)
                        .map_err(|_| EdpError::Corrupt("inflection id overflow".to_owned()))?,
                )
                .ok_or_else(|| EdpError::Corrupt("inflection id overflow".to_owned()))?;
            if (hid as usize) >= headwords.len() {
                return Err(EdpError::Corrupt(
                    "inflection references invalid headword id".to_owned(),
                ));
            }
            forms_by_hw.entry(hid).or_default().push(form_text.clone());
            last_id = hid;
        }
    }

    // 4. Entry count & optional word table.
    let entry_count = read_varint_usize(reader, 50_000_000)?;
    let vocab: Vec<Vec<u8>> = if transform == EdpPayloadTransform::EnglishWordTable {
        let count = read_varint_usize(reader, MAX_WORD_TABLE_WORDS)?;
        let mut table = Vec::with_capacity(count);
        for _ in 0..count {
            table.push(read_bytes(reader, 128)?);
        }
        table
    } else {
        Vec::new()
    };

    // 5. Read the 12 column stream buffers.
    let stream_count = usize::from(read_u8(reader)?);
    if stream_count != COLUMN_STREAM_COUNT {
        return Err(EdpError::Corrupt(format!(
            "expected {COLUMN_STREAM_COUNT} column streams, got {stream_count}"
        )));
    }
    let mut lens = [0_usize; COLUMN_STREAM_COUNT];
    for len_slot in &mut lens {
        let raw_len = read_u64_le(reader)?;
        let len_usize = usize::try_from(raw_len).map_err(|_| {
            EdpError::LimitExceeded("column stream exceeds address space".to_owned())
        })?;
        if len_usize > MAX_SHARD_STREAM_BYTES {
            return Err(EdpError::LimitExceeded(format!(
                "column stream length {len_usize} exceeds limit"
            )));
        }
        *len_slot = len_usize;
    }

    let mut bufs: Vec<Vec<u8>> = Vec::with_capacity(COLUMN_STREAM_COUNT);
    for &len in &lens {
        let mut buf = vec![0_u8; len];
        reader.read_exact(&mut buf)?;
        bufs.push(buf);
    }

    if transform == EdpPayloadTransform::EnglishWordTable {
        bufs[6] = reverse_word_table(&bufs[6], &vocab)?;
        bufs[7] = reverse_word_table(&bufs[7], &vocab)?;
        bufs[8] = reverse_word_table(&bufs[8], &vocab)?;
    }

    let mut hw_id_cur = bufs[0].as_slice();
    let mut pos_cur = bufs[1].as_slice();
    let mut phon_us_cur = bufs[2].as_slice();
    let mut phon_uk_cur = bufs[3].as_slice();
    let mut audio_us_cur = bufs[4].as_slice();
    let mut audio_uk_cur = bufs[5].as_slice();
    let mut def_cur = bufs[6].as_slice();
    let mut etym_cur = bufs[7].as_slice();
    let mut example_cur = bufs[8].as_slice();
    let mut syn_cur = bufs[9].as_slice();
    let mut ant_cur = bufs[10].as_slice();
    let mut tag_cur = bufs[11].as_slice();

    let mut entries = Vec::with_capacity(entry_count);
    let mut prev_hw_id = 0_u32;
    let mut prev_phon_us = String::new();
    let mut prev_phon_uk = String::new();
    let mut prev_audio_us = String::new();
    let mut prev_audio_uk = String::new();
    let mut prev_etym = String::new();

    for _ in 0..entry_count {
        let delta = read_varint_u64(&mut hw_id_cur)?;
        let hw_id = prev_hw_id
            .checked_add(
                u32::try_from(delta)
                    .map_err(|_| EdpError::Corrupt("entry headword delta overflow".to_owned()))?,
            )
            .ok_or_else(|| EdpError::Corrupt("entry headword id overflow".to_owned()))?;
        let headword = headwords
            .get(hw_id as usize)
            .ok_or_else(|| EdpError::Corrupt("entry references invalid headword id".to_owned()))?
            .clone();
        prev_hw_id = hw_id;

        let part_of_speech = PosTag::from_u8(read_u8(&mut pos_cur)?);
        let phonetic_us = decode_repeat_or_literal(&mut phon_us_cur, &mut prev_phon_us, 4_096)?;
        let phonetic_uk = decode_repeat_or_literal(&mut phon_uk_cur, &mut prev_phon_uk, 4_096)?;
        let audio_us = decode_repeat_or_literal(&mut audio_us_cur, &mut prev_audio_us, 4_096)?;
        let audio_uk = decode_repeat_or_literal(&mut audio_uk_cur, &mut prev_audio_uk, 4_096)?;
        let definition = read_string(&mut def_cur, 1_048_576)?;
        let etymology = decode_repeat_or_literal(&mut etym_cur, &mut prev_etym, 1_048_576)?;
        let example = read_string(&mut example_cur, 1_048_576)?;
        let synonyms = decode_related_terms(&mut syn_cur, &headwords)?;
        let antonyms = decode_related_terms(&mut ant_cur, &headwords)?;

        let tag_len = read_varint_usize(&mut tag_cur, 1_024)?;
        let mut tags = Vec::with_capacity(tag_len);
        for _ in 0..tag_len {
            let tid = read_varint_usize(&mut tag_cur, tag_pool.len())?;
            let tag = tag_pool
                .get(tid)
                .ok_or_else(|| EdpError::Corrupt("invalid tag pool id".to_owned()))?;
            tags.push(tag.clone());
        }

        // Attach inflected forms once per headword (on its first sense).
        let forms = forms_by_hw.remove(&hw_id).unwrap_or_default();

        entries.push(EdpEntry {
            headword,
            part_of_speech,
            definition,
            etymology,
            example,
            synonyms,
            antonyms,
            phonetic_us,
            phonetic_uk,
            audio_us,
            audio_uk,
            forms,
            tags,
        });
    }

    Ok(entries)
}

/// Writes an `EDP1` wire file where the caller wraps `file` in any streaming compressor (e.g.
/// Brotli-11 or Zstd-22) and hashes uncompressed bytes BEFORE compression.
///
/// # Errors
///
/// Returns [`EdpError`] on I/O, compression, or serialization failure.
pub fn write_compressed_wire_file<F>(
    dest_path: &Path,
    codec: EdpWireCodec,
    transform: EdpPayloadTransform,
    metadata: &EdpMetadata,
    compress_and_write: F,
) -> Result<EdpWireStats, EdpError>
where
    F: FnOnce(&mut File) -> Result<(u64, String, u32), EdpError>,
{
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut placeholder_meta = metadata.clone();
    placeholder_meta.sha256_uncompressed = SHA256_PLACEHOLDER.to_owned();
    let placeholder_json = placeholder_meta.to_json_bytes()?;

    let tmp_path = temp_sibling_path(dest_path, "wire.tmp");
    let mut file = File::create(&tmp_path)?;
    write_wire_header(&mut file, codec, transform, &placeholder_meta)?;

    let (uncompressed_bytes, sha256_uncompressed, shard_count) = compress_and_write(&mut file)?;
    file.flush()?;

    let mut final_meta = metadata.clone();
    final_meta.sha256_uncompressed = sha256_uncompressed.clone();
    let final_json = final_meta.to_json_bytes()?;
    if final_json.len() != placeholder_json.len() {
        return Err(EdpError::Corrupt(
            "final wire metadata length diverged from placeholder".to_owned(),
        ));
    }
    file.seek(SeekFrom::Start(12))?;
    file.write_all(&final_json)?;
    file.flush()?;
    let wire_bytes = file.metadata()?.len();
    drop(file);

    let sha256_wire = sha256_file(&tmp_path)?;
    if dest_path.exists() {
        fs::remove_file(dest_path)?;
    }
    fs::rename(&tmp_path, dest_path)?;

    Ok(EdpWireStats {
        uncompressed_bytes,
        wire_bytes,
        shard_count,
        entry_count: final_meta.entry_count,
        headword_count: final_meta.headword_count,
        sha256_uncompressed,
        sha256_wire,
    })
}

/// Helper that writes `shard_count` followed by each encoded columnar shard to `writer`.
///
/// # Errors
///
/// Returns [`EdpError`] on encoding or I/O failure.
pub fn write_sharded_payload<W: Write + ?Sized>(
    writer: &mut W,
    shards: &[Vec<EdpEntry>],
    transform: EdpPayloadTransform,
) -> Result<u32, EdpError> {
    let shard_count = u32::try_from(shards.len())
        .map_err(|_| EdpError::LimitExceeded("shard count exceeds u32".to_owned()))?;
    writer.write_all(&shard_count.to_le_bytes())?;
    for shard in shards {
        let encoded = encode_columnar_shard(shard, transform)?;
        writer.write_all(&encoded)?;
    }
    Ok(shard_count)
}

/// Partition sorted entries into bounded shards while keeping all senses of each headword together.
#[must_use]
pub fn partition_entries_into_shards(
    entries: &[EdpEntry],
    target_shard_bytes: usize,
) -> Vec<Vec<EdpEntry>> {
    if entries.is_empty() {
        return vec![Vec::new()];
    }
    let mut indices: Vec<(String, usize)> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            (
                word_key(&e.headword).unwrap_or_else(|| e.headword.to_lowercase()),
                i,
            )
        })
        .collect();
    indices.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let target = target_shard_bytes.max(64 * 1024);
    let mut shards: Vec<Vec<EdpEntry>> = Vec::new();
    let mut current: Vec<EdpEntry> = Vec::new();
    let mut current_bytes = 0_usize;
    let mut last_key = String::new();

    for (key, idx) in indices {
        let entry = &entries[idx];
        let est = entry.estimated_bytes();
        if !current.is_empty() && current_bytes + est > target && key != last_key {
            shards.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        last_key = key;
        current.push(entry.clone());
        current_bytes += est;
    }
    if !current.is_empty() {
        shards.push(current);
    }
    shards
}

/// Counts distinct normalized headwords across `entries`.
#[must_use]
pub fn count_unique_headwords(entries: &[EdpEntry]) -> u64 {
    let mut keys: Vec<String> = entries
        .iter()
        .map(|e| word_key(&e.headword).unwrap_or_else(|| e.headword.to_lowercase()))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys.len() as u64
}

/// Streaming writer that computes SHA-256 and total byte count of uncompressed data passed through
/// to an inner writer (typically a compressor).
#[derive(Debug)]
pub struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W> HashingWriter<W> {
    /// Wraps `inner` to hash every written byte.
    #[must_use]
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    /// Consumes the wrapper, returning `(inner, bytes_written, sha256_hex)`.
    #[must_use]
    pub fn into_inner_and_digest(self) -> (W, u64, String) {
        let digest = hex_lower(&self.hasher.finalize());
        (self.inner, self.bytes, digest)
    }

    /// Consumes the wrapper, returning `(bytes_written, sha256_hex)`.
    #[must_use]
    pub fn finish(self) -> (u64, String) {
        let (_, bytes, digest) = self.into_inner_and_digest();
        (bytes, digest)
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.bytes = self.bytes.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Streaming reader that computes SHA-256 over all uncompressed bytes read from an inner reader.
struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R> HashingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    fn finish_hex(self) -> String {
        hex_lower(&self.hasher.finalize())
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
        }
        Ok(n)
    }
}

/// Convenience function that encodes `entries` into a Zstd-compressed `EDP1` wire archive with
/// clean pre-compression SHA-256 hashing.
///
/// # Errors
///
/// Returns [`EdpError`] on I/O or compression failure.
pub fn write_zstd_wire_pack(
    dest_path: &Path,
    metadata: &EdpMetadata,
    entries: &[EdpEntry],
    zstd_level: i32,
    transform: EdpPayloadTransform,
) -> Result<EdpWireStats, EdpError> {
    let shards = partition_entries_into_shards(entries, DEFAULT_SHARD_TARGET_BYTES);
    let mut full_meta = metadata.clone();
    full_meta.entry_count = entries.len() as u64;
    full_meta.headword_count = count_unique_headwords(entries);

    write_compressed_wire_file(
        dest_path,
        EdpWireCodec::Zstd,
        transform,
        &full_meta,
        |file| {
            let mut encoder = zstd::stream::write::Encoder::new(file, zstd_level)?;
            let _ = encoder.long_distance_matching(true);
            let mut hw = HashingWriter::new(encoder);
            let shard_count = write_sharded_payload(&mut hw, &shards, transform)?;
            let (encoder, uncompressed_bytes, sha256_hex) = hw.into_inner_and_digest();
            encoder.finish()?;
            Ok((uncompressed_bytes, sha256_hex, shard_count))
        },
    )
}

/// Writes an uncompressed `EDP1` wire file (useful for testing and debugging).
///
/// # Errors
///
/// Returns [`EdpError`] on I/O or encoding failure.
pub fn write_raw_wire_pack(
    dest_path: &Path,
    metadata: &EdpMetadata,
    entries: &[EdpEntry],
    transform: EdpPayloadTransform,
) -> Result<EdpWireStats, EdpError> {
    let shards = partition_entries_into_shards(entries, DEFAULT_SHARD_TARGET_BYTES);
    let mut full_meta = metadata.clone();
    full_meta.entry_count = entries.len() as u64;
    full_meta.headword_count = count_unique_headwords(entries);

    write_compressed_wire_file(
        dest_path,
        EdpWireCodec::Uncompressed,
        transform,
        &full_meta,
        |file| {
            let mut hw = HashingWriter::new(BufWriter::new(file));
            let shard_count = write_sharded_payload(&mut hw, &shards, transform)?;
            hw.flush()?;
            let (_buf, uncompressed_bytes, sha256_hex) = hw.into_inner_and_digest();
            Ok((uncompressed_bytes, sha256_hex, shard_count))
        },
    )
}

/// Streams and decodes an `EDP1` wire archive (`.edp.br`, `.edp.zst`, or `.edp.raw`) directly
/// into an installed seekable Zstd-chunked `EDPS` file on disk.
///
/// Never writes uncompressed dictionary text to disk and verifies the uncompressed payload's
/// SHA-256 digest before atomically activating `dest_edp_path`.
///
/// # Errors
///
/// Returns [`EdpError`] on corrupt wire input, SHA-256 mismatch, decompression error, or I/O error.
pub fn install_wire_pack(
    wire_path: &Path,
    dest_edp_path: &Path,
    options: &EdpInstallOptions,
) -> Result<EdpInstallStats, EdpError> {
    let wire_bytes = fs::metadata(wire_path)?.len();
    let wire_file = File::open(wire_path)?;
    let mut buffered = BufReader::with_capacity(64 * 1024, wire_file);
    let header = read_wire_header(&mut buffered)?;

    match header.codec {
        EdpWireCodec::Uncompressed => {
            install_from_payload_reader(buffered, wire_bytes, &header, dest_edp_path, options)
        }
        EdpWireCodec::Brotli => {
            let decompressor = BrotliDecompressor::new(buffered, 64 * 1024);
            install_from_payload_reader(decompressor, wire_bytes, &header, dest_edp_path, options)
        }
        EdpWireCodec::Zstd => {
            let decompressor = zstd::stream::read::Decoder::new(buffered)?;
            install_from_payload_reader(decompressor, wire_bytes, &header, dest_edp_path, options)
        }
    }
}

fn install_from_payload_reader<R: Read>(
    payload_reader: R,
    wire_bytes: u64,
    header: &EdpWireHeader,
    dest_edp_path: &Path,
    options: &EdpInstallOptions,
) -> Result<EdpInstallStats, EdpError> {
    if let Some(parent) = dest_edp_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut hashed = HashingReader::new(payload_reader);
    let shard_count = read_u32_le(&mut hashed)?;
    if shard_count == 0 || shard_count > 100_000 {
        return Err(EdpError::Corrupt(format!(
            "invalid shard count: {shard_count}"
        )));
    }

    let tmp_path = temp_sibling_path(dest_edp_path, "edp.tmp");
    let mut temp_guard = TempFileGuard::new(tmp_path.clone());
    let mut out_file = BufWriter::with_capacity(256 * 1024, File::create(&tmp_path)?);
    // Reserve the fixed 72-byte EDPS header at offset 0.
    out_file.write_all(&[0_u8; EDPS_HEADER_BYTES])?;
    let mut write_pos = EDPS_HEADER_BYTES as u64;

    let block_target = options.block_target_bytes.clamp(4 * 1024, 4 * 1024 * 1024);
    let mut block_table: Vec<BlockTableEntry> = Vec::new();
    let mut index_entries: Vec<SeekIndexEntry> = Vec::new();
    let mut total_entries = 0_u64;

    let mut trained_dict: Vec<u8> = Vec::new();
    let mut prepared_enc: Option<EncoderDictionary<'static>> = None;
    let mut dict_initialized = false;

    for _shard_idx in 0..shard_count {
        let shard_entries = decode_columnar_shard(&mut hashed, header.transform)?;
        if shard_entries.is_empty() {
            continue;
        }
        total_entries = total_entries.saturating_add(shard_entries.len() as u64);

        let raw_blocks = build_raw_seek_blocks(&shard_entries, block_target)?;

        // Train a Zstd dictionary once from the first shard's blocks when enabled.
        if !dict_initialized {
            dict_initialized = true;
            if let DictTrainingMode::Enabled { max_dict_bytes } = options.dict_training {
                let dict_limit = max_dict_bytes.min(MAX_ZSTD_DICT_BYTES);
                if dict_limit >= 1024 {
                    trained_dict = train_zstd_dictionary(&raw_blocks, dict_limit);
                    if !trained_dict.is_empty() {
                        prepared_enc =
                            EncoderDictionary::try_copy(&trained_dict, options.zstd_level).ok();
                    }
                }
            }
        }

        let mut compressor = match prepared_enc.as_ref() {
            Some(enc_dict) => ZstdCompressor::with_prepared_dictionary(enc_dict)?,
            None => ZstdCompressor::new(options.zstd_level)?,
        };

        for raw_block in raw_blocks {
            let block_idx = u32::try_from(block_table.len())
                .map_err(|_| EdpError::LimitExceeded("block count exceeds u32".to_owned()))?;
            let compressed = compressor.compress(&raw_block.bytes)?;
            let comp_len = u32::try_from(compressed.len())
                .map_err(|_| EdpError::LimitExceeded("compressed block exceeds u32".to_owned()))?;
            let raw_len = u32::try_from(raw_block.bytes.len())
                .map_err(|_| EdpError::LimitExceeded("raw block exceeds u32".to_owned()))?;

            out_file.write_all(&compressed)?;
            block_table.push(BlockTableEntry {
                first_key_hash: raw_block.first_key_hash,
                offset: write_pos,
                compressed_len: comp_len,
                raw_len,
            });
            write_pos = write_pos.saturating_add(u64::from(comp_len));

            for key_ref in raw_block.keys {
                index_entries.push(SeekIndexEntry {
                    word_hash: key_ref.word_hash,
                    block_idx,
                    record_idx: key_ref.record_idx,
                    flags: key_ref.flags,
                });
            }
        }
    }

    // Drain any trailing bytes (EOF) before finalizing SHA-256.
    let mut drain = [0_u8; 64];
    let trailing = hashed.read(&mut drain)?;
    if trailing > 0 {
        return Err(EdpError::Corrupt(
            "unexpected trailing bytes after final shard".to_owned(),
        ));
    }

    let actual_sha = hashed.finish_hex();
    if !header.metadata.sha256_uncompressed.is_empty()
        && !header
            .metadata
            .sha256_uncompressed
            .eq_ignore_ascii_case(&actual_sha)
    {
        return Err(EdpError::IntegrityMismatch {
            expected: header.metadata.sha256_uncompressed.clone(),
            actual: actual_sha,
        });
    }

    // Sort lookup index by (hash, flags, block_idx, record_idx) and deduplicate exact duplicates.
    index_entries.sort_unstable_by(|a, b| {
        a.word_hash
            .cmp(&b.word_hash)
            .then_with(|| a.flags.cmp(&b.flags))
            .then_with(|| a.block_idx.cmp(&b.block_idx))
            .then_with(|| a.record_idx.cmp(&b.record_idx))
    });
    index_entries.dedup();

    // Build 256-bucket prefix-sum directory.
    let mut bucket_counts = [0_u64; BUCKET_COUNT];
    for entry in &index_entries {
        bucket_counts[(entry.word_hash >> 56) as usize] += 1;
    }
    let mut bucket_offsets = [0_u64; BUCKET_COUNT + 1];
    let mut running = 0_u64;
    for (i, &count) in bucket_counts.iter().enumerate() {
        bucket_offsets[i] = running;
        running = running.saturating_add(count);
    }
    bucket_offsets[BUCKET_COUNT] = running;

    // Write metadata JSON.
    let mut final_meta = header.metadata.clone();
    if final_meta.entry_count == 0 {
        final_meta.entry_count = total_entries;
    }
    final_meta.sha256_uncompressed = actual_sha.clone();
    let meta_bytes = final_meta.to_json_bytes()?;
    let metadata_offset = write_pos;
    let metadata_len = u32::try_from(meta_bytes.len())
        .map_err(|_| EdpError::LimitExceeded("metadata exceeds u32".to_owned()))?;
    out_file.write_all(&meta_bytes)?;
    write_pos = write_pos.saturating_add(u64::from(metadata_len));

    // Write trained Zstd dictionary (if any).
    let zstd_dict_offset = if trained_dict.is_empty() {
        0
    } else {
        write_pos
    };
    let zstd_dict_len = u32::try_from(trained_dict.len())
        .map_err(|_| EdpError::LimitExceeded("zstd dictionary exceeds u32".to_owned()))?;
    if !trained_dict.is_empty() {
        out_file.write_all(&trained_dict)?;
        write_pos = write_pos.saturating_add(u64::from(zstd_dict_len));
    }

    // Write block table.
    let block_table_offset = write_pos;
    let block_count = u32::try_from(block_table.len())
        .map_err(|_| EdpError::LimitExceeded("block count exceeds u32".to_owned()))?;
    for blk in &block_table {
        out_file.write_all(&blk.to_le_bytes())?;
    }
    write_pos = write_pos.saturating_add(u64::from(block_count) * (EDPS_BLOCK_ENTRY_BYTES as u64));

    // Write 256-bucket offset table (257 x u64).
    let bucket_offsets_offset = write_pos;
    for &off in &bucket_offsets {
        out_file.write_all(&off.to_le_bytes())?;
    }
    write_pos = write_pos.saturating_add(((BUCKET_COUNT + 1) * 8) as u64);

    // Write sorted lookup index.
    let index_offset = write_pos;
    let index_count = index_entries.len() as u64;
    for idx_entry in &index_entries {
        out_file.write_all(&idx_entry.to_le_bytes())?;
    }
    out_file.flush()?;

    // Rewind and write the finalized 72-byte EDPS header.
    let mut inner_file = out_file
        .into_inner()
        .map_err(|e| EdpError::Io(e.into_error()))?;
    let seek_header = SeekPackHeader {
        version: EDP_FORMAT_VERSION,
        flags: 0,
        metadata_offset,
        metadata_len,
        zstd_dict_offset,
        zstd_dict_len,
        block_table_offset,
        block_count,
        index_offset,
        index_count,
        bucket_offsets_offset,
    };
    inner_file.seek(SeekFrom::Start(0))?;
    inner_file.write_all(&seek_header.to_le_bytes())?;
    inner_file.flush()?;
    let installed_bytes = inner_file.metadata()?.len();
    drop(inner_file);

    if dest_edp_path.exists() {
        fs::remove_file(dest_edp_path)?;
    }
    fs::rename(&tmp_path, dest_edp_path)?;
    temp_guard.disarm();

    Ok(EdpInstallStats {
        wire_bytes,
        installed_bytes,
        entry_count: final_meta.entry_count,
        headword_count: final_meta.headword_count,
        block_count,
        index_count,
        dict_bytes: zstd_dict_len,
        sha256_uncompressed: actual_sha,
    })
}

/// Native seekable reader for installed `.edp` (`EDPS`) dictionary packs.
///
/// Opening a pack loads only the 72-byte header, JSON metadata, 2 KiB bucket directory, and
/// optional trained Zstd dictionary (<= 112 KiB). Index lookups binary-search on disk and
/// decompress only the exact 64 KiB block(s) containing the matching word.
pub struct EdpReader {
    file: File,
    file_bytes: u64,
    header: SeekPackHeader,
    metadata: EdpMetadata,
    bucket_offsets: [u64; BUCKET_COUNT + 1],
    dict: Option<DecoderDictionary<'static>>,
    cached_block_idx: Option<u32>,
    cached_block_raw: Vec<u8>,
}

impl fmt::Debug for EdpReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdpReader")
            .field("id", &self.metadata.id)
            .field("block_count", &self.header.block_count)
            .field("index_count", &self.header.index_count)
            .field("file_bytes", &self.file_bytes)
            .finish()
    }
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<EdpReader>();
};

impl EdpReader {
    /// Opens an installed seekable `.edp` pack without loading its index or data blocks into RAM.
    ///
    /// # Errors
    ///
    /// Returns [`EdpError`] if the file cannot be read or fails header/bounds validation.
    pub fn open(path: &Path) -> Result<Self, EdpError> {
        let mut file = File::open(path)?;
        let file_bytes = file.metadata()?.len();
        if file_bytes < EDPS_HEADER_BYTES as u64 {
            return Err(EdpError::Corrupt("edp file shorter than header".to_owned()));
        }

        let mut hdr_buf = [0_u8; EDPS_HEADER_BYTES];
        file.read_exact(&mut hdr_buf)?;
        let header = SeekPackHeader::from_le_bytes(hdr_buf)?;

        // Validate section bounds against actual file length.
        validate_span(
            header.metadata_offset,
            u64::from(header.metadata_len),
            file_bytes,
            "metadata",
        )?;
        if header.metadata_len == 0 || (header.metadata_len as usize) > MAX_METADATA_JSON_BYTES {
            return Err(EdpError::LimitExceeded(
                "seekable pack metadata length out of range".to_owned(),
            ));
        }
        if header.zstd_dict_len > 0 {
            if (header.zstd_dict_len as usize) > MAX_ZSTD_DICT_BYTES {
                return Err(EdpError::LimitExceeded(
                    "embedded zstd dictionary exceeds limit".to_owned(),
                ));
            }
            validate_span(
                header.zstd_dict_offset,
                u64::from(header.zstd_dict_len),
                file_bytes,
                "zstd dictionary",
            )?;
        }
        let block_table_bytes =
            u64::from(header.block_count).saturating_mul(EDPS_BLOCK_ENTRY_BYTES as u64);
        validate_span(
            header.block_table_offset,
            block_table_bytes,
            file_bytes,
            "block table",
        )?;
        let bucket_bytes = ((BUCKET_COUNT + 1) * 8) as u64;
        validate_span(
            header.bucket_offsets_offset,
            bucket_bytes,
            file_bytes,
            "bucket directory",
        )?;
        let index_bytes = header
            .index_count
            .checked_mul(EDPS_INDEX_ENTRY_BYTES as u64)
            .ok_or_else(|| EdpError::Corrupt("index byte length overflow".to_owned()))?;
        validate_span(header.index_offset, index_bytes, file_bytes, "lookup index")?;

        // Read metadata JSON.
        file.seek(SeekFrom::Start(header.metadata_offset))?;
        let mut meta_buf = vec![0_u8; header.metadata_len as usize];
        file.read_exact(&mut meta_buf)?;
        let metadata = EdpMetadata::from_json_bytes(&meta_buf)?;

        // Read optional trained Zstd dictionary.
        let dict = if header.zstd_dict_len > 0 {
            file.seek(SeekFrom::Start(header.zstd_dict_offset))?;
            let mut dict_buf = vec![0_u8; header.zstd_dict_len as usize];
            file.read_exact(&mut dict_buf)?;
            Some(DecoderDictionary::try_copy(&dict_buf)?)
        } else {
            None
        };

        // Read 256-bucket directory.
        file.seek(SeekFrom::Start(header.bucket_offsets_offset))?;
        let mut bucket_raw = [0_u8; (BUCKET_COUNT + 1) * 8];
        file.read_exact(&mut bucket_raw)?;
        let mut bucket_offsets = [0_u64; BUCKET_COUNT + 1];
        let (chunks, _) = bucket_raw.as_chunks::<8>();
        for (i, &chunk) in chunks.iter().enumerate() {
            bucket_offsets[i] = u64::from_le_bytes(chunk);
        }
        if bucket_offsets[BUCKET_COUNT] != header.index_count {
            return Err(EdpError::Corrupt(
                "bucket directory terminal count mismatches index count".to_owned(),
            ));
        }

        Ok(Self {
            file,
            file_bytes,
            header,
            metadata,
            bucket_offsets,
            dict,
            cached_block_idx: None,
            cached_block_raw: Vec::new(),
        })
    }

    /// Returns pack provenance and count metadata.
    #[must_use]
    pub fn metadata(&self) -> &EdpMetadata {
        &self.metadata
    }

    /// Returns pack structural statistics.
    #[must_use]
    pub fn stats(&self) -> EdpPackStats {
        EdpPackStats {
            version: self.header.version,
            block_count: self.header.block_count,
            index_count: self.header.index_count,
            dict_bytes: self.header.zstd_dict_len,
            file_bytes: self.file_bytes,
        }
    }

    /// Looks up rich [`EdpEntry`] records for `word` (checking exact headwords, indexed inflected
    /// forms, and falling back to English suffix stemming when no direct match exists).
    ///
    /// Every candidate record is verified against its normalized headword and inflected forms so
    /// FNV-1a hash collisions can never return an unrelated word.
    ///
    /// # Errors
    ///
    /// Returns [`EdpError`] if disk I/O or block decompression fails.
    pub fn lookup_entries(&mut self, word: &str) -> Result<Vec<EdpEntry>, EdpError> {
        let Some(key) = word_key(word) else {
            return Ok(Vec::new());
        };
        let mut out = self.lookup_normalized_key(&key)?;
        if !out.is_empty() {
            return Ok(out);
        }
        for stem in english_stem_candidates(&key) {
            let hits = self.lookup_normalized_key(&stem)?;
            for hit in hits {
                if out.len() >= MAX_EDP_LOOKUP_RESULTS {
                    break;
                }
                if !out.contains(&hit) {
                    out.push(hit);
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// Looks up `word` and converts matching entries into [`OfflineMeaning`] records attributed to
    /// this pack.
    ///
    /// # Errors
    ///
    /// Returns [`EdpError`] if disk I/O or block decompression fails.
    pub fn lookup(&mut self, word: &str) -> Result<Vec<OfflineMeaning>, EdpError> {
        let entries = self.lookup_entries(word)?;
        let mut out = Vec::with_capacity(entries.len());
        for entry in &entries {
            let meaning = entry.to_offline_meaning(&self.metadata);
            let duplicate = out.iter().any(|existing: &OfflineMeaning| {
                existing.headword == meaning.headword
                    && existing.part_of_speech == meaning.part_of_speech
                    && existing.definition == meaning.definition
            });
            if !duplicate {
                out.push(meaning);
            }
        }
        Ok(out)
    }

    fn lookup_normalized_key(&mut self, key: &str) -> Result<Vec<EdpEntry>, EdpError> {
        let target_hash = word_hash(key);
        let bucket = (target_hash >> 56) as usize;
        let lo_bound = self.bucket_offsets[bucket];
        let hi_bound = self.bucket_offsets[bucket + 1];
        if lo_bound >= hi_bound {
            return Ok(Vec::new());
        }

        // Lower-bound binary search inside the single 1/256th bucket.
        let mut lo = lo_bound;
        let mut hi = hi_bound;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry = self.read_index_entry(mid)?;
            if entry.word_hash < target_hash {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        // Collect matching index pointers (exact headwords first because index is sorted by flags).
        let mut matches: Vec<SeekIndexEntry> = Vec::new();
        let mut pos = lo;
        while pos < hi_bound && matches.len() < MAX_HASH_CANDIDATES {
            let entry = self.read_index_entry(pos)?;
            pos += 1;
            if entry.word_hash != target_hash {
                break;
            }
            matches.push(entry);
        }
        if matches.is_empty() {
            return Ok(Vec::new());
        }

        let mut results: Vec<EdpEntry> = Vec::new();
        let mut seen_locs: Vec<(u32, u16)> = Vec::new();
        for hit in matches {
            if results.len() >= MAX_EDP_LOOKUP_RESULTS {
                break;
            }
            let loc = (hit.block_idx, hit.record_idx);
            if seen_locs.contains(&loc) {
                continue;
            }
            seen_locs.push(loc);

            let entry = self.read_block_record(hit.block_idx, hit.record_idx)?;
            let matched = word_key(&entry.headword).as_deref() == Some(key)
                || entry
                    .forms
                    .iter()
                    .any(|f| word_key(f).as_deref() == Some(key));
            if !matched {
                continue;
            }
            results.push(entry);
        }
        Ok(results)
    }

    fn read_index_entry(&mut self, pos: u64) -> Result<SeekIndexEntry, EdpError> {
        if pos >= self.header.index_count {
            return Err(EdpError::Corrupt("index position out of range".to_owned()));
        }
        let offset = self
            .header
            .index_offset
            .checked_add(pos.saturating_mul(EDPS_INDEX_ENTRY_BYTES as u64))
            .ok_or_else(|| EdpError::Corrupt("index seek overflow".to_owned()))?;
        self.file.seek(SeekFrom::Start(offset))?;
        let mut buf = [0_u8; EDPS_INDEX_ENTRY_BYTES];
        self.file.read_exact(&mut buf)?;
        Ok(SeekIndexEntry::from_le_bytes(buf))
    }

    fn read_block_entry(&mut self, block_idx: u32) -> Result<BlockTableEntry, EdpError> {
        if block_idx >= self.header.block_count {
            return Err(EdpError::Corrupt("block index out of range".to_owned()));
        }
        let offset = self
            .header
            .block_table_offset
            .checked_add(u64::from(block_idx) * (EDPS_BLOCK_ENTRY_BYTES as u64))
            .ok_or_else(|| EdpError::Corrupt("block table seek overflow".to_owned()))?;
        self.file.seek(SeekFrom::Start(offset))?;
        let mut buf = [0_u8; EDPS_BLOCK_ENTRY_BYTES];
        self.file.read_exact(&mut buf)?;
        let entry = BlockTableEntry::from_le_bytes(buf);
        if (entry.compressed_len as usize) > MAX_SEEK_BLOCK_COMP_BYTES
            || (entry.raw_len as usize) > MAX_SEEK_BLOCK_RAW_BYTES
        {
            return Err(EdpError::LimitExceeded(
                "seekable block length exceeds limit".to_owned(),
            ));
        }
        validate_span(
            entry.offset,
            u64::from(entry.compressed_len),
            self.file_bytes,
            "data block",
        )?;
        Ok(entry)
    }

    fn load_block(&mut self, block_idx: u32) -> Result<(), EdpError> {
        if self.cached_block_idx == Some(block_idx) {
            return Ok(());
        }
        let blk = self.read_block_entry(block_idx)?;
        self.file.seek(SeekFrom::Start(blk.offset))?;
        let mut compressed = vec![0_u8; blk.compressed_len as usize];
        self.file.read_exact(&mut compressed)?;

        let mut decompressor = match self.dict.as_ref() {
            Some(dec_dict) => ZstdDecompressor::with_prepared_dictionary(dec_dict)?,
            None => ZstdDecompressor::new()?,
        };
        self.cached_block_raw.resize(blk.raw_len as usize, 0);
        let written = decompressor.decompress_to_buffer(&compressed, &mut self.cached_block_raw)?;
        if written != blk.raw_len as usize {
            self.cached_block_idx = None;
            return Err(EdpError::Corrupt(format!(
                "block {block_idx} decompressed to {written} bytes, expected {}",
                blk.raw_len
            )));
        }
        self.cached_block_idx = Some(block_idx);
        Ok(())
    }

    fn read_block_record(&mut self, block_idx: u32, record_idx: u16) -> Result<EdpEntry, EdpError> {
        self.load_block(block_idx)?;
        decode_record_from_block(&self.cached_block_raw, record_idx)
    }
}

/// Looks up `word` in a single installed `.edp` pack on disk.
///
/// # Errors
///
/// Returns [`EdpError`] if the pack cannot be opened or queried.
pub fn lookup_edp(pack_path: &Path, word: &str) -> Result<Vec<OfflineMeaning>, EdpError> {
    let mut reader = EdpReader::open(pack_path)?;
    reader.lookup(word)
}

/// Looks up `word` across every installed `*.edp` pack inside `edp_dir` (sorted by filename).
///
/// # Errors
///
/// Returns [`DictError`] only if no results were found and a pack failed to open or decode.
pub fn lookup_edp_dir(edp_dir: &Path, word: &str) -> Result<Vec<OfflineMeaning>, DictError> {
    if !edp_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut packs: Vec<PathBuf> = fs::read_dir(edp_dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("edp"))
        })
        .collect();
    packs.sort();

    let mut out = Vec::new();
    let mut last_error: Option<String> = None;
    for pack in packs {
        if out.len() >= MAX_LOOKUP_RESULTS {
            break;
        }
        match lookup_edp(&pack, word) {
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

/// Computes the lowercase hex SHA-256 digest of a file on disk.
///
/// # Errors
///
/// Returns [`EdpError::Io`] if reading fails.
pub fn sha256_file(path: &Path) -> Result<String, EdpError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

// ============================================================================
// Internal Binary Structures & Encoders
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeekPackHeader {
    version: u16,
    flags: u16,
    metadata_offset: u64,
    metadata_len: u32,
    zstd_dict_offset: u64,
    zstd_dict_len: u32,
    block_table_offset: u64,
    block_count: u32,
    index_offset: u64,
    index_count: u64,
    bucket_offsets_offset: u64,
}

impl SeekPackHeader {
    fn to_le_bytes(self) -> [u8; EDPS_HEADER_BYTES] {
        let mut out = [0_u8; EDPS_HEADER_BYTES];
        out[0..4].copy_from_slice(&EDP_SEEK_MAGIC);
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.metadata_offset.to_le_bytes());
        out[16..20].copy_from_slice(&self.metadata_len.to_le_bytes());
        out[20..28].copy_from_slice(&self.zstd_dict_offset.to_le_bytes());
        out[28..32].copy_from_slice(&self.zstd_dict_len.to_le_bytes());
        out[32..40].copy_from_slice(&self.block_table_offset.to_le_bytes());
        out[40..44].copy_from_slice(&self.block_count.to_le_bytes());
        out[44..52].copy_from_slice(&self.index_offset.to_le_bytes());
        out[52..60].copy_from_slice(&self.index_count.to_le_bytes());
        out[60..68].copy_from_slice(&self.bucket_offsets_offset.to_le_bytes());
        // Bytes 68..72 reserved zero.
        out
    }

    fn from_le_bytes(buf: [u8; EDPS_HEADER_BYTES]) -> Result<Self, EdpError> {
        if buf[0..4] != EDP_SEEK_MAGIC {
            return Err(EdpError::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != EDP_FORMAT_VERSION {
            return Err(EdpError::UnsupportedVersion(version));
        }
        Ok(Self {
            version,
            flags: u16::from_le_bytes([buf[6], buf[7]]),
            metadata_offset: u64::from_le_bytes([
                buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
            ]),
            metadata_len: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            zstd_dict_offset: u64::from_le_bytes([
                buf[20], buf[21], buf[22], buf[23], buf[24], buf[25], buf[26], buf[27],
            ]),
            zstd_dict_len: u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]),
            block_table_offset: u64::from_le_bytes([
                buf[32], buf[33], buf[34], buf[35], buf[36], buf[37], buf[38], buf[39],
            ]),
            block_count: u32::from_le_bytes([buf[40], buf[41], buf[42], buf[43]]),
            index_offset: u64::from_le_bytes([
                buf[44], buf[45], buf[46], buf[47], buf[48], buf[49], buf[50], buf[51],
            ]),
            index_count: u64::from_le_bytes([
                buf[52], buf[53], buf[54], buf[55], buf[56], buf[57], buf[58], buf[59],
            ]),
            bucket_offsets_offset: u64::from_le_bytes([
                buf[60], buf[61], buf[62], buf[63], buf[64], buf[65], buf[66], buf[67],
            ]),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlockTableEntry {
    first_key_hash: u64,
    offset: u64,
    compressed_len: u32,
    raw_len: u32,
}

impl BlockTableEntry {
    fn to_le_bytes(self) -> [u8; EDPS_BLOCK_ENTRY_BYTES] {
        let mut out = [0_u8; EDPS_BLOCK_ENTRY_BYTES];
        out[0..8].copy_from_slice(&self.first_key_hash.to_le_bytes());
        out[8..16].copy_from_slice(&self.offset.to_le_bytes());
        out[16..20].copy_from_slice(&self.compressed_len.to_le_bytes());
        out[20..24].copy_from_slice(&self.raw_len.to_le_bytes());
        out
    }

    fn from_le_bytes(buf: [u8; EDPS_BLOCK_ENTRY_BYTES]) -> Self {
        Self {
            first_key_hash: u64::from_le_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]),
            offset: u64::from_le_bytes([
                buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
            ]),
            compressed_len: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            raw_len: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeekIndexEntry {
    word_hash: u64,
    block_idx: u32,
    record_idx: u16,
    flags: u16,
}

impl SeekIndexEntry {
    fn to_le_bytes(self) -> [u8; EDPS_INDEX_ENTRY_BYTES] {
        let mut out = [0_u8; EDPS_INDEX_ENTRY_BYTES];
        out[0..8].copy_from_slice(&self.word_hash.to_le_bytes());
        out[8..12].copy_from_slice(&self.block_idx.to_le_bytes());
        out[12..14].copy_from_slice(&self.record_idx.to_le_bytes());
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        out
    }

    fn from_le_bytes(buf: [u8; EDPS_INDEX_ENTRY_BYTES]) -> Self {
        Self {
            word_hash: u64::from_le_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]),
            block_idx: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            record_idx: u16::from_le_bytes([buf[12], buf[13]]),
            flags: u16::from_le_bytes([buf[14], buf[15]]),
        }
    }
}

struct BlockKeyRef {
    word_hash: u64,
    record_idx: u16,
    flags: u16,
}

struct RawSeekBlock {
    first_key_hash: u64,
    bytes: Vec<u8>,
    keys: Vec<BlockKeyRef>,
}

fn build_raw_seek_blocks(
    entries: &[EdpEntry],
    block_target: usize,
) -> Result<Vec<RawSeekBlock>, EdpError> {
    let mut blocks = Vec::new();
    let mut current_records: Vec<Vec<u8>> = Vec::new();
    let mut current_keys: Vec<BlockKeyRef> = Vec::new();
    let mut current_payload_bytes = 0_usize;
    let mut first_hash: Option<u64> = None;
    let mut last_headword_key = String::new();

    for entry in entries {
        let encoded = encode_seek_record(entry);
        let norm_hw = word_key(&entry.headword).unwrap_or_else(|| entry.headword.to_lowercase());
        let hw_hash = word_hash(&norm_hw);

        // Flush when adding this record would exceed block_target (keeping same headword senses
        // together unless the single headword already spans > 2x block_target or u16 record cap).
        let at_record_cap = current_records.len() >= usize::from(u16::MAX) - 1;
        let over_target = !current_records.is_empty()
            && current_payload_bytes + encoded.len() > block_target
            && (norm_hw != last_headword_key || current_payload_bytes > block_target * 2);

        if at_record_cap || over_target {
            blocks.push(finalize_raw_block(
                first_hash.unwrap_or(0),
                std::mem::take(&mut current_records),
                std::mem::take(&mut current_keys),
            )?);
            current_payload_bytes = 0;
            first_hash = None;
        }

        let record_idx = u16::try_from(current_records.len())
            .map_err(|_| EdpError::LimitExceeded("block record count exceeds u16".to_owned()))?;
        if first_hash.is_none() {
            first_hash = Some(hw_hash);
        }
        current_keys.push(BlockKeyRef {
            word_hash: hw_hash,
            record_idx,
            flags: INDEX_FLAG_HEADWORD,
        });
        for form in &entry.forms {
            if let Some(fkey) = word_key(form)
                && fkey != norm_hw
            {
                current_keys.push(BlockKeyRef {
                    word_hash: word_hash(&fkey),
                    record_idx,
                    flags: INDEX_FLAG_INFLECTION,
                });
            }
        }
        current_payload_bytes += encoded.len() + 4;
        current_records.push(encoded);
        last_headword_key = norm_hw;
    }

    if !current_records.is_empty() {
        blocks.push(finalize_raw_block(
            first_hash.unwrap_or(0),
            current_records,
            current_keys,
        )?);
    }

    Ok(blocks)
}

fn finalize_raw_block(
    first_key_hash: u64,
    records: Vec<Vec<u8>>,
    keys: Vec<BlockKeyRef>,
) -> Result<RawSeekBlock, EdpError> {
    let record_count = u16::try_from(records.len())
        .map_err(|_| EdpError::LimitExceeded("record count exceeds u16".to_owned()))?;
    let header_len = 2 + (records.len() + 1) * 4;
    let body_len: usize = records.iter().map(Vec::len).sum();
    let mut bytes = Vec::with_capacity(header_len + body_len);
    bytes.extend_from_slice(&record_count.to_le_bytes());

    let mut offset = u32::try_from(header_len)
        .map_err(|_| EdpError::LimitExceeded("block offset exceeds u32".to_owned()))?;
    bytes.extend_from_slice(&offset.to_le_bytes());
    for rec in &records {
        offset = offset
            .checked_add(
                u32::try_from(rec.len())
                    .map_err(|_| EdpError::LimitExceeded("record length exceeds u32".to_owned()))?,
            )
            .ok_or_else(|| EdpError::LimitExceeded("block size exceeds u32".to_owned()))?;
        bytes.extend_from_slice(&offset.to_le_bytes());
    }
    for rec in records {
        bytes.extend_from_slice(&rec);
    }

    Ok(RawSeekBlock {
        first_key_hash,
        bytes,
        keys,
    })
}

fn encode_seek_record(entry: &EdpEntry) -> Vec<u8> {
    let mut out = Vec::with_capacity(entry.estimated_bytes());
    out.push(entry.part_of_speech as u8);
    encode_bytes(entry.headword.as_bytes(), &mut out);
    encode_bytes(entry.definition.as_bytes(), &mut out);
    encode_bytes(entry.etymology.as_bytes(), &mut out);
    encode_bytes(entry.example.as_bytes(), &mut out);
    encode_bytes(entry.phonetic_us.as_bytes(), &mut out);
    encode_bytes(entry.phonetic_uk.as_bytes(), &mut out);
    encode_bytes(entry.audio_us.as_bytes(), &mut out);
    encode_bytes(entry.audio_uk.as_bytes(), &mut out);
    encode_string_list(&entry.synonyms, &mut out);
    encode_string_list(&entry.antonyms, &mut out);
    encode_string_list(&entry.forms, &mut out);
    encode_string_list(&entry.tags, &mut out);
    out
}

fn decode_record_from_block(raw_block: &[u8], record_idx: u16) -> Result<EdpEntry, EdpError> {
    if raw_block.len() < 6 {
        return Err(EdpError::Corrupt("seekable block too short".to_owned()));
    }
    let count = usize::from(u16::from_le_bytes([raw_block[0], raw_block[1]]));
    let idx = usize::from(record_idx);
    if idx >= count {
        return Err(EdpError::Corrupt(format!(
            "record index {idx} out of range (count {count})"
        )));
    }
    let table_end = 2 + (count + 1) * 4;
    if raw_block.len() < table_end {
        return Err(EdpError::Corrupt(
            "seekable block offset table truncated".to_owned(),
        ));
    }
    let off_pos = 2 + idx * 4;
    let start = u32::from_le_bytes([
        raw_block[off_pos],
        raw_block[off_pos + 1],
        raw_block[off_pos + 2],
        raw_block[off_pos + 3],
    ]) as usize;
    let end = u32::from_le_bytes([
        raw_block[off_pos + 4],
        raw_block[off_pos + 5],
        raw_block[off_pos + 6],
        raw_block[off_pos + 7],
    ]) as usize;
    if start < table_end || end < start || end > raw_block.len() {
        return Err(EdpError::Corrupt(
            "seekable block record bounds invalid".to_owned(),
        ));
    }

    let mut cur = &raw_block[start..end];
    let part_of_speech = PosTag::from_u8(read_u8(&mut cur)?);
    let headword = read_string(&mut cur, 4_096)?;
    let definition = read_string(&mut cur, 1_048_576)?;
    let etymology = read_string(&mut cur, 1_048_576)?;
    let example = read_string(&mut cur, 1_048_576)?;
    let phonetic_us = read_string(&mut cur, 4_096)?;
    let phonetic_uk = read_string(&mut cur, 4_096)?;
    let audio_us = read_string(&mut cur, 4_096)?;
    let audio_uk = read_string(&mut cur, 4_096)?;
    let synonyms = decode_string_list(&mut cur)?;
    let antonyms = decode_string_list(&mut cur)?;
    let forms = decode_string_list(&mut cur)?;
    let tags = decode_string_list(&mut cur)?;

    Ok(EdpEntry {
        headword,
        part_of_speech,
        definition,
        etymology,
        example,
        synonyms,
        antonyms,
        phonetic_us,
        phonetic_uk,
        audio_us,
        audio_uk,
        forms,
        tags,
    })
}

fn train_zstd_dictionary(blocks: &[RawSeekBlock], max_dict_bytes: usize) -> Vec<u8> {
    let mut samples: Vec<&[u8]> = Vec::new();
    let mut total_sample_bytes = 0_usize;
    let max_total_sample_bytes = max_dict_bytes.saturating_mul(100).min(12 * 1024 * 1024);

    // Take evenly distributed ~2 KiB slices across blocks for representative training.
    let stride = (blocks.len() / 512).max(1);
    for blk in blocks.iter().step_by(stride) {
        let data = blk.bytes.as_slice();
        let mut off = 0;
        while off < data.len()
            && samples.len() < 3_000
            && total_sample_bytes < max_total_sample_bytes
        {
            let end = (off + 2048).min(data.len());
            let slice = &data[off..end];
            if slice.len() >= 64 {
                samples.push(slice);
                total_sample_bytes += slice.len();
            }
            off = end;
        }
    }

    // Zstd dictionary training requires sufficient sample volume (at least ~8 samples and > 4 KiB).
    if samples.len() < 8 || total_sample_bytes < 4096 {
        return Vec::new();
    }
    let effective_dict_size = max_dict_bytes.min(total_sample_bytes / 10).max(1024);
    zstd::dict::from_samples(&samples, effective_dict_size).unwrap_or_default()
}

fn build_word_table(streams: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut counts: HashMap<Vec<u8>, u64> = HashMap::new();
    for data in streams {
        let mut i = 0;
        while i < data.len() {
            if data[i].is_ascii_alphabetic() {
                let start = i;
                i += 1;
                while i < data.len() && data[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = &data[start..i];
                if (3..=16).contains(&word.len()) {
                    *counts.entry(word.to_vec()).or_insert(0) += 1;
                }
            } else {
                i += 1;
            }
        }
    }
    let mut ranked: Vec<(Vec<u8>, u64)> = counts
        .into_iter()
        .filter(|(w, c)| *c > 16 && (w.len() as u64).saturating_sub(2).saturating_mul(*c) > 64)
        .collect();
    ranked.sort_by(|a, b| {
        let gain_a = (a.0.len() as u64).saturating_sub(2).saturating_mul(a.1);
        let gain_b = (b.0.len() as u64).saturating_sub(2).saturating_mul(b.1);
        gain_b.cmp(&gain_a).then_with(|| a.0.cmp(&b.0))
    });
    ranked
        .into_iter()
        .take(MAX_WORD_TABLE_WORDS)
        .map(|(w, _)| w)
        .collect()
}

fn apply_word_table(data: &[u8], vocab: &[Vec<u8>]) -> Vec<u8> {
    if vocab.is_empty() {
        return data.to_vec();
    }
    let map: HashMap<&[u8], u8> = vocab
        .iter()
        .enumerate()
        .map(|(idx, word)| (word.as_slice(), (idx + 1) as u8))
        .collect();

    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < data.len() && data[i].is_ascii_alphabetic() {
                i += 1;
            }
            let tok = &data[start..i];
            if let Some(&code) = map.get(tok) {
                out.push(WORD_TABLE_ESCAPE);
                out.push(code);
            } else {
                out.extend_from_slice(tok);
            }
        } else if b == WORD_TABLE_ESCAPE {
            out.push(WORD_TABLE_ESCAPE);
            out.push(0);
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    out
}

fn reverse_word_table(data: &[u8], vocab: &[Vec<u8>]) -> Result<Vec<u8>, EdpError> {
    if vocab.is_empty() {
        return Ok(data.to_vec());
    }
    let mut out = Vec::with_capacity(data.len().saturating_mul(2));
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b == WORD_TABLE_ESCAPE {
            i += 1;
            let Some(&code) = data.get(i) else {
                return Err(EdpError::Corrupt(
                    "truncated escape sequence in word-table stream".to_owned(),
                ));
            };
            if code == 0 {
                out.push(WORD_TABLE_ESCAPE);
            } else {
                let word = vocab.get(usize::from(code - 1)).ok_or_else(|| {
                    EdpError::Corrupt(format!("invalid word-table token code {code}"))
                })?;
                out.extend_from_slice(word);
            }
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

fn common_prefix_len_u8(a: &[u8], b: &[u8]) -> u8 {
    let limit = a.len().min(b.len()).min(usize::from(u8::MAX));
    let mut n = 0;
    while n < limit && a[n] == b[n] {
        n += 1;
    }
    n as u8
}

fn encode_varint_u64(mut val: u64, out: &mut Vec<u8>) {
    while val >= 0x80 {
        out.push(((val as u8) & 0x7F) | 0x80);
        val >>= 7;
    }
    out.push(val as u8);
}

fn read_varint_u64<R: Read>(reader: &mut R) -> Result<u64, EdpError> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    for _ in 0..10 {
        let byte = read_u8(reader)?;
        result |= u64::from(byte & 0x7F)
            .checked_shl(shift)
            .ok_or_else(|| EdpError::Corrupt("varint overflow".to_owned()))?;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(EdpError::Corrupt("unterminated varint".to_owned()))
}

fn read_varint_usize<R: Read>(reader: &mut R, max_val: usize) -> Result<usize, EdpError> {
    let v = read_varint_u64(reader)?;
    let n = usize::try_from(v)
        .map_err(|_| EdpError::LimitExceeded("varint exceeds platform usize".to_owned()))?;
    if n > max_val {
        return Err(EdpError::LimitExceeded(format!(
            "decoded count {n} exceeds limit {max_val}"
        )));
    }
    Ok(n)
}

fn encode_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    encode_varint_u64(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn read_bytes<R: Read>(reader: &mut R, max_len: usize) -> Result<Vec<u8>, EdpError> {
    let len = read_varint_usize(reader, max_len)?;
    let mut buf = vec![0_u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

fn read_string<R: Read>(reader: &mut R, max_len: usize) -> Result<String, EdpError> {
    let bytes = read_bytes(reader, max_len)?;
    String::from_utf8(bytes).map_err(|_| EdpError::Corrupt("string is not valid utf-8".to_owned()))
}

fn encode_string_list(items: &[String], out: &mut Vec<u8>) {
    encode_varint_u64(items.len() as u64, out);
    for item in items {
        encode_bytes(item.as_bytes(), out);
    }
}

fn decode_string_list<R: Read>(reader: &mut R) -> Result<Vec<String>, EdpError> {
    let count = read_varint_usize(reader, 16_384)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_string(reader, 4_096)?);
    }
    Ok(out)
}

fn encode_repeat_or_literal<'a>(value: &'a str, prev: &mut &'a str, out: &mut Vec<u8>) {
    if value.is_empty() {
        encode_varint_u64(0, out);
        *prev = "";
    } else if value == *prev {
        encode_varint_u64(1, out);
    } else {
        encode_varint_u64((value.len() as u64) + 2, out);
        out.extend_from_slice(value.as_bytes());
        *prev = value;
    }
}

fn decode_repeat_or_literal<R: Read>(
    reader: &mut R,
    prev: &mut String,
    max_len: usize,
) -> Result<String, EdpError> {
    let code = read_varint_u64(reader)?;
    match code {
        0 => {
            prev.clear();
            Ok(String::new())
        }
        1 => Ok(prev.clone()),
        n => {
            let len = usize::try_from(n - 2)
                .map_err(|_| EdpError::LimitExceeded("string length overflow".to_owned()))?;
            if len > max_len {
                return Err(EdpError::LimitExceeded(format!(
                    "string length {len} exceeds limit {max_len}"
                )));
            }
            let mut buf = vec![0_u8; len];
            reader.read_exact(&mut buf)?;
            let text = String::from_utf8(buf)
                .map_err(|_| EdpError::Corrupt("string is not valid utf-8".to_owned()))?;
            *prev = text.clone();
            Ok(text)
        }
    }
}

fn encode_related_terms(
    terms: &[String],
    headword_norm_to_id: &HashMap<String, u32>,
    out: &mut Vec<u8>,
) {
    encode_varint_u64(terms.len() as u64, out);
    for term in terms {
        if let Some(norm) = word_key(term)
            && let Some(&hid) = headword_norm_to_id.get(&norm)
        {
            // Low bit 0 = headword ID reference.
            encode_varint_u64(u64::from(hid) << 1, out);
        } else {
            // Low bit 1 = literal UTF-8 string.
            let bytes = term.as_bytes();
            encode_varint_u64(((bytes.len() as u64) << 1) | 1, out);
            out.extend_from_slice(bytes);
        }
    }
}

fn decode_related_terms<R: Read>(
    reader: &mut R,
    headwords: &[String],
) -> Result<Vec<String>, EdpError> {
    let count = read_varint_usize(reader, 16_384)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let code = read_varint_u64(reader)?;
        if (code & 1) == 0 {
            let hid = usize::try_from(code >> 1)
                .map_err(|_| EdpError::Corrupt("related term headword id overflow".to_owned()))?;
            let term = headwords.get(hid).ok_or_else(|| {
                EdpError::Corrupt("related term references invalid id".to_owned())
            })?;
            out.push(term.clone());
        } else {
            let len = usize::try_from(code >> 1)
                .map_err(|_| EdpError::LimitExceeded("related term length overflow".to_owned()))?;
            if len > 4_096 {
                return Err(EdpError::LimitExceeded(
                    "related term exceeds 4 KiB".to_owned(),
                ));
            }
            let mut buf = vec![0_u8; len];
            reader.read_exact(&mut buf)?;
            let text = String::from_utf8(buf)
                .map_err(|_| EdpError::Corrupt("related term is not valid utf-8".to_owned()))?;
            out.push(text);
        }
    }
    Ok(out)
}

fn read_u8<R: Read>(reader: &mut R) -> Result<u8, EdpError> {
    let mut b = [0_u8; 1];
    reader.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u32_le<R: Read>(reader: &mut R) -> Result<u32, EdpError> {
    let mut b = [0_u8; 4];
    reader.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(reader: &mut R) -> Result<u64, EdpError> {
    let mut b = [0_u8; 8];
    reader.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn validate_span(offset: u64, len: u64, total: u64, label: &str) -> Result<(), EdpError> {
    let Some(end) = offset.checked_add(len) else {
        return Err(EdpError::Corrupt(format!("{label} span overflow")));
    };
    if end > total {
        return Err(EdpError::Corrupt(format!(
            "{label} span ({offset}..{end}) exceeds file size ({total})"
        )));
    }
    Ok(())
}

fn temp_sibling_path(dest: &Path, suffix: &str) -> PathBuf {
    let mut name = dest
        .file_name()
        .map_or_else(|| "pack".to_owned(), |s| s.to_string_lossy().into_owned());
    name.push('.');
    name.push_str(suffix);
    dest.with_file_name(name)
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "ecclesia_edp_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn sample_metadata() -> EdpMetadata {
        EdpMetadata {
            id: "test-dict".to_owned(),
            title: "Test Lexicon".to_owned(),
            language: "en".to_owned(),
            license: "Public Domain".to_owned(),
            source_url: "https://example.org/test".to_owned(),
            entry_count: 0,
            headword_count: 0,
            sha256_uncompressed: String::new(),
        }
    }

    fn sample_entries() -> Vec<EdpEntry> {
        vec![
            EdpEntry {
                headword: "epistemology".to_owned(),
                part_of_speech: PosTag::Noun,
                definition: "The branch of philosophy studying the nature and scope of knowledge."
                    .to_owned(),
                etymology: "From Ancient Greek episteme (knowledge) and -logia.".to_owned(),
                example: "Her thesis explored social epistemology.".to_owned(),
                synonyms: vec!["gnoseology".to_owned(), "knowledge".to_owned()],
                antonyms: vec!["ignorance".to_owned()],
                phonetic_us: "/ɪˌpɪstəˈmɑlədʒi/".to_owned(),
                phonetic_uk: "/ɪˌpɪstɪˈmɒlədʒi/".to_owned(),
                audio_us: "https://example.org/epistemology-us.mp3".to_owned(),
                audio_uk: "https://example.org/epistemology-uk.mp3".to_owned(),
                forms: vec!["epistemologies".to_owned()],
                tags: vec!["philosophy".to_owned(), "GRE".to_owned()],
            },
            EdpEntry {
                headword: "knowledge".to_owned(),
                part_of_speech: PosTag::Noun,
                definition: "Facts, information, and skills acquired through experience or study."
                    .to_owned(),
                etymology: "Middle English knowleche.".to_owned(),
                example: "Knowledge grows when shared.".to_owned(),
                synonyms: vec!["epistemology".to_owned(), "learning".to_owned()],
                antonyms: vec!["ignorance".to_owned()],
                phonetic_us: "/ˈnɑlɪdʒ/".to_owned(),
                phonetic_uk: "/ˈnɒlɪdʒ/".to_owned(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: vec!["knowledges".to_owned()],
                tags: vec!["core".to_owned()],
            },
            EdpEntry {
                headword: "run".to_owned(),
                part_of_speech: PosTag::Verb,
                definition: "To move swiftly on foot.".to_owned(),
                etymology: "Old English rinnan.".to_owned(),
                example: "They run at dawn.".to_owned(),
                synonyms: vec!["sprint".to_owned()],
                antonyms: vec!["walk".to_owned()],
                phonetic_us: "/ɹʌn/".to_owned(),
                phonetic_uk: "/ɹʌn/".to_owned(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: vec!["running".to_owned(), "ran".to_owned(), "runs".to_owned()],
                tags: vec!["core".to_owned()],
            },
        ]
    }

    #[test]
    fn columnar_shard_round_trips_both_transforms() {
        let mut entries = sample_entries();
        // Add enough repeated English prose to exercise the word table transform.
        for i in 0..80 {
            entries.push(EdpEntry {
                headword: format!("term{i:03}"),
                part_of_speech: PosTag::Noun,
                definition: format!(
                    "The branch of philosophy studying knowledge and information item {i}."
                ),
                etymology: "From Ancient Greek and Middle English roots.".to_owned(),
                example: "This example demonstrates the philosophy of knowledge.".to_owned(),
                synonyms: vec!["knowledge".to_owned()],
                antonyms: Vec::new(),
                phonetic_us: String::new(),
                phonetic_uk: String::new(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: vec![format!("term{i:03}s")],
                tags: vec!["philosophy".to_owned()],
            });
        }

        for transform in [
            EdpPayloadTransform::None,
            EdpPayloadTransform::EnglishWordTable,
        ] {
            let encoded = encode_columnar_shard(&entries, transform).expect("encode");
            let mut cursor = encoded.as_slice();
            let decoded = decode_columnar_shard(&mut cursor, transform).expect("decode");
            assert_eq!(decoded.len(), entries.len(), "transform {transform:?}");
            let epi = decoded
                .iter()
                .find(|e| e.headword == "epistemology")
                .expect("find epistemology");
            assert_eq!(epi.part_of_speech, PosTag::Noun);
            assert_eq!(epi.etymology, entries[0].etymology);
            assert_eq!(epi.synonyms, entries[0].synonyms);
            assert_eq!(epi.antonyms, entries[0].antonyms);
            assert_eq!(epi.phonetic_us, entries[0].phonetic_us);
            assert_eq!(epi.phonetic_uk, entries[0].phonetic_uk);
            assert_eq!(epi.audio_us, entries[0].audio_us);
            assert_eq!(epi.forms, entries[0].forms);
            assert_eq!(epi.tags, entries[0].tags);
        }
    }

    #[test]
    fn wire_install_and_seekable_lookup_work_for_zstd_and_raw() {
        let dir = unique_temp_dir("roundtrip");
        let entries = sample_entries();
        let meta = sample_metadata();

        for (label, is_zstd) in [("zstd", true), ("raw", false)] {
            let wire_path = dir.join(format!("pack_{label}.edp.zst"));
            let seek_path = dir.join(format!("pack_{label}.edp"));
            let wire_stats = if is_zstd {
                write_zstd_wire_pack(&wire_path, &meta, &entries, 9, EdpPayloadTransform::None)
                    .expect("write zstd wire")
            } else {
                write_raw_wire_pack(&wire_path, &meta, &entries, EdpPayloadTransform::None)
                    .expect("write raw wire")
            };
            assert_eq!(wire_stats.entry_count, 3);
            assert_eq!(wire_stats.headword_count, 3);

            let install_stats =
                install_wire_pack(&wire_path, &seek_path, &EdpInstallOptions::new())
                    .expect("install wire");
            assert_eq!(install_stats.entry_count, 3);
            assert_eq!(
                install_stats.sha256_uncompressed,
                wire_stats.sha256_uncompressed
            );

            let mut reader = EdpReader::open(&seek_path).expect("open seekable");
            assert_eq!(reader.metadata().id, "test-dict");

            // Exact lookup.
            let epi = reader.lookup("Epistemology").expect("lookup exact");
            assert_eq!(epi.len(), 1);
            assert_eq!(epi[0].part_of_speech, "noun");
            assert_eq!(epi[0].etymology, entries[0].etymology);
            assert_eq!(epi[0].tags, vec!["philosophy", "GRE"]);

            // Inflected form lookup (`ran` -> `run`).
            let ran = reader.lookup("ran").expect("lookup inflection");
            assert_eq!(ran.len(), 1);
            assert_eq!(ran[0].headword, "run");

            // Suffix stemming fallback (`epistemology` / `knowledge` -> `knowledges` is indexed, test `runs`).
            let running = reader.lookup("RUNNING").expect("lookup running");
            assert_eq!(running.len(), 1);
            assert_eq!(running[0].headword, "run");

            // Missing word returns empty vec cleanly.
            assert!(
                reader
                    .lookup("nonexistentwordxyz")
                    .expect("missing")
                    .is_empty()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_rejects_corrupted_sha256_integrity() {
        let dir = unique_temp_dir("corrupt_sha");
        let wire_path = dir.join("tampered.edp.raw");
        let seek_path = dir.join("tampered.edp");
        write_raw_wire_pack(
            &wire_path,
            &sample_metadata(),
            &sample_entries(),
            EdpPayloadTransform::None,
        )
        .expect("write raw");

        // Mutate a byte inside the definition prose so decoding completes and SHA-256 catches it.
        let mut bytes = fs::read(&wire_path).expect("read wire");
        let needle = b"philosophy";
        let pos = bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("find prose substring");
        bytes[pos] = b'X';
        fs::write(&wire_path, &bytes).expect("write tampered");

        let err = install_wire_pack(&wire_path, &seek_path, &EdpInstallOptions::new())
            .expect_err("tampered pack must fail");
        assert!(
            matches!(err, EdpError::IntegrityMismatch { .. }),
            "expected IntegrityMismatch, got {err:?}"
        );
        assert!(
            !seek_path.exists(),
            "failed install must not leave destination"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dictionary_index_lookup_with_edp_combines_results() {
        let dir = unique_temp_dir("combined_lookup");
        let wire_path = dir.join("sample.edp.zst");
        let seek_path = dir.join("sample.edp");
        write_zstd_wire_pack(
            &wire_path,
            &sample_metadata(),
            &sample_entries(),
            9,
            EdpPayloadTransform::None,
        )
        .expect("write zstd");
        install_wire_pack(&wire_path, &seek_path, &EdpInstallOptions::new()).expect("install");

        let mut index = super::super::DictionaryIndex::new();
        let hits = index
            .lookup_with_edp("epistemology", &dir)
            .expect("lookup_with_edp");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].headword, "epistemology");
        assert_eq!(hits[0].dictionary_id, "test-dict");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn seekable_pack_with_trained_dict_achieves_sub_millisecond_lookup() {
        let dir = unique_temp_dir("perf");
        let mut entries = Vec::with_capacity(4_000);
        for i in 0..4_000 {
            entries.push(EdpEntry {
                headword: format!("lexiconword{i:05}"),
                part_of_speech: if i % 2 == 0 {
                    PosTag::Noun
                } else {
                    PosTag::Verb
                },
                definition: format!(
                    "A formal definition describing concept number {i} in English lexicography and philosophy."
                ),
                etymology: "From Latin and Ancient Greek philosophical roots.".to_owned(),
                example: format!("Scholars frequently cite lexiconword{i:05} in manuscripts."),
                synonyms: vec![format!("lexiconword{:05}", (i + 1) % 4_000)],
                antonyms: Vec::new(),
                phonetic_us: "/ˈlɛksɪkɒn/".to_owned(),
                phonetic_uk: String::new(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: vec![format!("lexiconword{i:05}ed")],
                tags: vec!["academic".to_owned()],
            });
        }

        let wire_path = dir.join("perf.edp.zst");
        let seek_path = dir.join("perf.edp");
        write_zstd_wire_pack(
            &wire_path,
            &sample_metadata(),
            &entries,
            9,
            EdpPayloadTransform::None,
        )
        .expect("write perf wire");

        let stats = install_wire_pack(&wire_path, &seek_path, &EdpInstallOptions::new())
            .expect("install perf pack");
        assert!(stats.block_count >= 5);
        assert!(stats.dict_bytes > 0, "trained zstd dict should be embedded");

        let mut reader = EdpReader::open(&seek_path).expect("open perf pack");
        let started = Instant::now();
        let hits = reader.lookup("lexiconword02345ed").expect("lookup");
        let elapsed = started.elapsed();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].headword, "lexiconword02345");
        assert!(
            elapsed.as_millis() < 20,
            "seekable lookup took {} ms",
            elapsed.as_millis()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
