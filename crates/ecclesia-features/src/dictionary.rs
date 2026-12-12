//! Offline dictionary (plan S.6): parity port of SumatraPDF Enhanced's `OfflineDictionary.cpp` and
//! `KaikkiDictionary.cpp`, including `WordKey` normalization, English inflection/stemming lookup, TSV / StarDict /
//! WM JSON / WordNet parsers, and Kaikki JSONL 256-bucket FNV-1a 64-bit indexed packs with hash-collision
//! verification.

pub mod bookmarks;
pub mod edp;
pub mod index;
pub mod kaikki;
pub mod normalize;

pub use bookmarks::{
    BOOKMARK_SCHEMA_VERSION, BOOKMARKS_FILE_NAME, BookmarkError, BookmarkToggle,
    DictionaryBookmark, DictionaryBookmarkStore, ImportReport, InstalledEdpInfo, MAX_FAMILIARITY,
    MIN_FAMILIARITY, lookup_edp_dir_filtered, scan_edp_directory,
};

pub use edp::{
    DEFAULT_SEEK_BLOCK_BYTES, DEFAULT_SEEK_ZSTD_LEVEL, DEFAULT_SHARD_TARGET_BYTES,
    DEFAULT_ZSTD_DICT_BYTES, DictTrainingMode, EDP_FORMAT_VERSION, EDP_SEEK_MAGIC, EDP_WIRE_MAGIC,
    EdpEntry, EdpError, EdpInstallOptions, EdpInstallStats, EdpMetadata, EdpPackStats,
    EdpPayloadTransform, EdpReader, EdpWireCodec, EdpWireHeader, EdpWireStats, HashingWriter,
    PosTag, count_unique_headwords, decode_columnar_shard, encode_columnar_shard,
    install_wire_pack, lookup_edp, lookup_edp_dir, partition_entries_into_shards, read_wire_header,
    sha256_file, write_compressed_wire_file, write_raw_wire_pack, write_sharded_payload,
    write_wire_header, write_zstd_wire_pack,
};
pub use index::{
    DictError, DictInflection, DictionaryIndex, DictionarySource, OfflineDictPack, OfflineMeaning,
    meaning_text, parse_online_dictionary,
};
pub use kaikki::{
    KAIKKI_PACKS, KaikkiError, KaikkiPack, KaikkiStoreBuilder, StoreHeader, build_kaikki_store,
    is_valid_generation, kaikki_pack_installed, lookup_kaikki_records, parse_kaikki_record,
    remove_kaikki_pack,
};
pub use normalize::{
    dictionary_plain_text, english_stem_candidates, full_pos, percent_encode, plain_definition,
    word_hash, word_key,
};
