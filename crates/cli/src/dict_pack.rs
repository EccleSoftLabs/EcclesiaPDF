//! Offline dictionary packer (`dict-pack`) supporting all 12 EcclesiaPDF corpora formats.
//!
//! Converts Kaikki JSONL, WordNet 3.0, Open English WordNet (ZIP/WNDB), Webster's
//! 1913 JSON, GNU CIDE (`.tar.xz`), The Century Dictionary Markdown, Moby Thesaurus II,
//! FreeDict StarDict (`.stardict.tar.xz`), tab-delimited lexicons (`.tsvdict[.gz]`), and
//! study vocabulary JSON packs (`.vocab.json[.gz]`) into columnar `EDP1` wire archives
//! (`.edp.br` / `.edp.zst`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::str::FromStr;

use brotli::CompressorWriter as BrotliCompressorWriter;
use ecclesia_features::dictionary::{
    DEFAULT_SHARD_TARGET_BYTES, EdpEntry, EdpError, EdpMetadata, EdpPayloadTransform, EdpWireCodec,
    EdpWireStats, HashingWriter, PosTag, count_unique_headwords, dictionary_plain_text,
    encode_columnar_shard, partition_entries_into_shards, plain_definition, word_hash, word_key,
    write_compressed_wire_file, write_sharded_payload,
};
use flate2::read::GzDecoder;
use serde_json::Value;
use zip::ZipArchive;

use crate::error::CliError;

/// Maximum uncompressed shard size buffered during streaming Kaikki packing (24 MiB).
const STREAMING_SHARD_BYTES: usize = 24 * 1024 * 1024;

/// Maximum entries buffered per streaming shard.
const STREAMING_SHARD_MAX_ENTRIES: usize = 120_000;

/// Supported input dictionary formats for `ecclesiapdf-cli dict-pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DictInputFormat {
    /// Detect input format automatically from filename, extension, or directory contents.
    Auto,
    /// Kaikki Wiktionary JSONL (`.jsonl` or `.jsonl.gz`).
    Kaikki,
    /// WordNet 3.0 directory (`data.{noun,verb,adj,adv}` + `*.exc`).
    Wordnet,
    /// Open English WordNet WNDB archive (`.zip` or directory).
    Oewn,
    /// Webster's 1913 compact JSON map (`websters-1913.json`).
    Webster,
    /// GNU CIDE archive (`gcide-*.tar.xz` or directory of `CIDE.*` files).
    Gcide,
    /// The Century Dictionary Markdown (`century.md`).
    Century,
    /// Moby Thesaurus II CSV rows (`mthesaur.txt`).
    Moby,
    /// StarDict dictionary (`.stardict.tar.xz` or folder with `.ifo`/`.idx`/`.dict`).
    Stardict,
    /// Tab-delimited lexicon dictionary (`.tsvdict` or `.tsvdict.gz`).
    LexiconTsv,
    /// Study vocabulary deck JSON (`.vocab.json[.gz]` or directory of decks).
    StudyVocab,
}

impl FromStr for DictInputFormat {
    type Err = CliError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "kaikki" | "jsonl" => Ok(Self::Kaikki),
            "wordnet" | "wndb" => Ok(Self::Wordnet),
            "oewn" => Ok(Self::Oewn),
            "webster" | "webster1913" => Ok(Self::Webster),
            "gcide" => Ok(Self::Gcide),
            "century" => Ok(Self::Century),
            "moby" | "thesaurus" => Ok(Self::Moby),
            "stardict" | "freedict" => Ok(Self::Stardict),
            "lexicon-tsv" | "tsvdict" => Ok(Self::LexiconTsv),
            "study-vocab" | "vocab-json" => Ok(Self::StudyVocab),
            other => Err(CliError::usage(format!(
                "invalid --format '{other}' (expected auto, kaikki, wordnet, oewn, webster, gcide, century, moby, stardict, lexicon-tsv, or study-vocab)"
            ))),
        }
    }
}

/// Request parameters for `ecclesiapdf-cli dict-pack`.
#[derive(Debug, Clone)]
pub struct DictPackRequest {
    /// Input file or directory path.
    pub input: PathBuf,
    /// Explicit or auto-detected source format.
    pub format: DictInputFormat,
    /// Destination directory or explicit wire output file path.
    pub output: PathBuf,
    /// Stable pack identifier (e.g. `"wordnet-3.0"`).
    pub id: String,
    /// Display title for the dictionary pack.
    pub title: String,
    /// ISO language code or pair (e.g. `"en"`, `"en-de"`).
    pub language: String,
    /// Content licence summary.
    pub license: String,
    /// Canonical attribution URL.
    pub source_url: String,
    /// Wire compression codec (`Brotli`, `Zstd`, or `Uncompressed`).
    pub wire_codec: EdpWireCodec,
    /// Optional compression level override (Brotli `1..=11`, Zstd `1..=22`).
    pub compression_level: Option<u32>,
    /// Optional prose pre-compression transform.
    pub transform: EdpPayloadTransform,
}

/// Summary report returned after packing a dictionary into a wire archive.
#[derive(Debug, Clone)]
pub struct DictPackReport {
    /// Resolved format used for parsing.
    pub format_name: &'static str,
    /// Written wire file path.
    pub wire_path: PathBuf,
    /// Wire codec name (`"brotli"`, `"zstd"`, `"raw"`).
    pub wire_codec: &'static str,
    /// Wire file statistics and SHA-256 digests.
    pub stats: EdpWireStats,
}

/// Packs an input dictionary source into an `EDP1` columnar wire archive.
///
/// # Errors
///
/// Returns [`CliError`] if the input cannot be parsed, compressed, or written.
pub fn pack_dictionary(req: &DictPackRequest) -> Result<DictPackReport, CliError> {
    let format = resolve_format(&req.input, req.format)?;
    let wire_path = resolve_wire_output_path(&req.output, &req.id, req.wire_codec);

    let metadata = EdpMetadata {
        id: req.id.clone(),
        title: req.title.clone(),
        language: req.language.clone(),
        license: req.license.clone(),
        source_url: req.source_url.clone(),
        entry_count: 0,
        headword_count: 0,
        sha256_uncompressed: String::new(),
    };

    let stats = if format == DictInputFormat::Kaikki {
        stream_pack_kaikki(
            &req.input,
            &wire_path,
            &metadata,
            req.wire_codec,
            req.compression_level,
            req.transform,
        )?
    } else {
        let entries = match format {
            DictInputFormat::LexiconTsv => parse_lexicon_tsv(&req.input)?,
            DictInputFormat::StudyVocab => parse_study_vocab(&req.input)?,
            DictInputFormat::Wordnet => parse_wordnet_dir(&req.input)?,
            DictInputFormat::Oewn => parse_oewn(&req.input)?,
            DictInputFormat::Webster => parse_webster_json(&req.input)?,
            DictInputFormat::Gcide => parse_gcide(&req.input)?,
            DictInputFormat::Century => parse_century_md(&req.input)?,
            DictInputFormat::Moby => parse_moby_txt(&req.input)?,
            DictInputFormat::Stardict => parse_stardict(&req.input)?,
            DictInputFormat::Auto | DictInputFormat::Kaikki => {
                return Err(CliError::processing("unexpected format branch"));
            }
        };
        if entries.is_empty() {
            return Err(CliError::processing(format!(
                "no dictionary entries parsed from {}",
                req.input.display()
            )));
        }
        write_entries_as_wire(
            &wire_path,
            &metadata,
            &entries,
            req.wire_codec,
            req.compression_level,
            req.transform,
        )?
    };

    Ok(DictPackReport {
        format_name: format_label(format),
        wire_path,
        wire_codec: req.wire_codec.as_str(),
        stats,
    })
}

