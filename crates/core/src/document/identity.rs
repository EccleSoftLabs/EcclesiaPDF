//! Which file a document is (plan §11.16, "How it stays efficient" 1): its path, size, modified time and a hash of
//! its first and last 64 KB. Two paths to one file, or a file opened twice, have one identity; a file changed on disk
//! has a new one.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::oplog::Fingerprint;

/// Bytes hashed at each end of the file.
const SAMPLE: u64 = 64 * 1024;

/// Streaming read buffer size used when hashing a file for [`DiskVersion`].
const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// Cryptographic version snapshot of a file on disk used to detect external modifications before
/// overwriting.
///
/// Combines file length and modification timestamp for an O(1) fast-path check with a full
/// SHA-256 digest fallback when metadata changed or timestamps are unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskVersion {
    /// File length in bytes.
    pub size: u64,
    /// Last modification timestamp reported by the filesystem, if available.
    pub modified: Option<SystemTime>,
    /// SHA-256 digest of the complete file contents.
    pub sha256: [u8; 32],
}

impl DiskVersion {
    /// Reads metadata and streams the file at `path` in 64 KiB chunks to compute its
    /// [`DiskVersion`].
    ///
    /// # Errors
    ///
    /// Returns an error if the file metadata cannot be read or the file cannot be opened or read.
    pub fn of(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; HASH_CHUNK_BYTES];
        loop {
            let read = file.read(&mut buf)?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
        }
        let sha256: [u8; 32] = hasher.finalize().into();
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            sha256,
        })
    }

    /// Computes a [`DiskVersion`] from already-loaded `bytes` and the current filesystem
    /// modification timestamp of `path` (if readable).
    #[must_use]
    pub fn from_bytes(path: &Path, bytes: &[u8]) -> Self {
        let sha256: [u8; 32] = Sha256::digest(bytes).into();
        let modified = fs::metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok());
        Self {
            size: bytes.len() as u64,
            modified,
            sha256,
        }
    }

    /// Returns whether the file at `path` still matches this [`DiskVersion`] on disk.
    ///
    /// Takes an O(1) metadata fast path when both byte length and modification timestamp match
    /// (and `self.modified` is `Some`); otherwise streams and hashes the file on disk and compares
    /// SHA-256 digests.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` cannot be stat'd or read.
    pub fn is_unchanged_on_disk(&self, path: &Path) -> io::Result<bool> {
        let meta = fs::metadata(path)?;
        if meta.len() == self.size
            && self.modified.is_some()
            && meta.modified().ok() == self.modified
        {
            return Ok(true);
        }
        let fresh = Self::of(path)?;
        Ok(fresh.sha256 == self.sha256)
    }
}

/// A file's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileId {
    /// The canonical path.
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    /// FNV-1a of the first and last [`SAMPLE`] bytes.
    sample: u64,
}

impl FileId {
    /// The identity of the file at `path`, reading at most 128 KB of it.
    ///
    /// # Errors
    ///
    /// The file can't be found or read.
    pub fn of(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        let size = metadata.len();
        let mut sample = Fnv::default();
        let mut buffer = Vec::new();
        (&mut file).take(SAMPLE).read_to_end(&mut buffer)?;
        sample.write(&buffer);
        if size > SAMPLE {
            buffer.clear();
            file.seek(SeekFrom::Start(size.saturating_sub(SAMPLE).max(SAMPLE)))?;
            file.take(SAMPLE).read_to_end(&mut buffer)?;
            sample.write(&buffer);
        }
        Ok(Self {
            path,
            size,
            modified: metadata.modified().ok(),
            sample: sample.0,
        })
    }

    /// The canonical path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A number for this identity that is the same in every run (FNV-1a of all of it), to name what is cached for
    /// the file on disk.
    pub fn key(&self) -> u64 {
        let mut hash = Fnv::default();
        hash.write(self.path.as_os_str().as_encoded_bytes());
        hash.write(&self.size.to_le_bytes());
        let modified = self
            .modified
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        hash.write(&modified.to_le_bytes());
        hash.write(&self.sample.to_le_bytes());
        hash.0
    }

    /// A number for the bytes alone (size and sample), wherever the file is and whenever it was written: finds a
    /// renamed or moved file again (B.6).
    pub fn content_key(&self) -> u64 {
        let mut hash = Fnv::default();
        hash.write(&self.size.to_le_bytes());
        hash.write(&self.sample.to_le_bytes());
        hash.0
    }

    /// Stable path hash for an already-canonicalized path.
    fn hash_canonical_path(canonical: &Path) -> u64 {
        let mut hash = Fnv::default();
        hash.write(canonical.as_os_str().as_encoded_bytes());
        hash.0
    }

    /// A number for the path alone, the same in every run and through every version of the file: names what
    /// follows the file as it is saved, such as its operation log.
    pub(crate) fn path_key(&self) -> u64 {
        Self::hash_canonical_path(&self.path)
    }

    /// Computes the same stable path key as `FileId::path_key` using only path canonicalization,
    /// without opening or reading file contents.
    ///
    /// # Errors
    ///
    /// The path cannot be canonicalized (for example, the file does not exist).
    pub fn path_key_for(path: &Path) -> io::Result<u64> {
        let canonical = path.canonicalize()?;
        Ok(Self::hash_canonical_path(&canonical))
    }