fn format_label(fmt: DictInputFormat) -> &'static str {
    match fmt {
        DictInputFormat::Auto => "auto",
        DictInputFormat::Kaikki => "kaikki",
        DictInputFormat::Wordnet => "wordnet",
        DictInputFormat::Oewn => "oewn",
        DictInputFormat::Webster => "webster",
        DictInputFormat::Gcide => "gcide",
        DictInputFormat::Century => "century",
        DictInputFormat::Moby => "moby",
        DictInputFormat::Stardict => "stardict",
        DictInputFormat::LexiconTsv => "lexicon-tsv",
        DictInputFormat::StudyVocab => "study-vocab",
    }
}

fn resolve_format(input: &Path, explicit: DictInputFormat) -> Result<DictInputFormat, CliError> {
    if explicit != DictInputFormat::Auto {
        return Ok(explicit);
    }
    let name = input
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if input.is_dir() {
        if input.join("data.noun").is_file() {
            return Ok(DictInputFormat::Wordnet);
        }
        let has_study_vocab = fs::read_dir(input)?.filter_map(Result::ok).any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.ends_with(".vocab.json.gz") || n.ends_with(".vocab.json")
        });
        if has_study_vocab {
            return Ok(DictInputFormat::StudyVocab);
        }
        let has_ifo = fs::read_dir(input)?.filter_map(Result::ok).any(|e| {
            e.file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".ifo")
        });
        if has_ifo {
            return Ok(DictInputFormat::Stardict);
        }
        if input.join("CIDE.A").is_file() {
            return Ok(DictInputFormat::Gcide);
        }
        return Err(CliError::usage(format!(
            "could not auto-detect dictionary format for directory {}",
            input.display()
        )));
    }

    if name.ends_with(".tsvdict.gz") || name.ends_with(".tsvdict") {
        Ok(DictInputFormat::LexiconTsv)
    } else if name.ends_with(".vocab.json.gz") || name.ends_with(".vocab.json") {
        Ok(DictInputFormat::StudyVocab)
    } else if name.ends_with(".jsonl.gz") || name.ends_with(".jsonl") {
        Ok(DictInputFormat::Kaikki)
    } else if name.ends_with(".stardict.tar.xz") || name.ends_with(".ifo") {
        Ok(DictInputFormat::Stardict)
    } else if name.contains("gcide") && name.ends_with(".tar.xz") {
        Ok(DictInputFormat::Gcide)
    } else if name.ends_with(".zip") {
        Ok(DictInputFormat::Oewn)
    } else if name.contains("webster") && name.ends_with(".json") {
        Ok(DictInputFormat::Webster)
    } else if name.ends_with(".md") {
        Ok(DictInputFormat::Century)
    } else if name.contains("mthesaur") || name.ends_with(".txt") {
        Ok(DictInputFormat::Moby)
    } else {
        Err(CliError::usage(format!(
            "could not auto-detect dictionary format for {}",
            input.display()
        )))
    }
}

fn resolve_wire_output_path(output: &Path, id: &str, codec: EdpWireCodec) -> PathBuf {
    let lower = output.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".edp.br") || lower.ends_with(".edp.zst") || lower.ends_with(".edp.raw") {
        output.to_path_buf()
    } else {
        output.join(format!("{id}.{}", codec.file_extension()))
    }
}

fn write_entries_as_wire(
    dest_path: &Path,
    metadata: &EdpMetadata,
    entries: &[EdpEntry],
    codec: EdpWireCodec,
    level_override: Option<u32>,
    transform: EdpPayloadTransform,
) -> Result<EdpWireStats, CliError> {
    let shards = partition_entries_into_shards(entries, DEFAULT_SHARD_TARGET_BYTES);
    let mut full_meta = metadata.clone();
    full_meta.entry_count = entries.len() as u64;
    full_meta.headword_count = count_unique_headwords(entries);

    let stats = write_compressed_wire_file(dest_path, codec, transform, &full_meta, |file| {
        compress_writer(file, codec, level_override, |out| {
            write_sharded_payload(out, &shards, transform)
        })
    })
    .map_err(edp_err)?;

    Ok(stats)
}

fn compress_writer<F>(
    file: &mut File,
    codec: EdpWireCodec,
    level_override: Option<u32>,
    write_fn: F,
) -> Result<(u64, String, u32), EdpError>
where
    F: FnOnce(&mut dyn Write) -> Result<u32, EdpError>,
{
    match codec {
        EdpWireCodec::Uncompressed => {
            let mut hw = HashingWriter::new(BufWriter::with_capacity(128 * 1024, file));
            let shards = write_fn(&mut hw)?;
            hw.flush()?;
            let (_buf, bytes, digest) = hw.into_inner_and_digest();
            Ok((bytes, digest, shards))
        }
        EdpWireCodec::Brotli => {
            let quality = level_override.unwrap_or(11).clamp(1, 11);
            let encoder = BrotliCompressorWriter::new(file, 64 * 1024, quality, 24);
            let mut hw = HashingWriter::new(encoder);
            let shards = write_fn(&mut hw)?;
            hw.flush()?;
            let (encoder, bytes, digest) = hw.into_inner_and_digest();
            encoder.finish()?;
            Ok((bytes, digest, shards))
        }
        EdpWireCodec::Zstd => {
            let level = i32::try_from(level_override.unwrap_or(22).clamp(1, 22)).unwrap_or(22);
            let mut encoder = zstd::stream::write::Encoder::new(file, level)?;
            let _ = encoder.long_distance_matching(true);
            let _ = encoder.window_log(27);
            let mut hw = HashingWriter::new(encoder);
            let shards = write_fn(&mut hw)?;
            hw.flush()?;
            let (encoder, bytes, digest) = hw.into_inner_and_digest();
            encoder.finish()?;
            Ok((bytes, digest, shards))
        }
    }
}

fn edp_err(err: EdpError) -> CliError {
    match &err {
        EdpError::Io(_) => CliError::io(err.to_string()),
        _ => CliError::processing(err.to_string()),
    }
}

// ============================================================================
// 1. Streaming Kaikki JSONL / JSONL.GZ Packer (bounded RAM even on 3.2 GiB!)
// ============================================================================

struct SpoolFileGuard {
    path: PathBuf,
}

impl Drop for SpoolFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn stream_pack_kaikki(
    input: &Path,
    dest_path: &Path,
    metadata: &EdpMetadata,
    codec: EdpWireCodec,
    level_override: Option<u32>,
    transform: EdpPayloadTransform,
) -> Result<EdpWireStats, CliError> {
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let spool_path = dest_path.with_extension("shards.spool.tmp");
    let _guard = SpoolFileGuard {
        path: spool_path.clone(),
    };
    let mut spool_writer = BufWriter::with_capacity(256 * 1024, File::create(&spool_path)?);

    let file = File::open(input)?;
    let is_gz = has_gzip_magic(input)?;
    let mut reader: Box<dyn BufRead> = if is_gz {
        Box::new(BufReader::with_capacity(
            128 * 1024,
            GzDecoder::new(BufReader::with_capacity(128 * 1024, file)),
        ))
    } else {
        Box::new(BufReader::with_capacity(256 * 1024, file))
    };

    let mut shard_buf: Vec<EdpEntry> = Vec::new();
    let mut shard_est_bytes = 0_usize;
    let mut shard_count = 0_u32;
    let mut total_entries = 0_u64;
    let mut unique_hw_hashes: HashSet<u64> = HashSet::new();
    let mut last_hw_key = String::new();
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let parsed = extract_kaikki_entries(&val);
        if parsed.is_empty() {
            continue;
        }
        let cur_key =
            word_key(&parsed[0].headword).unwrap_or_else(|| parsed[0].headword.to_lowercase());
        unique_hw_hashes.insert(word_hash(&cur_key));

        let batch_est: usize = parsed.iter().map(EdpEntry::estimated_bytes).sum();
        if !shard_buf.is_empty()
            && cur_key != last_hw_key
            && (shard_est_bytes + batch_est >= STREAMING_SHARD_BYTES
                || shard_buf.len() >= STREAMING_SHARD_MAX_ENTRIES)
        {
            let encoded = encode_columnar_shard(&shard_buf, transform).map_err(edp_err)?;
            spool_writer.write_all(&encoded)?;
            shard_count = shard_count
                .checked_add(1)
                .ok_or_else(|| CliError::processing("kaikki shard count overflow"))?;
            shard_buf.clear();
            shard_est_bytes = 0;
        }

        total_entries = total_entries.saturating_add(parsed.len() as u64);
        shard_est_bytes += batch_est;
        shard_buf.extend(parsed);
        last_hw_key = cur_key;
    }

    if !shard_buf.is_empty() {
        let encoded = encode_columnar_shard(&shard_buf, transform).map_err(edp_err)?;
        spool_writer.write_all(&encoded)?;
        shard_count = shard_count
            .checked_add(1)
            .ok_or_else(|| CliError::processing("kaikki shard count overflow"))?;
        shard_buf.clear();
    }
    spool_writer.flush()?;
    drop(spool_writer);

    if total_entries == 0 || shard_count == 0 {
        return Err(CliError::processing(format!(
            "no English entries found in Kaikki file {}",
            input.display()
        )));
    }

    let mut full_meta = metadata.clone();
    full_meta.entry_count = total_entries;
    full_meta.headword_count = unique_hw_hashes.len() as u64;

    let stats = write_compressed_wire_file(dest_path, codec, transform, &full_meta, |file| {
        compress_writer(file, codec, level_override, |out| {
            out.write_all(&shard_count.to_le_bytes())?;
            let mut spool = BufReader::with_capacity(256 * 1024, File::open(&spool_path)?);
            io::copy(&mut spool, out)?;
            Ok(shard_count)
        })
    })
    .map_err(edp_err)?;

    Ok(stats)
}

fn extract_kaikki_entries(val: &Value) -> Vec<EdpEntry> {
    let headword = val.get("word").and_then(Value::as_str).unwrap_or("").trim();
    if headword.is_empty() {
        return Vec::new();
    }
    let lang = val.get("lang_code").and_then(Value::as_str).unwrap_or("");
    if !lang.is_empty() && lang != "en" {
        return Vec::new();
    }
    let Some(senses) = val.get("senses").and_then(Value::as_array) else {
        return Vec::new();
    };
    if senses.is_empty() {
        return Vec::new();
    }

    let pos = val
        .get("pos")
        .and_then(Value::as_str)
        .map(PosTag::from_label)
        .unwrap_or(PosTag::Other);
    let etymology = val
        .get("etymology_text")
        .and_then(Value::as_str)
        .map(plain_definition)
        .unwrap_or_default();

    let mut phonetic_us = String::new();
    let mut phonetic_uk = String::new();
    let mut audio_us = String::new();
    let mut audio_uk = String::new();
    if let Some(sounds) = val.get("sounds").and_then(Value::as_array) {
        for sound in sounds {
            let stags = collect_json_strings(sound.get("tags")).join(" ");
            let is_uk = stags.contains("UK")
                || stags.contains("British")
                || stags.contains("Received-Pronunciation");
            let is_us = stags.contains("US") || stags.contains("General-American");
            let ipa = sound
                .get("ipa")
                .or_else(|| sound.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let audio = sound
                .get("mp3_url")
                .or_else(|| sound.get("audio"))
                .and_then(Value::as_str)
                .filter(|u| u.starts_with("https://"))
                .unwrap_or("");
            let target_ipa = if is_uk {
                &mut phonetic_uk
            } else {
                &mut phonetic_us
            };
            let target_audio = if is_uk { &mut audio_uk } else { &mut audio_us };
            if !ipa.is_empty() && (target_ipa.is_empty() || is_us) {
                *target_ipa = ipa.to_owned();
            }
            if !audio.is_empty() && (target_audio.is_empty() || is_us) {
                *target_audio = audio.to_owned();
            }
        }
    }

    let hw_norm = word_key(headword);
    let mut forms = Vec::new();
    if let Some(form_arr) = val.get("forms").and_then(Value::as_array) {
        for f in form_arr {
            if let Some(form_str) = f.get("form").and_then(Value::as_str) {
                let trimmed = form_str.trim();
                if !trimmed.is_empty()
                    && trimmed.len() <= 80
                    && !trimmed.contains('\n')
                    && word_key(trimmed) != hw_norm
                {
                    push_unique_ci(&mut forms, trimmed);
                }
            }
        }
    }

    let block_syns = collect_kaikki_related_words(val.get("synonyms"));
    let block_ants = collect_kaikki_related_words(val.get("antonyms"));

    let mut entries = Vec::new();
    for (sense_idx, sense) in senses.iter().enumerate() {
        let raw_def = sense
            .get("glosses")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().rev().find_map(Value::as_str))
            .unwrap_or("");
        let definition = dictionary_plain_text(raw_def);
        if definition.is_empty() {
            continue;
        }
        let mut examples = Vec::new();
        if let Some(ex_arr) = sense.get("examples").and_then(Value::as_array) {
            for ex in ex_arr.iter().take(2) {
                if let Some(text) = ex.get("text").and_then(Value::as_str) {
                    let clean = plain_definition(text);
                    if !clean.is_empty() {
                        examples.push(clean);
                    }
                }
            }
        }
        let mut syns = if sense_idx == 0 {
            block_syns.clone()
        } else {
            Vec::new()
        };
        for s in collect_kaikki_related_words(sense.get("synonyms")) {
            push_unique_ci(&mut syns, &s);
        }
        let mut ants = if sense_idx == 0 {
            block_ants.clone()
        } else {
            Vec::new()
        };
        for a in collect_kaikki_related_words(sense.get("antonyms")) {
            push_unique_ci(&mut ants, &a);
        }
        let mut tags = Vec::new();
        for t in collect_json_strings(sense.get("tags"))
            .into_iter()
            .chain(collect_json_strings(sense.get("topics")))
        {
            if t.len() <= 32 && tags.len() < 8 {
                push_unique_ci(&mut tags, &t);
            }
        }

        entries.push(EdpEntry {
            headword: headword.to_owned(),
            part_of_speech: pos,
            definition,
            etymology: if sense_idx == 0 {
                etymology.clone()
            } else {
                String::new()
            },
            example: examples.join("\n"),
            synonyms: syns,
            antonyms: ants,
            phonetic_us: phonetic_us.clone(),
            phonetic_uk: phonetic_uk.clone(),
            audio_us: audio_us.clone(),
            audio_uk: audio_uk.clone(),
            forms: if sense_idx == 0 {
                forms.clone()
            } else {
                Vec::new()
            },
            tags,
        });
    }
    entries
}