    /// This version of the file, as the operation log records it.
    pub(crate) fn fingerprint(&self) -> Fingerprint {
        let modified = self
            .modified
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |since| {
                u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
            });
        Fingerprint {
            size: self.size,
            modified,
            sample: self.sample,
        }
    }

    /// Whether this file holds the same bytes as the version `fingerprint`, whenever it was written.
    pub(crate) fn same_bytes(&self, fingerprint: Fingerprint) -> bool {
        self.size == fingerprint.size && self.sample == fingerprint.sample
    }
}

/// 64-bit FNV-1a: stable across runs and Rust versions, unlike `DefaultHasher`, and enough to tell files apart
/// alongside the size and time.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("ecclesia-core-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).expect("write");
        path
    }

    #[test]
    fn one_file_has_one_identity_and_new_content_a_new_one() {
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let path = temp_file("identity.bin", &big);
        let first = FileId::of(&path).expect("id");
        assert_eq!(first, FileId::of(&path).expect("id"));
        assert_eq!(
            FileId::path_key_for(&path).expect("path key"),
            first.path_key()
        );

        let mut changed = big.clone();
        *changed.last_mut().expect("bytes") ^= 1;
        let other = temp_file("identity-other.bin", &changed);
        let second = FileId::of(&other).expect("id");
        assert_ne!(first.sample, second.sample, "the last 64 KB differ");
        assert_ne!(first.content_key(), second.content_key());

        // B.6: the same bytes under another name are the same content.
        let copy = temp_file("identity-copy.bin", &big);
        assert_eq!(
            first.content_key(),
            FileId::of(&copy).expect("id").content_key()
        );
        assert_ne!(first.key(), FileId::of(&copy).expect("id").key());

        std::fs::remove_file(path).expect("clean up");
        std::fs::remove_file(other).expect("clean up");
        std::fs::remove_file(copy).expect("clean up");
    }

    #[test]
    fn fnv_matches_its_reference_values() {
        let mut empty = Fnv::default();
        empty.write(b"");
        assert_eq!(empty.0, 0xcbf2_9ce4_8422_2325);
        let mut a = Fnv::default();
        a.write(b"a");
        assert_eq!(a.0, 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn disk_version_unchanged_fast_path_and_from_bytes_parity() {
        let payload: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
        let path = temp_file("disk-version-fast-path.bin", &payload);

        let streamed = DiskVersion::of(&path).expect("streamed DiskVersion");
        let from_mem = DiskVersion::from_bytes(&path, &payload);
        assert_eq!(streamed, from_mem);
        assert!(
            streamed
                .is_unchanged_on_disk(&path)
                .expect("unchanged check")
        );

        // When size and mtime both match, the O(1) metadata fast path returns true without
        // re-hashing the file contents.
        if streamed.modified.is_some() {
            let same_meta_different_hash = DiskVersion {
                size: streamed.size,
                modified: streamed.modified,
                sha256: [0xAB; 32],
            };
            assert!(
                same_meta_different_hash
                    .is_unchanged_on_disk(&path)
                    .expect("O(1) fast path")
            );
        }

        fs::remove_file(path).expect("clean up");
    }

    #[test]
    fn disk_version_detects_same_size_content_change() {
        let path = temp_file("disk-version-same-size.txt", b"alpha-12345");
        let initial = DiskVersion::of(&path).expect("initial DiskVersion");

        // Replace with different bytes of the exact same length and advance mtime so coarse
        // filesystem timestamp resolution never masks the edit.
        fs::write(&path, b"omega-12345").expect("overwrite same size");
        let later =
            initial.modified.unwrap_or_else(SystemTime::now) + std::time::Duration::from_secs(2);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open for set_modified")
            .set_modified(later)
            .expect("set_modified");

        assert!(
            !initial
                .is_unchanged_on_disk(&path)
                .expect("same-size change check"),
            "same-size content change must be detected"
        );

        // Missing modification timestamp must always fall back to SHA-256 verification.
        let without_mtime = DiskVersion {
            modified: None,
            ..initial
        };
        assert!(
            !without_mtime
                .is_unchanged_on_disk(&path)
                .expect("no-mtime change check")
        );

        fs::remove_file(path).expect("clean up");
    }

    #[test]
    fn disk_version_touch_same_content_returns_true() {
        let path = temp_file("disk-version-touch.txt", b"unchanged content\n");
        let initial = DiskVersion::of(&path).expect("initial DiskVersion");

        let later =
            initial.modified.unwrap_or_else(SystemTime::now) + std::time::Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open for touch")
            .set_modified(later)
            .expect("set_modified");

        assert_ne!(
            fs::metadata(&path).expect("stat").modified().ok(),
            initial.modified,
            "mtime should differ so SHA-256 fallback runs"
        );
        assert!(
            initial
                .is_unchanged_on_disk(&path)
                .expect("touch same-content check"),
            "touching mtime without changing bytes must still report unchanged"
        );

        fs::remove_file(path).expect("clean up");
    }
}