// ============================================================================
// 2. Tab-Delimited Lexicon (.tsvdict[.gz]) Parser
// ============================================================================

fn parse_lexicon_tsv(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let text = read_text_maybe_gz(input)?;
    let mut entries: Vec<EdpEntry> = Vec::new();
    let mut redirects: HashMap<String, Vec<String>> = HashMap::new();

    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 2
            && let Some(target) = parts[1].strip_prefix('@')
        {
            if let Some(tkey) = word_key(target) {
                redirects.entry(tkey).or_default().push(parts[0].to_owned());
            }
            continue;
        }
        if parts.len() < 4 {
            continue;
        }
        let headword = if parts[1].is_empty() {
            parts[0].trim()
        } else {
            parts[1].trim()
        };
        if headword.is_empty() {
            continue;
        }
        let ipa = parts[2].trim();
        for sense_raw in &parts[3..] {
            let mut fields = sense_raw.split('\x1f');
            let pos_raw = fields.next().unwrap_or("");
            let def_raw = fields.next().unwrap_or("");
            let ex_raw = fields.next().unwrap_or("");
            let syn_raw = fields.next().unwrap_or("");
            let definition = dictionary_plain_text(def_raw);
            if definition.is_empty() {
                continue;
            }
            let synonyms: Vec<String> = syn_raw
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            entries.push(EdpEntry {
                headword: headword.to_owned(),
                part_of_speech: PosTag::from_label(pos_raw),
                definition,
                etymology: String::new(),
                example: plain_definition(ex_raw),
                synonyms,
                antonyms: Vec::new(),
                phonetic_us: ipa.to_owned(),
                phonetic_uk: String::new(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: Vec::new(),
                tags: Vec::new(),
            });
        }
    }

    attach_forms_by_headword(&mut entries, &redirects);
    Ok(entries)
}

// ============================================================================
// 3. Study Vocabulary Packs (.vocab.json[.gz] or directory of 11 decks)
// ============================================================================

fn parse_study_vocab(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let mut files = Vec::new();
    if input.is_dir() {
        for entry in fs::read_dir(input)? {
            let path = entry?.path();
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if path.is_file()
                && (name.ends_with(".vocab.json.gz") || name.ends_with(".vocab.json"))
            {
                files.push(path);
            }
        }
        files.sort();
    } else {
        files.push(input.to_path_buf());
    }
    if files.is_empty() {
        return Err(CliError::processing(format!(
            "no .vocab.json[.gz] files found in {}",
            input.display()
        )));
    }

    // Deduplicate words across the 11 GRE/SAT decks while merging deck tags.
    let mut by_word: HashMap<String, Vec<EdpEntry>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for path in files {
        let text = read_text_maybe_gz(&path)?;
        let val: Value = serde_json::from_str(&text)?;
        let deck_id = val
            .get("pack")
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("vocab")
            .to_owned();
        let Some(words) = val.get("words").and_then(Value::as_array) else {
            continue;
        };
        for item in words {
            let Some(headword) = item
                .get("word")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let key = word_key(headword).unwrap_or_else(|| headword.to_lowercase());
            let mut deck_tags = vec!["GRE".to_owned(), deck_id.clone()];
            for src in collect_json_strings(item.get("sources")) {
                push_unique_ci(&mut deck_tags, &src);
            }

            if let Some(existing_list) = by_word.get_mut(&key) {
                for entry in existing_list.iter_mut() {
                    for t in &deck_tags {
                        push_unique_ci(&mut entry.tags, t);
                    }
                }
                continue;
            }

            let forms = collect_json_strings(item.get("forms"));
            let phonetic_us = item
                .get("ipa")
                .and_then(|i| i.get("us"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let phonetic_uk = item
                .get("ipa")
                .and_then(|i| i.get("uk"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let audio_us = item
                .get("audio")
                .and_then(|a| a.get("us"))
                .and_then(Value::as_str)
                .filter(|u| u.starts_with("https://"))
                .unwrap_or("")
                .to_owned();
            let audio_uk = item
                .get("audio")
                .and_then(|a| a.get("uk"))
                .and_then(Value::as_str)
                .filter(|u| u.starts_with("https://"))
                .unwrap_or("")
                .to_owned();
            let etymology = item
                .get("etymology")
                .and_then(Value::as_str)
                .map(plain_definition)
                .unwrap_or_default();
            let word_syns = collect_json_strings(item.get("synonyms"));
            let word_ants = collect_json_strings(item.get("antonyms"));

            let Some(senses) = item.get("senses").and_then(Value::as_array) else {
                continue;
            };
            let mut word_entries = Vec::new();
            for (idx, sense) in senses.iter().enumerate() {
                let raw_def = sense
                    .get("definition")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let definition = dictionary_plain_text(raw_def);
                if definition.is_empty() {
                    continue;
                }
                let pos = sense
                    .get("pos")
                    .and_then(Value::as_str)
                    .map(PosTag::from_label)
                    .unwrap_or(PosTag::Other);
                let mut example = sense
                    .get("example")
                    .and_then(Value::as_str)
                    .map(plain_definition)
                    .unwrap_or_default();
                if example.is_empty()
                    && let Some(quotes) = sense.get("quotations").and_then(Value::as_array)
                    && let Some(first_q) = quotes
                        .iter()
                        .find_map(|q| q.get("text").and_then(Value::as_str))
                {
                    example = plain_definition(first_q);
                }
                let mut syns = if idx == 0 {
                    word_syns.clone()
                } else {
                    Vec::new()
                };
                for s in collect_json_strings(sense.get("synonyms")) {
                    push_unique_ci(&mut syns, &s);
                }
                let mut ants = if idx == 0 {
                    word_ants.clone()
                } else {
                    Vec::new()
                };
                for a in collect_json_strings(sense.get("antonyms")) {
                    push_unique_ci(&mut ants, &a);
                }
                let mut tags = deck_tags.clone();
                for t in collect_json_strings(sense.get("tags")) {
                    push_unique_ci(&mut tags, &t);
                }

                word_entries.push(EdpEntry {
                    headword: headword.to_owned(),
                    part_of_speech: pos,
                    definition,
                    etymology: if idx == 0 {
                        etymology.clone()
                    } else {
                        String::new()
                    },
                    example,
                    synonyms: syns,
                    antonyms: ants,
                    phonetic_us: phonetic_us.clone(),
                    phonetic_uk: phonetic_uk.clone(),
                    audio_us: audio_us.clone(),
                    audio_uk: audio_uk.clone(),
                    forms: if idx == 0 { forms.clone() } else { Vec::new() },
                    tags,
                });
            }
            if !word_entries.is_empty() {
                order.push(key.clone());
                by_word.insert(key, word_entries);
            }
        }
    }

    let mut out = Vec::new();
    for key in order {
        if let Some(list) = by_word.remove(&key) {
            out.extend(list);
        }
    }
    Ok(out)
}

// ============================================================================
// 4 & 5. WordNet 3.0 & Open English WordNet 2025 (WNDB / ZIP)
// ============================================================================

fn parse_wordnet_dir(dir: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let mut entries = Vec::new();
    let mut forms_map: HashMap<String, Vec<String>> = HashMap::new();
    for name in ["data.noun", "data.verb", "data.adj", "data.adv"] {
        let p = dir.join(name);
        if p.is_file() {
            let text = fs::read_to_string(&p)?;
            parse_wordnet_data_text(&text, &mut entries);
        }
    }
    for name in ["noun.exc", "verb.exc", "adj.exc", "adv.exc"] {
        let p = dir.join(name);
        if p.is_file() {
            let text = fs::read_to_string(&p)?;
            parse_wordnet_exc_text(&text, &mut forms_map);
        }
    }
    attach_forms_by_headword(&mut entries, &forms_map);
    Ok(entries)
}

fn parse_oewn(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    if input.is_dir() {
        return parse_wordnet_dir(input);
    }
    let file = File::open(input)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| CliError::processing(format!("invalid oewn zip archive: {e}")))?;

    let mut entries = Vec::new();
    let mut forms_map: HashMap<String, Vec<String>> = HashMap::new();

    for i in 0..archive.len() {
        let mut zf = archive
            .by_index(i)
            .map_err(|e| CliError::processing(format!("failed reading zip entry {i}: {e}")))?;
        let name = zf
            .name()
            .map_err(|e| CliError::processing(format!("invalid zip entry name at {i}: {e}")))?
            .into_owned();
        let file_name = name.rsplit('/').next().unwrap_or(&name);
        if matches!(
            file_name,
            "data.noun" | "data.verb" | "data.adj" | "data.adv"
        ) {
            let mut text = String::new();
            zf.read_to_string(&mut text)?;
            parse_wordnet_data_text(&text, &mut entries);
        } else if matches!(file_name, "noun.exc" | "verb.exc" | "adj.exc" | "adv.exc") {
            let mut text = String::new();
            zf.read_to_string(&mut text)?;
            parse_wordnet_exc_text(&text, &mut forms_map);
        }
    }

    attach_forms_by_headword(&mut entries, &forms_map);
    Ok(entries)
}

fn parse_wordnet_data_text(text: &str, out: &mut Vec<EdpEntry>) {
    for line in text.lines() {
        if line.len() < 10 || !line.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        let Some((meta, gloss_raw)) = line.split_once('|') else {
            continue;
        };
        let mut tokens = meta.split_whitespace();
        let _offset = tokens.next();
        let _lex_filenum = tokens.next();
        let Some(pos_tok) = tokens.next() else {
            continue;
        };
        let Some(count_hex) = tokens.next() else {
            continue;
        };
        let Ok(word_count) = usize::from_str_radix(count_hex, 16) else {
            continue;
        };
        if word_count == 0 || word_count > 255 {
            continue;
        }
        let pos = PosTag::from_label(pos_tok);
        let gloss = gloss_raw.trim();
        let (def_raw, examples) = split_wordnet_gloss(gloss);
        let definition = dictionary_plain_text(def_raw);
        if definition.is_empty() {
            continue;
        }

        let mut words = Vec::with_capacity(word_count);
        for _ in 0..word_count {
            let Some(mut w) = tokens.next() else {
                break;
            };
            let _lex_id = tokens.next();
            if let Some(s) = w
                .strip_suffix("(ip)")
                .or_else(|| w.strip_suffix("(a)"))
                .or_else(|| w.strip_suffix("(p)"))
            {
                w = s;
            }
            words.push(w.replace('_', " "));
        }

        for word in &words {
            let mut syns = Vec::new();
            for other in &words {
                if !other.eq_ignore_ascii_case(word) {
                    push_unique_ci(&mut syns, other);
                }
            }
            out.push(EdpEntry {
                headword: word.clone(),
                part_of_speech: pos,
                definition: definition.clone(),
                etymology: String::new(),
                example: examples.clone(),
                synonyms: syns,
                antonyms: Vec::new(),
                phonetic_us: String::new(),
                phonetic_uk: String::new(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: Vec::new(),
                tags: Vec::new(),
            });
        }
    }
}

fn parse_wordnet_exc_text(text: &str, forms_map: &mut HashMap<String, Vec<String>>) {
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let Some(inflected_raw) = tokens.next() else {
            continue;
        };
        let inflected = inflected_raw.replace('_', " ");
        for lemma_raw in tokens.take(16) {
            if let Some(lkey) = word_key(lemma_raw) {
                forms_map.entry(lkey).or_default().push(inflected.clone());
            }
        }
    }
}

fn split_wordnet_gloss(gloss: &str) -> (&str, String) {
    let Some(first_quote) = gloss.find('"') else {
        return (gloss, String::new());
    };
    let def = gloss[..first_quote].trim().trim_end_matches(';').trim();
    let mut examples = String::new();
    let mut rem = &gloss[first_quote..];
    while let Some(start) = rem.find('"') {
        let after = &rem[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        if !examples.is_empty() {
            examples.push('\n');
        }
        examples.push_str(&after[..end]);
        rem = &after[end + 1..];
    }
    (def, examples)
}

// ============================================================================
// 6. Webster's 1913 JSON Parser
// ============================================================================

fn parse_webster_json(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let raw = fs::read_to_string(input)?;
    let val: Value = serde_json::from_str(&raw)?;
    let Some(map) = val.as_object() else {
        return Err(CliError::processing(
            "webster JSON root is not an object map",
        ));
    };
    let mut entries = Vec::with_capacity(map.len());
    for (word, def_val) in map {
        let Some(def_raw) = def_val.as_str() else {
            continue;
        };
        let headword = word.trim();
        let definition = plain_definition(def_raw);
        if headword.is_empty() || definition.is_empty() {
            continue;
        }
        entries.push(EdpEntry {
            headword: headword.to_owned(),
            part_of_speech: PosTag::Other,
            definition,
            etymology: String::new(),
            example: String::new(),
            synonyms: Vec::new(),
            antonyms: Vec::new(),
            phonetic_us: String::new(),
            phonetic_uk: String::new(),
            audio_us: String::new(),
            audio_uk: String::new(),
            forms: Vec::new(),
            tags: vec!["classic".to_owned()],
        });
    }
    Ok(entries)
}

// ============================================================================
// 7. GNU CIDE (gcide-0.54.tar.xz) Parser
// ============================================================================

fn parse_gcide(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let mut entries = Vec::new();
    if input.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(input)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("CIDE."))
            })
            .collect();
        files.sort();
        for p in files {
            let raw = fs::read(&p)?;
            parse_gcide_letter_bytes(&raw, &mut entries);
        }
    } else {
        read_tar_xz(input, |name, data| {
            let fname = name.rsplit('/').next().unwrap_or(name);
            if fname.starts_with("CIDE.") {
                parse_gcide_letter_bytes(data, &mut entries);
            }
            Ok(())
        })?;
    }
    Ok(entries)
}

fn parse_gcide_letter_bytes(raw: &[u8], out: &mut Vec<EdpEntry>) {
    // GCIDE files are ISO-8859-1 / ASCII with XML-like markup tags.
    let text: String = raw.iter().map(|&b| char::from(b)).collect();
    let mut rest = text.as_str();
    let mut last_headword = String::new();
    let mut last_pos = PosTag::Other;

    while let Some(start) = rest.find("<p>") {
        let after = &rest[start + 3..];
        let Some(end) = after.find("</p>") else {
            break;
        };
        let block = &after[..end];
        rest = &after[end + 4..];

        let headword_raw = extract_tag_inner(block, "ent")
            .or_else(|| extract_tag_inner(block, "hw"))
            .map(clean_gcide_headword);
        let headword = match headword_raw {
            Some(hw) if !hw.is_empty() => {
                last_headword = hw.clone();
                hw
            }
            _ => {
                if last_headword.is_empty() {
                    continue;
                }
                last_headword.clone()
            }
        };

        let pos = match extract_tag_inner(block, "pos") {
            Some(pos_raw) => {
                let parsed = PosTag::from_label(&plain_definition(pos_raw));
                last_pos = parsed;
                parsed
            }
            None => last_pos,
        };

        let etymology = extract_tag_inner(block, "ety")
            .map(clean_gcide_prose)
            .unwrap_or_default();
        let example = extract_tag_inner(block, "q")
            .map(clean_gcide_prose)
            .unwrap_or_default();
        let mut synonyms = Vec::new();
        if let Some(syn_raw) = extract_tag_inner(block, "syn") {
            let cleaned = plain_definition(syn_raw);
            let body = cleaned
                .trim_start_matches("Syn.")
                .trim_start_matches("--")
                .trim();
            for item in body.split(',') {
                let t = item.trim().trim_end_matches('.');
                if !t.is_empty() && t.len() <= 64 {
                    push_unique_ci(&mut synonyms, t);
                }
            }
        }

        // Collect all <def>...</def> blocks inside this paragraph.
        let mut def_scan = block;
        while let Some(dstart) = def_scan.find("<def>") {
            let dafter = &def_scan[dstart + 5..];
            let Some(dend) = dafter.find("</def>") else {
                break;
            };
            let def_text = clean_gcide_prose(&dafter[..dend]);
            def_scan = &dafter[dend + 6..];
            if def_text.is_empty() {
                continue;
            }
            out.push(EdpEntry {
                headword: headword.clone(),
                part_of_speech: pos,
                definition: def_text,
                etymology: etymology.clone(),
                example: example.clone(),
                synonyms: synonyms.clone(),
                antonyms: Vec::new(),
                phonetic_us: String::new(),
                phonetic_uk: String::new(),
                audio_us: String::new(),
                audio_uk: String::new(),
                forms: Vec::new(),
                tags: Vec::new(),
            });
        }
    }
}

fn extract_tag_inner<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)?;
    Some(&block[start..start + end])
}

fn clean_gcide_prose(raw: &str) -> String {
    plain_definition(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_gcide_headword(raw: &str) -> String {
    let plain = plain_definition(raw);
    plain
        .chars()
        .filter(|&c| !matches!(c, '`' | '"' | '*'))
        .collect::<String>()
        .trim()
        .to_owned()
}

// ============================================================================
// 8. The Century Dictionary Markdown (century.md) Parser
// ============================================================================

fn parse_century_md(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let file = File::open(input)?;
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut entries = Vec::new();
    let mut current_hw = String::new();
    let mut body = String::new();

    for line_res in reader.lines() {
        let line = line_res?;
        if let Some(hw_raw) = line.strip_prefix("####") {
            flush_century_entry(&current_hw, &body, &mut entries);
            current_hw = hw_raw.trim().replace("**", "");
            body.clear();
        } else if !current_hw.is_empty() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(trimmed);
            }
        }
    }
    flush_century_entry(&current_hw, &body, &mut entries);
    Ok(entries)
}

fn flush_century_entry(headword: &str, body: &str, out: &mut Vec<EdpEntry>) {
    let hw = headword.trim();
    if hw.is_empty() || body.trim().is_empty() {
        return;
    }
    // Strip leading bold headword repetition and detect leading bold POS like `**n.**`.
    let mut text = body.trim();
    let bold_hw = format!("**{hw}**");
    if let Some(stripped) = text.strip_prefix(&bold_hw) {
        text = stripped.trim();
    }
    let mut pos = PosTag::Other;
    if let Some(after_open) = text.strip_prefix("**")
        && let Some(close) = after_open.find("**")
        && close <= 16
    {
        let maybe_pos = PosTag::from_label(&after_open[..close]);
        if maybe_pos != PosTag::Other {
            pos = maybe_pos;
            text = after_open[close + 2..].trim();
        }
    }
    let clean = plain_definition(&text.replace("**", ""));
    if clean.is_empty() {
        return;
    }
    out.push(EdpEntry {
        headword: hw.to_owned(),
        part_of_speech: pos,
        definition: clean,
        etymology: String::new(),
        example: String::new(),
        synonyms: Vec::new(),
        antonyms: Vec::new(),
        phonetic_us: String::new(),
        phonetic_uk: String::new(),
        audio_us: String::new(),
        audio_uk: String::new(),
        forms: Vec::new(),
        tags: vec!["classic".to_owned()],
    });
}

// ============================================================================
// 9. Moby Thesaurus II (mthesaur.txt) Parser
// ============================================================================

fn parse_moby_txt(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let file = File::open(input)?;
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut entries = Vec::new();
    for line_res in reader.lines() {
        let line = line_res?;
        let mut parts = line.split(',').map(str::trim).filter(|s| !s.is_empty());
        let Some(headword) = parts.next() else {
            continue;
        };
        let synonyms: Vec<String> = parts.map(str::to_owned).collect();
        if synonyms.is_empty() {
            continue;
        }
        entries.push(EdpEntry {
            headword: headword.to_owned(),
            part_of_speech: PosTag::Other,
            definition: String::new(),
            etymology: String::new(),
            example: String::new(),
            synonyms,
            antonyms: Vec::new(),
            phonetic_us: String::new(),
            phonetic_uk: String::new(),
            audio_us: String::new(),
            audio_uk: String::new(),
            forms: Vec::new(),
            tags: vec!["thesaurus".to_owned()],
        });
    }
    Ok(entries)
}

// ============================================================================
// 10. StarDict (.stardict.tar.xz or folder) Parser
// ============================================================================

fn parse_stardict(input: &Path) -> Result<Vec<EdpEntry>, CliError> {
    let mut ifo_raw: Option<Vec<u8>> = None;
    let mut idx_raw: Option<Vec<u8>> = None;
    let mut dict_raw: Option<Vec<u8>> = None;
    let mut syn_raw: Option<Vec<u8>> = None;

    if input.is_dir() {
        for entry in fs::read_dir(input)? {
            let path = entry?.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if name.ends_with(".ifo") {
                ifo_raw = Some(fs::read(&path)?);
            } else if name.ends_with(".idx") || name.ends_with(".idx.gz") {
                idx_raw = Some(fs::read(&path)?);
            } else if name.ends_with(".dict") || name.ends_with(".dict.dz") {
                dict_raw = Some(fs::read(&path)?);
            } else if name.ends_with(".syn") {
                syn_raw = Some(fs::read(&path)?);
            }
        }
    } else {
        read_tar_xz(input, |name, data| {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".ifo") {
                ifo_raw = Some(data.to_vec());
            } else if lower.ends_with(".idx") || lower.ends_with(".idx.gz") {
                idx_raw = Some(data.to_vec());
            } else if lower.ends_with(".dict") || lower.ends_with(".dict.dz") {
                dict_raw = Some(data.to_vec());
            } else if lower.ends_with(".syn") {
                syn_raw = Some(data.to_vec());
            }
            Ok(())
        })?;
    }

    let ifo_bytes = ifo_raw.ok_or_else(|| CliError::processing("StarDict archive missing .ifo"))?;
    let idx_bytes = idx_raw.ok_or_else(|| CliError::processing("StarDict archive missing .idx"))?;
    let dict_bytes =
        dict_raw.ok_or_else(|| CliError::processing("StarDict archive missing .dict"))?;

    let ifo = String::from_utf8_lossy(&ifo_bytes);
    let types: Vec<u8> = ifo
        .lines()
        .find_map(|line| line.strip_prefix("sametypesequence="))
        .map(|s| s.trim().as_bytes().to_vec())
        .unwrap_or_default();
    let offset_bits_64 = ifo.contains("idxoffsetbits=64");

    let idx = maybe_gunzip_bytes(&idx_bytes)?;
    let dict = maybe_gunzip_bytes(&dict_bytes)?;

    let mut entries = Vec::new();
    let mut cursor = idx.as_slice();
    let num_bytes = if offset_bits_64 { 12 } else { 8 };

    while !cursor.is_empty() {
        let Some(zero) = cursor.iter().position(|&b| b == 0) else {
            break;
        };
        if cursor.len() < zero + 1 + num_bytes {
            break;
        }
        let word = String::from_utf8_lossy(&cursor[..zero]).trim().to_owned();
        let nums = &cursor[zero + 1..zero + 1 + num_bytes];
        let (offset, size) = if offset_bits_64 {
            let off = u64::from_be_bytes([
                nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], nums[7],
            ]) as usize;
            let sz = u32::from_be_bytes([nums[8], nums[9], nums[10], nums[11]]) as usize;
            (off, sz)
        } else {
            let off = u32::from_be_bytes([nums[0], nums[1], nums[2], nums[3]]) as usize;
            let sz = u32::from_be_bytes([nums[4], nums[5], nums[6], nums[7]]) as usize;
            (off, sz)
        };
        cursor = &cursor[zero + 1 + num_bytes..];

        if word.is_empty()
            || size == 0
            || offset.checked_add(size).is_none_or(|end| end > dict.len())
        {
            continue;
        }
        let def_raw = extract_stardict_record_text(&dict[offset..offset + size], &types);
        let definition = dictionary_plain_text(&def_raw);
        if definition.is_empty() {
            continue;
        }
        entries.push(EdpEntry {
            headword: word,
            part_of_speech: PosTag::Other,
            definition,
            etymology: String::new(),
            example: String::new(),
            synonyms: Vec::new(),
            antonyms: Vec::new(),
            phonetic_us: String::new(),
            phonetic_uk: String::new(),
            audio_us: String::new(),
            audio_uk: String::new(),
            forms: Vec::new(),
            tags: Vec::new(),
        });
    }

    if let Some(syn_bytes) = syn_raw {
        let mut rem = syn_bytes.as_slice();
        while !rem.is_empty() {
            let Some(zero) = rem.iter().position(|&b| b == 0) else {
                break;
            };
            if rem.len() < zero + 5 {
                break;
            }
            let alias = String::from_utf8_lossy(&rem[..zero]).trim().to_owned();
            let ref_idx =
                u32::from_be_bytes([rem[zero + 1], rem[zero + 2], rem[zero + 3], rem[zero + 4]])
                    as usize;
            rem = &rem[zero + 5..];
            if !alias.is_empty()
                && let Some(target) = entries.get_mut(ref_idx)
            {
                push_unique_ci(&mut target.forms, &alias);
            }
        }
    }

    Ok(entries)
}

fn extract_stardict_record_text(mut record: &[u8], types: &[u8]) -> String {
    let mut out = String::new();
    let mut field = 0_usize;
    while !record.is_empty() {
        let kind = if !types.is_empty() {
            if field < types.len() {
                types[field]
            } else {
                break;
            }
        } else {
            let t = record[0];
            record = &record[1..];
            t
        };
        let is_last = !types.is_empty() && field + 1 == types.len();
        if kind.is_ascii_uppercase() {
            if is_last || record.len() < 4 {
                break;
            }
            let n = u32::from_be_bytes([record[0], record[1], record[2], record[3]]) as usize;
            if n.checked_add(4).is_none_or(|end| end > record.len()) {
                break;
            }
            record = &record[n + 4..];
        } else {
            let (slice, rest) = if is_last {
                (record, &[][..])
            } else if let Some(z) = record.iter().position(|&b| b == 0) {
                (&record[..z], &record[z + 1..])
            } else {
                (record, &[][..])
            };
            if matches!(kind, b'm' | b'l' | b'h' | b'n' | b'g' | b'x') {
                let piece = String::from_utf8_lossy(slice);
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&piece);
            }
            record = rest;
        }
        field += 1;
    }
    out
}

// ============================================================================
// Streaming `.tar.xz` Reader (via local `xz -dc` + pure-Rust USTAR parser)
// ============================================================================

fn read_tar_xz<F>(archive_path: &Path, mut on_file: F) -> Result<(), CliError>
where
    F: FnMut(&str, &[u8]) -> Result<(), CliError>,
{
    let xz_bin = resolve_xz_executable();
    let mut child = ProcessCommand::new(&xz_bin)
        .arg("-dc")
        .arg(archive_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            CliError::processing(format!(
                "failed to launch '{xz_bin}' to read {}: {e}",
                archive_path.display()
            ))
        })?;

    let Some(stdout) = child.stdout.take() else {
        return Err(CliError::processing("failed to capture xz stdout"));
    };
    let mut reader = BufReader::with_capacity(128 * 1024, stdout);
    let mut header = [0_u8; 512];
    let mut long_name: Option<String> = None;

    loop {
        if !read_exact_or_eof(&mut reader, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let raw_name = cstr_utf8(&header[0..100]);
        let prefix = cstr_utf8(&header[345..500]);
        let full_name = if let Some(ln) = long_name.take() {
            ln
        } else if !prefix.is_empty() {
            format!("{prefix}/{raw_name}")
        } else {
            raw_name
        };
        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];

        let mut data = vec![0_u8; size];
        reader.read_exact(&mut data)?;
        let pad = (512 - (size % 512)) % 512;
        if pad > 0 {
            let mut skip = [0_u8; 512];
            reader.read_exact(&mut skip[..pad])?;
        }

        if typeflag == b'L' {
            long_name = Some(cstr_utf8(&data));
            continue;
        }
        if matches!(typeflag, 0 | b'0') {
            on_file(&full_name, &data)?;
        }
    }

    let status = child.wait()?;
    if !status.success() {
        return Err(CliError::processing(format!(
            "xz decompression failed for {} with status {status}",
            archive_path.display()
        )));
    }
    Ok(())
}

fn resolve_xz_executable() -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(env_xz) = std::env::var_os("ECCLESIA_XZ_EXE")
        && !env_xz.is_empty()
    {
        candidates.push(PathBuf::from(env_xz));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        let home = PathBuf::from(profile);
        candidates.push(home.join(r"anaconda3\Library\bin\xz.exe"));
        candidates.push(home.join(r"miniconda3\Library\bin\xz.exe"));
        candidates.push(home.join(r"scoop\shims\xz.exe"));
    }
    candidates.push(PathBuf::from(r"C:\ProgramData\anaconda3\Library\bin\xz.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files\Git\usr\bin\xz.exe"));
    for cand in candidates {
        if cand.is_file() {
            return cand.to_string_lossy().into_owned();
        }
    }
    if cfg!(windows) {
        "xz.exe".to_owned()
    } else {
        "xz".to_owned()
    }
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, io::Error> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated tar header",
            ));
        }
        filled += n;
    }
    Ok(true)
}

fn cstr_utf8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_tar_octal(bytes: &[u8]) -> Result<usize, CliError> {
    let s = cstr_utf8(bytes);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(trimmed, 8)
        .map_err(|_| CliError::processing(format!("invalid tar size octal: '{trimmed}'")))
}

// ============================================================================
// Shared Helpers
// ============================================================================

fn has_gzip_magic(path: &Path) -> Result<bool, io::Error> {
    let mut f = File::open(path)?;
    let mut magic = [0_u8; 2];
    let n = f.read(&mut magic)?;
    Ok(n == 2 && magic[0] == 0x1F && magic[1] == 0x8B)
}

fn read_text_maybe_gz(path: &Path) -> Result<String, CliError> {
    let raw = fs::read(path)?;
    let unpacked = maybe_gunzip_bytes(&raw)?;
    Ok(String::from_utf8_lossy(&unpacked).into_owned())
}

fn maybe_gunzip_bytes(raw: &[u8]) -> Result<Vec<u8>, CliError> {
    if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        let mut decoder = GzDecoder::new(raw);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out)?;
        Ok(out)
    } else {
        Ok(raw.to_vec())
    }
}

fn attach_forms_by_headword(entries: &mut [EdpEntry], forms_map: &HashMap<String, Vec<String>>) {
    if forms_map.is_empty() {
        return;
    }
    let mut attached: HashSet<String> = HashSet::new();
    for entry in entries.iter_mut() {
        let Some(key) = word_key(&entry.headword) else {
            continue;
        };
        if attached.contains(&key) {
            continue;
        }
        if let Some(forms) = forms_map.get(&key) {
            for f in forms {
                push_unique_ci(&mut entry.forms, f);
            }
            attached.insert(key);
        }
    }
}

fn collect_json_strings(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().filter_map(Value::as_str) {
        push_unique_ci(&mut out, item);
    }
    out
}

fn collect_kaikki_related_words(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(w) = item.get("word").and_then(Value::as_str) {
            push_unique_ci(&mut out, w);
        }
    }
    out
}

fn push_unique_ci(list: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return;
    }
    if !list.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
        list.push(trimmed.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use ecclesia_features::dictionary::{EdpInstallOptions, EdpReader, install_wire_pack};

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf_cli_edp_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn brotli_and_zstd_pack_install_lookup_end_to_end() {
        let dir = temp_dir("e2e");
        let input_path = dir.join("mini.jsonl");
        let jsonl = concat!(
            "{\"word\":\"epistemology\",\"lang_code\":\"en\",\"pos\":\"noun\",\"etymology_text\":\"From Ancient Greek episteme.\",\"sounds\":[{\"ipa\":\"/ɪˌpɪstəˈmɑlədʒi/\",\"tags\":[\"US\"]}],\"forms\":[{\"form\":\"epistemologies\"}],\"senses\":[{\"glosses\":[\"The theory of knowledge.\"],\"examples\":[{\"text\":\"Social epistemology.\"}],\"synonyms\":[{\"word\":\"gnoseology\"}],\"tags\":[\"philosophy\"]}]}\n",
            "{\"word\":\"serendipity\",\"lang_code\":\"en\",\"pos\":\"noun\",\"etymology_text\":\"Coined by Horace Walpole in 1754.\",\"senses\":[{\"glosses\":[\"An unsought fortunate discovery.\"]}]}\n"
        );
        fs::write(&input_path, jsonl).expect("write mini jsonl");

        for codec in [EdpWireCodec::Brotli, EdpWireCodec::Zstd] {
            let out_dir = dir.join(codec.as_str());
            let report = pack_dictionary(&DictPackRequest {
                input: input_path.clone(),
                format: DictInputFormat::Kaikki,
                output: out_dir.clone(),
                id: "mini-kaikki".to_owned(),
                title: "Mini Kaikki".to_owned(),
                language: "en".to_owned(),
                license: "CC BY-SA 4.0".to_owned(),
                source_url: "https://kaikki.org/".to_owned(),
                wire_codec: codec,
                compression_level: Some(6),
                transform: EdpPayloadTransform::None,
            })
            .expect("pack mini");
            assert_eq!(report.stats.entry_count, 2);
            assert_eq!(report.stats.headword_count, 2);

            let seek_path = out_dir.join("mini-kaikki.edp");
            let installed =
                install_wire_pack(&report.wire_path, &seek_path, &EdpInstallOptions::new())
                    .expect("install mini");
            assert_eq!(installed.entry_count, 2);
            assert_eq!(
                installed.sha256_uncompressed,
                report.stats.sha256_uncompressed
            );

            let mut reader = EdpReader::open(&seek_path).expect("open mini");
            let hits = reader.lookup("epistemologies").expect("lookup inflected");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].headword, "epistemology");
            assert_eq!(hits[0].etymology, "From Ancient Greek episteme.");
            assert_eq!(hits[0].tags, vec!["philosophy"]);

            let s_hits = reader.lookup("SERENDIPITY").expect("lookup serendipity");
            assert_eq!(s_hits.len(), 1);
            assert!(s_hits[0].definition.contains("fortunate discovery"));
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
