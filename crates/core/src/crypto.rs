//! PDF permissions enforcement, password/AES-256 security descriptors, and document
//! sanitization (plan O.19).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ecclesia_mupdf::{
    RedactionFlags, decrypt_pdf_bytes, encrypt_pdf_bytes_aes256, redact_pdf_bytes,
};

use crate::page_ops::pdf_doc::{ParsedPdf, PdfDocError, PdfVal, find_last_subslice, rewrite_clean};

/// Maximum UTF-8 byte length permitted by ISO 32000-2 for AES-256 Revision 6 passwords.
const MAX_AES256_PASSWORD_BYTES: usize = 127;

/// Result alias for security and sanitization operations.
pub type Result<T> = std::result::Result<T, PdfCryptoError>;

/// Error returned by PDF encryption, permission enforcement, or sanitization.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum PdfCryptoError {
    /// Underlying PDF parsing or structure error.
    Pdf(PdfDocError),
    /// Supplied password did not match user or owner credentials.
    WrongPassword,
    /// Document already has an encryption dictionary.
    AlreadyEncrypted,
    /// Document is not encrypted when decryption was requested.
    NotEncrypted,
    /// Requested action is forbidden by the document's `/P` permission flags.
    PermissionDenied(DocumentAction),
    /// Requested encryption algorithm is disabled for writing new files.
    UnsupportedAlgorithm(&'static str),
    /// Security policy parameters are invalid (for example, empty or overlong passwords).
    InvalidPolicy(String),
}

impl fmt::Display for PdfCryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pdf(err) => write!(f, "{err}"),
            Self::WrongPassword => f.write_str("incorrect PDF password"),
            Self::AlreadyEncrypted => f.write_str("document is already encrypted"),
            Self::NotEncrypted => f.write_str("document is not encrypted"),
            Self::PermissionDenied(action) => {
                write!(f, "document permissions disallow {action}")
            }
            Self::UnsupportedAlgorithm(reason) => {
                write!(f, "unsupported encryption algorithm: {reason}")
            }
            Self::InvalidPolicy(reason) => write!(f, "invalid security policy: {reason}"),
        }
    }
}

impl std::error::Error for PdfCryptoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pdf(err) => Some(err),
            _ => None,
        }
    }
}

impl From<PdfDocError> for PdfCryptoError {
    fn from(err: PdfDocError) -> Self {
        Self::Pdf(err)
    }
}

/// User actions governed by ISO 32000 PDF `/P` permission flags (plan O.19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DocumentAction {
    /// Print at low resolution.
    PrintLowRes,
    /// Print at high resolution.
    PrintHighRes,
    /// Modify document contents (pages, text, images).
    ModifyContents,
    /// Copy text and graphics.
    CopyContent,
    /// Add or modify annotations and fill forms.
    ModifyAnnotations,
    /// Fill interactive form fields.
    FillForms,
    /// Extract text/graphics for accessibility.
    ExtractAccessibility,
    /// Insert, rotate, or delete pages and create bookmarks.
    AssembleDocument,
}

impl fmt::Display for DocumentAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::PrintLowRes => "printing",
            Self::PrintHighRes => "high-resolution printing",
            Self::ModifyContents => "modifying document contents",
            Self::CopyContent => "copying text or graphics",
            Self::ModifyAnnotations => "modifying annotations",
            Self::FillForms => "filling form fields",
            Self::ExtractAccessibility => "accessibility extraction",
            Self::AssembleDocument => "assembling or reordering pages",
        };
        f.write_str(label)
    }
}

/// Whether a specific permission flag is granted or denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PermissionGrant {
    /// Action is permitted.
    #[default]
    Allow,
    /// Action is prohibited.
    Deny,
}

/// PDF Standard Security Handler `/P` permissions bitmask (ISO 32000-1 Table 22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PdfPermissions {
    /// Bit 3: Print document.
    pub print_low_res: PermissionGrant,
    /// Bit 12: High-resolution printing.
    pub print_high_res: PermissionGrant,
    /// Bit 4: Modify contents other than annotations/forms.
    pub modify_contents: PermissionGrant,
    /// Bit 5: Copy or extract text and graphics.
    pub copy_content: PermissionGrant,
    /// Bit 6: Add or modify annotations and fill form fields.
    pub modify_annotations: PermissionGrant,
    /// Bit 9: Fill existing interactive form fields.
    pub fill_forms: PermissionGrant,
    /// Bit 10: Extract text/graphics for accessibility.
    pub extract_accessibility: PermissionGrant,
    /// Bit 11: Assemble (insert, rotate, delete pages, create bookmarks).
    pub assemble_document: PermissionGrant,
}

impl Default for PdfPermissions {
    fn default() -> Self {
        Self::allow_all()
    }
}

impl PdfPermissions {
    /// Grants every permission bit.
    #[must_use]
    pub const fn allow_all() -> Self {
        Self {
            print_low_res: PermissionGrant::Allow,
            print_high_res: PermissionGrant::Allow,
            modify_contents: PermissionGrant::Allow,
            copy_content: PermissionGrant::Allow,
            modify_annotations: PermissionGrant::Allow,
            fill_forms: PermissionGrant::Allow,
            extract_accessibility: PermissionGrant::Allow,
            assemble_document: PermissionGrant::Allow,
        }
    }

    /// Read-only permissions: printing and accessibility allowed, editing and copying denied.
    #[must_use]
    pub const fn read_only() -> Self {
        Self {
            print_low_res: PermissionGrant::Allow,
            print_high_res: PermissionGrant::Deny,
            modify_contents: PermissionGrant::Deny,
            copy_content: PermissionGrant::Deny,
            modify_annotations: PermissionGrant::Deny,
            fill_forms: PermissionGrant::Deny,
            extract_accessibility: PermissionGrant::Allow,
            assemble_document: PermissionGrant::Deny,
        }
    }

    /// Encodes permissions into the signed 32-bit PDF `/P` integer.
    #[must_use]
    pub const fn to_pdf_p(self) -> i32 {
        // Required reserved bits 1-2 = 0, bits 7-8 = 1, bits 13-32 = 1 => base 0xFFFF_F0C0u32
        let mut bits: u32 = 0xFFFF_F0C0;
        if matches!(self.print_low_res, PermissionGrant::Allow) {
            bits |= 1 << 2;
        }
        if matches!(self.modify_contents, PermissionGrant::Allow) {
            bits |= 1 << 3;
        }
        if matches!(self.copy_content, PermissionGrant::Allow) {
            bits |= 1 << 4;
        }
        if matches!(self.modify_annotations, PermissionGrant::Allow) {
            bits |= 1 << 5;
        }
        if matches!(self.fill_forms, PermissionGrant::Allow) {
            bits |= 1 << 8;
        }
        if matches!(self.extract_accessibility, PermissionGrant::Allow) {
            bits |= 1 << 9;
        }
        if matches!(self.assemble_document, PermissionGrant::Allow) {
            bits |= 1 << 10;
        }
        if matches!(self.print_high_res, PermissionGrant::Allow) {
            bits |= 1 << 11;
        }
        bits as i32
    }

    /// Decodes a signed 32-bit PDF `/P` integer into [`PdfPermissions`].
    #[must_use]
    pub const fn from_pdf_p(p: i32) -> Self {
        const fn bit(bits: u32, n: u32) -> PermissionGrant {
            if (bits & (1 << n)) != 0 {
                PermissionGrant::Allow
            } else {
                PermissionGrant::Deny
            }
        }
        let bits = p as u32;
        Self {
            print_low_res: bit(bits, 2),
            modify_contents: bit(bits, 3),
            copy_content: bit(bits, 4),
            modify_annotations: bit(bits, 5),
            fill_forms: bit(bits, 8),
            extract_accessibility: bit(bits, 9),
            assemble_document: bit(bits, 10),
            print_high_res: bit(bits, 11),
        }
    }

    /// Checks whether `action` is permitted.
    #[must_use]
    pub const fn allows(self, action: DocumentAction) -> bool {
        match action {
            DocumentAction::PrintLowRes => matches!(self.print_low_res, PermissionGrant::Allow),
            DocumentAction::PrintHighRes => {
                matches!(self.print_low_res, PermissionGrant::Allow)
                    && matches!(self.print_high_res, PermissionGrant::Allow)
            }
            DocumentAction::ModifyContents => {
                matches!(self.modify_contents, PermissionGrant::Allow)
            }
            DocumentAction::CopyContent => matches!(self.copy_content, PermissionGrant::Allow),
            DocumentAction::ModifyAnnotations => {
                matches!(self.modify_annotations, PermissionGrant::Allow)
            }
            DocumentAction::FillForms => matches!(self.fill_forms, PermissionGrant::Allow),
            DocumentAction::ExtractAccessibility => {
                matches!(self.extract_accessibility, PermissionGrant::Allow)
            }
            DocumentAction::AssembleDocument => {
                matches!(self.assemble_document, PermissionGrant::Allow)
            }
        }
    }
}

/// Checks `permissions` for `action` and returns a clear user-facing error if denied (plan O.19).
///
/// # Errors
///
/// Returns [`PdfCryptoError::PermissionDenied`] if the permission is denied.
pub fn enforce_permission(permissions: PdfPermissions, action: DocumentAction) -> Result<()> {
    if permissions.allows(action) {
        Ok(())
    } else {
        Err(PdfCryptoError::PermissionDenied(action))
    }
}

/// PDF encryption cipher profile (plan O.19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum EncryptionAlgorithm {
    /// RC4 128-bit (`/V 2 /R 3`); supported for inspection/decryption only, disabled for writing.
    Rc4_128,
    /// AES 256-bit (`/V 5 /R 6`, ISO 32000-2).
    #[default]
    Aes256,
}

/// Whether XMP `/Metadata` stream is encrypted alongside strings/streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum MetadataEncryption {
    /// Encrypt metadata stream as well.
    #[default]
    Encrypted,
    /// Keep metadata plaintext for search indexers.
    Plaintext,
}

/// Encryption policy applied by [`encrypt_pdf`] (plan O.19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityPolicy {
    /// Cipher algorithm.
    pub algorithm: EncryptionAlgorithm,
    /// Password required to open the document (may be empty for permission-only owner lock).
    pub user_password: String,
    /// Owner password required to change permissions or remove encryption.
    pub owner_password: String,
    /// Permissions granted to non-owner users.
    pub permissions: PdfPermissions,
    /// Whether metadata is encrypted.
    pub encrypt_metadata: MetadataEncryption,
}

/// Parsed summary of a PDF's `/Encrypt` dictionary (plan O.19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionDescriptor {
    /// Security handler version (`/V`).
    pub version: i64,
    /// Revision (`/R`).
    pub revision: i64,
    /// Key length in bits.
    pub key_bits: u32,
    /// Algorithm classification.
    pub algorithm: EncryptionAlgorithm,
    /// Decoded `/P` permissions.
    pub permissions: PdfPermissions,
    /// Whether metadata is encrypted (`/EncryptMetadata`).
    pub metadata_encrypted: MetadataEncryption,
}

/// Inspects a PDF's `/Encrypt` dictionary without decrypting streams (plan O.19).
///
/// Supports both indirect `/Encrypt` references and direct `/Encrypt` dictionaries embedded in a
/// traditional trailer or cross-reference stream.
///
/// # Errors
///
/// Returns [`PdfCryptoError::Pdf`] if the PDF cannot be parsed.
pub fn inspect_encryption(pdf_bytes: &[u8]) -> Result<Option<EncryptionDescriptor>> {
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let Some(dict) = find_encrypt_dict(pdf_bytes, &doc) else {
        return Ok(None);
    };
    let version = dict.get("V").and_then(PdfVal::as_i64).unwrap_or(0);
    let revision = dict.get("R").and_then(PdfVal::as_i64).unwrap_or(0);
    let key_bits = dict
        .get("Length")
        .and_then(PdfVal::as_i64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(if version >= 5 { 256 } else { 128 });
    let p_val = dict.get("P").and_then(PdfVal::as_i64).unwrap_or(-1) as i32;
    let algorithm = if version >= 5 {
        EncryptionAlgorithm::Aes256
    } else {
        EncryptionAlgorithm::Rc4_128
    };
    let metadata_encrypted = match dict.get("EncryptMetadata") {
        Some(PdfVal::Bool(false)) => MetadataEncryption::Plaintext,
        _ => MetadataEncryption::Encrypted,
    };
    Ok(Some(EncryptionDescriptor {
        version,
        revision,
        key_bits,
        algorithm,
        permissions: PdfPermissions::from_pdf_p(p_val),
        metadata_encrypted,
    }))
}

/// Encrypts `pdf_bytes` with MuPDF's ISO 32000-2 AES-256 Revision 6 Standard Security Handler
/// (plan O.19).
///
/// When `policy.owner_password` is empty and `policy.user_password` is non-empty,
/// `policy.user_password` is used for both user and owner credentials.
///
/// # Errors
///
/// Returns [`PdfCryptoError::UnsupportedAlgorithm`] for deprecated algorithms such as RC4-128,
/// [`PdfCryptoError::InvalidPolicy`] when both passwords are empty or a password exceeds 127 UTF-8
/// bytes or contains a NUL byte, [`PdfCryptoError::AlreadyEncrypted`] if already encrypted, or
/// [`PdfCryptoError::Pdf`] on parse or write errors.
pub fn encrypt_pdf(pdf_bytes: &[u8], policy: &SecurityPolicy) -> Result<Vec<u8>> {
    match policy.algorithm {
        EncryptionAlgorithm::Rc4_128 => {
            return Err(PdfCryptoError::UnsupportedAlgorithm(
                "RC4-128 is deprecated and disabled for new files; use AES-256",
            ));
        }
        EncryptionAlgorithm::Aes256 => {}
    }

    if policy.user_password.is_empty() && policy.owner_password.is_empty() {
        return Err(PdfCryptoError::InvalidPolicy(
            "at least one of user_password or owner_password must be non-empty".to_owned(),
        ));
    }
    if policy.user_password.len() > MAX_AES256_PASSWORD_BYTES
        || policy.owner_password.len() > MAX_AES256_PASSWORD_BYTES
    {
        return Err(PdfCryptoError::InvalidPolicy(
            "PDF AES-256 passwords must be at most 127 UTF-8 bytes".to_owned(),
        ));
    }
    if policy.user_password.contains('\0') || policy.owner_password.contains('\0') {
        return Err(PdfCryptoError::InvalidPolicy(
            "PDF passwords must not contain NUL bytes".to_owned(),
        ));
    }

    let owner_pw = if policy.owner_password.is_empty() {
        policy.user_password.as_str()
    } else {
        policy.owner_password.as_str()
    };

    encrypt_pdf_bytes_aes256(
        pdf_bytes,
        &policy.user_password,
        owner_pw,
        policy.permissions.to_pdf_p(),
    )
    .map_err(|err| {
        if err.message() == "already encrypted" {
            PdfCryptoError::AlreadyEncrypted
        } else {
            PdfCryptoError::Pdf(PdfDocError::InvalidPdf(err.message().to_owned()))
        }
    })
}

/// Removes encryption from `pdf_bytes` when `password` matches the user or owner password
/// (plan O.19).
///
/// Delegates to MuPDF for all standard PDF security handlers (R2 through R6), and falls back to a
/// read-only rescue decoder strictly for pre-Release-55 legacy EcclesiaPDF AES-256 files when
/// MuPDF reports a password mismatch.
///
/// # Errors
///
/// Returns [`PdfCryptoError::NotEncrypted`] if not encrypted, [`PdfCryptoError::WrongPassword`]
/// if `password` is invalid, or [`PdfCryptoError::Pdf`] on malformed PDF input.
pub fn decrypt_pdf(pdf_bytes: &[u8], password: &str) -> Result<Vec<u8>> {
    if password.contains('\0') {
        if inspect_encryption(pdf_bytes)?.is_none() {
            return Err(PdfCryptoError::NotEncrypted);
        }
        return Err(PdfCryptoError::WrongPassword);
    }

    match decrypt_pdf_bytes(pdf_bytes, password) {
        Ok(plain) => Ok(plain),
        Err(err) if err.message() == "not encrypted" => Err(PdfCryptoError::NotEncrypted),
        Err(err) if err.message() == "wrong password" => {
            if let Ok(Some(rescued)) =
                legacy_decrypt::decrypt_legacy_ecclesia_aes256(pdf_bytes, password)
            {
                return Ok(rescued);
            }
            Err(PdfCryptoError::WrongPassword)
        }
        Err(err) => Err(PdfCryptoError::Pdf(PdfDocError::InvalidPdf(
            err.message().to_owned(),
        ))),
    }
}

/// Options for [`sanitize_pdf`] (plan O.19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SanitizeOptions {
    /// Remove `/Info` and XMP `/Metadata`.
    pub strip_metadata: SanitizeAction,
    /// Remove `/EmbeddedFiles` attachments.
    pub strip_attachments: SanitizeAction,
    /// Remove `/Names /JavaScript`, `/OpenAction`, and `/AA` scripts/actions.
    pub strip_scripts_and_actions: SanitizeAction,
    /// Remove `/OCProperties` hidden layers.
    pub strip_hidden_layers: SanitizeAction,
    /// Remove page `/Thumb` thumbnail streams.
    pub strip_thumbnails: SanitizeAction,
    /// Remove `/Annots` comments/markups (preserving `/Link` unless desired).
    pub strip_comments: SanitizeAction,
}

/// Whether a sanitization category is stripped or retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SanitizeAction {
    /// Strip this category.
    #[default]
    Strip,
    /// Keep this category intact.
    Keep,
}

impl Default for SanitizeOptions {
    fn default() -> Self {
        Self {
            strip_metadata: SanitizeAction::Strip,
            strip_attachments: SanitizeAction::Strip,
            strip_scripts_and_actions: SanitizeAction::Strip,
            strip_hidden_layers: SanitizeAction::Strip,
            strip_thumbnails: SanitizeAction::Strip,
            strip_comments: SanitizeAction::Strip,
        }
    }
}

/// Action `/S` subtypes stripped across the entire PDF object graph by [`sanitize_pdf`].
const DANGEROUS_ACTION_SUBTYPES: &[&str] = &[
    "JavaScript",
    "Launch",
    "SubmitForm",
    "ImportData",
    "GoToR",
    "GoToE",
    "Movie",
    "Sound",
    "Rendition",
];

/// Dictionary keys stripped recursively across every PDF object when
/// [`SanitizeOptions::strip_scripts_and_actions`] is [`SanitizeAction::Strip`].
const DANGEROUS_ACTION_KEYS: &[&str] = &[
    "JS",
    "JavaScript",
    "Launch",
    "SubmitForm",
    "ImportData",
    "GoToR",
    "AA",
    "OpenAction",
];

/// Returns `true` if `dict` represents a scriptable, remote, launch, or media PDF action.
fn is_dangerous_action_dict(dict: &BTreeMap<String, PdfVal>) -> bool {
    if dict.contains_key("JS") {
        return true;
    }
    let Some(subtype) = dict.get("S").and_then(PdfVal::as_name) else {
        return false;
    };
    if DANGEROUS_ACTION_SUBTYPES.contains(&subtype) {
        return true;
    }
    if subtype == "URI"
        && let Some(uri) = dict.get("URI").and_then(PdfVal::as_text_string)
        && uri
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("javascript:")
    {
        return true;
    }
    false
}

fn strip_dangerous_actions_val(
    val: PdfVal,
    dangerous_action_ids: &BTreeSet<u32>,
    changed: &mut bool,
) -> PdfVal {
    match val {
        PdfVal::Dict(map) => PdfVal::Dict(strip_dangerous_actions_dict(
            map,
            dangerous_action_ids,
            changed,
        )),
        PdfVal::Stream { dict, data } => PdfVal::Stream {
            dict: strip_dangerous_actions_dict(dict, dangerous_action_ids, changed),
            data,
        },
        PdfVal::Array(items) => {
            let mut kept = Vec::with_capacity(items.len());
            for item in items {
                let drop_item = match &item {
                    PdfVal::Ref(rid, _) => dangerous_action_ids.contains(rid),
                    PdfVal::Dict(sub) => is_dangerous_action_dict(sub),
                    _ => false,
                };
                if drop_item {
                    *changed = true;
                } else {
                    kept.push(strip_dangerous_actions_val(
                        item,
                        dangerous_action_ids,
                        changed,
                    ));
                }
            }
            PdfVal::Array(kept)
        }
        other => other,
    }
}

fn strip_dangerous_actions_dict(
    map: BTreeMap<String, PdfVal>,
    dangerous_action_ids: &BTreeSet<u32>,
    changed: &mut bool,
) -> BTreeMap<String, PdfVal> {
    let mut out = BTreeMap::new();
    for (key, val) in map {
        if DANGEROUS_ACTION_KEYS.contains(&key.as_str()) {
            *changed = true;
            continue;
        }
        let drop_val = match &val {
            PdfVal::Ref(rid, _) => dangerous_action_ids.contains(rid),
            PdfVal::Dict(sub) => is_dangerous_action_dict(sub),
            _ => false,
        };
        if drop_val {
            *changed = true;
            continue;
        }
        if matches!(key.as_str(), "A" | "Next" | "PA")
            && let PdfVal::Array(items) = val
        {
            let sanitized =
                strip_dangerous_actions_val(PdfVal::Array(items), dangerous_action_ids, changed);
            if let PdfVal::Array(ref kept) = sanitized
                && kept.is_empty()
            {
                *changed = true;
                continue;
            }
            out.insert(key, sanitized);
            continue;
        }
        out.insert(
            key,
            strip_dangerous_actions_val(val, dangerous_action_ids, changed),
        );
    }
    out
}

fn collect_val_refs(val: &PdfVal, out: &mut Vec<u32>) {
    match val {
        PdfVal::Ref(id, _) => out.push(*id),
        PdfVal::Array(items) => {
            for item in items {
                collect_val_refs(item, out);
            }
        }
        PdfVal::Dict(map) | PdfVal::Stream { dict: map, .. } => {
            for v in map.values() {
                collect_val_refs(v, out);
            }
        }
        _ => {}
    }
}

/// Sanitizes `pdf_bytes` by stripping metadata, scripts, dangerous actions across every indirect
/// object (bookmarks, link annotations, pages, form fields, and catalog), attachments, comments,
/// thumbnails, and hidden layers and rewriting cleanly (plan O.19).
///
/// # Errors
///
/// Returns [`PdfCryptoError::Pdf`] if `pdf_bytes` cannot be parsed.
pub fn sanitize_pdf(pdf_bytes: &[u8], options: SanitizeOptions) -> Result<Vec<u8>> {
    let working_bytes;
    let effective_bytes: &[u8] = if options.strip_hidden_layers == SanitizeAction::Strip {
        let pre = ParsedPdf::parse(pdf_bytes)?;
        let has_ocg = pre
            .get_dict(pre.root_id)
            .is_some_and(|cat| cat.contains_key("OCProperties"));
        if has_ocg {
            let flags = RedactionFlags {
                black_boxes: false,
                redact_text: false,
                redact_vectors: false,
                redact_images: false,
                scrub_metadata: false,
                scrub_attachments: false,
                scrub_hidden_layers: true,
                scrub_overlapping_annots: false,
                scrub_overlapping_forms: false,
            };
            working_bytes = redact_pdf_bytes(pdf_bytes, &[], flags)
                .map_err(|err| PdfCryptoError::Pdf(PdfDocError::InvalidPdf(err.to_string())))?;
            &working_bytes
        } else {
            pdf_bytes
        }
    } else {
        pdf_bytes
    };

    let doc = ParsedPdf::parse(effective_bytes)?;
    let mut overrides = BTreeMap::new();
    let mut dropped = BTreeSet::new();

    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("catalog missing".into()))?;

    if options.strip_metadata == SanitizeAction::Strip {
        if let Some(meta_id) = catalog.remove("Metadata").and_then(|v| v.as_ref_id()) {
            dropped.insert(meta_id);
        }
        catalog.remove("PieceInfo");
        if let Some(info_id) = doc.info_id {
            dropped.insert(info_id);
        }
    }

    if options.strip_scripts_and_actions == SanitizeAction::Strip {
        catalog.remove("OpenAction");
        catalog.remove("AA");
    }

    if options.strip_attachments == SanitizeAction::Strip {
        catalog.remove("AF");
    }

    if (options.strip_attachments == SanitizeAction::Strip
        || options.strip_scripts_and_actions == SanitizeAction::Strip)
        && let Some(names_val) = catalog.get("Names").cloned()
        && let Some(PdfVal::Dict(mut names)) = doc.resolve_val(&names_val)
    {
        if options.strip_attachments == SanitizeAction::Strip {
            names.remove("EmbeddedFiles");
        }
        if options.strip_scripts_and_actions == SanitizeAction::Strip {
            names.remove("JavaScript");
        }
        if names.is_empty() {
            catalog.remove("Names");
        } else {
            catalog.insert("Names".into(), PdfVal::Dict(names));
        }
    }

    if options.strip_hidden_layers == SanitizeAction::Strip {
        catalog.remove("OCProperties");
    }
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    let pages = doc.page_objects()?;
    for pid in pages {
        let Some(mut pdict) = doc.get_dict(pid) else {
            continue;
        };
        let mut changed = false;
        if options.strip_metadata == SanitizeAction::Strip {
            changed |= pdict.remove("Metadata").is_some();
            changed |= pdict.remove("PieceInfo").is_some();
        }
        if options.strip_attachments == SanitizeAction::Strip {
            changed |= pdict.remove("AF").is_some();
        }
        if options.strip_thumbnails == SanitizeAction::Strip
            && let Some(tid) = pdict.remove("Thumb").and_then(|v| v.as_ref_id())
        {
            dropped.insert(tid);
            changed = true;
        }
        if options.strip_scripts_and_actions == SanitizeAction::Strip
            && pdict.remove("AA").is_some()
        {
            changed = true;
        }
        if options.strip_comments == SanitizeAction::Strip
            && let Some(annots_val) = pdict.get("Annots").cloned()
            && let Some(PdfVal::Array(annots)) = doc.resolve_val(&annots_val)
        {
            let mut kept = Vec::new();
            for item in annots {
                let keep = match &item {
                    PdfVal::Ref(aid, _) => doc.get_dict(*aid).is_some_and(|ad| {
                        ad.get("Subtype").and_then(PdfVal::as_name) == Some("Link")
                    }),
                    PdfVal::Dict(ad) => ad.get("Subtype").and_then(PdfVal::as_name) == Some("Link"),
                    _ => false,
                };
                if keep {
                    kept.push(item);
                } else if let Some(aid) = item.as_ref_id() {
                    dropped.insert(aid);
                }
            }
            pdict.insert("Annots".into(), PdfVal::Array(kept));
            changed = true;
        }
        if changed {
            overrides.insert(pid, PdfVal::Dict(pdict));
        }
    }

    if options.strip_scripts_and_actions == SanitizeAction::Strip {
        let mut dangerous_action_ids = BTreeSet::new();
        for id in doc.object_ids() {
            if dropped.contains(&id) {
                continue;
            }
            let Some(val) = overrides.get(&id).cloned().or_else(|| doc.resolve_obj(id)) else {
                continue;
            };
            if let Some(dict) = val.as_dict()
                && is_dangerous_action_dict(dict)
            {
                dangerous_action_ids.insert(id);
                dropped.insert(id);
                if let Some(js_ref) = dict.get("JS").and_then(PdfVal::as_ref_id) {
                    dropped.insert(js_ref);
                }
            }
        }

        for id in doc.object_ids() {
            if dropped.contains(&id) {
                continue;
            }
            let had_override = overrides.contains_key(&id);
            let Some(val) = overrides.remove(&id).or_else(|| doc.resolve_obj(id)) else {
                continue;
            };
            let mut changed = false;
            let sanitized = strip_dangerous_actions_val(val, &dangerous_action_ids, &mut changed);
            if changed || had_override {
                overrides.insert(id, sanitized);
            }
        }
    }

    // Drop indirect objects orphaned by sanitization (such as Launch filespecs, JS streams,
    // removed JavaScript name trees, thumbnails, or metadata streams).
    let mut reachable = BTreeSet::new();
    let mut worklist = vec![doc.root_id];
    if let Some(info_id) = doc.info_id
        && !dropped.contains(&info_id)
    {
        worklist.push(info_id);
    }
    if let Some(enc_id) = doc.encrypt_id
        && !dropped.contains(&enc_id)
    {
        worklist.push(enc_id);
    }
    while let Some(id) = worklist.pop() {
        if dropped.contains(&id) || !reachable.insert(id) {
            continue;
        }
        if let Some(val) = overrides.get(&id).cloned().or_else(|| doc.resolve_obj(id)) {
            collect_val_refs(&val, &mut worklist);
        }
    }
    for id in doc.object_ids() {
        if !reachable.contains(&id) {
            dropped.insert(id);
        }
    }

    Ok(rewrite_clean(&doc, &overrides, &BTreeMap::new(), &dropped))
}

// ---------------------------------------------------------------------------
// Direct and indirect /Encrypt trailer inspection
// ---------------------------------------------------------------------------

/// Resolves the `/Encrypt` dictionary from `doc` when indirect, or from the PDF trailer / XRef
/// stream dictionary when embedded directly (as MuPDF writes).
fn find_encrypt_dict(pdf_bytes: &[u8], doc: &ParsedPdf) -> Option<BTreeMap<String, PdfVal>> {
    if let Some(enc_id) = doc.encrypt_id {
        return doc.get_dict(enc_id);
    }

    let startxref_pos = find_last_subslice(pdf_bytes, b"startxref")?;
    let mut cur = TrailerReader::new(pdf_bytes, startxref_pos + b"startxref".len());
    cur.skip_ws();
    let mut next_xref = cur.read_int().and_then(|v| usize::try_from(v).ok());

    for _ in 0..128 {
        let offset = next_xref?;
        if offset >= pdf_bytes.len() {
            return None;
        }
        let mut c = TrailerReader::new(pdf_bytes, offset);
        c.skip_ws();
        let trailer = if c.starts_with(b"xref") {
            c.pos += 4;
            skip_xref_sections(&mut c);
            c.skip_ws();
            if !c.starts_with(b"trailer") {
                return None;
            }
            c.pos += 7;
            c.skip_ws();
            match c.parse_val(0)? {
                PdfVal::Dict(d) => d,
                _ => return None,
            }
        } else {
            let _obj_num = c.read_int()?;
            c.skip_ws();
            let _gen_num = c.read_int()?;
            c.skip_ws();
            if !c.starts_with(b"obj") {
                return None;
            }
            c.pos += 3;
            c.skip_ws();
            match c.parse_val(0)? {
                PdfVal::Dict(d) if d.get("Type").and_then(PdfVal::as_name) == Some("XRef") => d,
                _ => return None,
            }
        };

        if let Some(enc_val) = trailer.get("Encrypt") {
            return match enc_val {
                PdfVal::Dict(d) => Some(d.clone()),
                PdfVal::Ref(id, _) => doc.get_dict(*id),
                _ => None,
            };
        }

        next_xref = trailer
            .get("Prev")
            .and_then(PdfVal::as_i64)
            .and_then(|p| usize::try_from(p).ok());
    }
    None
}

fn skip_xref_sections(c: &mut TrailerReader<'_>) {
    const MAX_ENTRIES: usize = 1_000_000;
    let mut visited = 0usize;
    loop {
        c.skip_ws();
        if c.starts_with(b"trailer") || c.is_eof() {
            break;
        }
        if c.read_int().is_none() {
            break;
        }
        c.skip_ws();
        let Some(count) = c.read_int().and_then(|v| usize::try_from(v).ok()) else {
            break;
        };
        for _ in 0..count {
            visited += 1;
            if visited > MAX_ENTRIES || c.is_eof() {
                return;
            }
            c.skip_ws();
            if c.read_int().is_none() {
                return;
            }
            c.skip_ws();
            let _gen = c.read_int();
            c.skip_ws();
            let _flag = c.next_byte();
        }
    }
}

struct TrailerReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> TrailerReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn starts_with(&self, pat: &[u8]) -> bool {
        self.data
            .get(self.pos..)
            .is_some_and(|s| s.starts_with(pat))
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if is_pdf_ws(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(cb) = self.next_byte() {
                    if cb == b'\n' || cb == b'\r' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn read_int(&mut self) -> Option<i64> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == digit_start {
            self.pos = start;
            return None;
        }
        std::str::from_utf8(self.data.get(start..self.pos)?)
            .ok()?
            .parse::<i64>()
            .ok()
    }

    fn parse_val(&mut self, depth: usize) -> Option<PdfVal> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        let b = self.peek()?;
        match b {
            b'<' if self.starts_with(b"<<") => {
                self.pos += 2;
                let mut map = BTreeMap::new();
                loop {
                    self.skip_ws();
                    if self.starts_with(b">>") {
                        self.pos += 2;
                        break;
                    }
                    if self.is_eof() {
                        break;
                    }
                    let PdfVal::Name(key) = self.parse_val(depth + 1)? else {
                        break;
                    };
                    let val = self.parse_val(depth + 1)?;
                    map.insert(key, val);
                }
                Some(PdfVal::Dict(map))
            }
            b'<' => {
                self.pos += 1;
                let mut hex = Vec::new();
                while let Some(ch) = self.next_byte() {
                    if ch == b'>' {
                        break;
                    }
                    if ch.is_ascii_hexdigit() {
                        hex.push(ch);
                    }
                }
                if !hex.len().is_multiple_of(2) {
                    hex.push(b'0');
                }
                let mut bytes = Vec::with_capacity(hex.len() / 2);
                for pair in hex.as_chunks::<2>().0 {
                    if let Ok(s) = std::str::from_utf8(pair)
                        && let Ok(byte) = u8::from_str_radix(s, 16)
                    {
                        bytes.push(byte);
                    }
                }
                Some(PdfVal::HexStr(bytes))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        break;
                    }
                    if self.is_eof() {
                        break;
                    }
                    items.push(self.parse_val(depth + 1)?);
                }
                Some(PdfVal::Array(items))
            }
            b'(' => {
                self.pos += 1;
                let mut bytes = Vec::new();
                let mut parens = 1usize;
                while let Some(ch) = self.next_byte() {
                    match ch {
                        b'\\' => {
                            let Some(esc) = self.next_byte() else {
                                break;
                            };
                            match esc {
                                b'n' => bytes.push(b'\n'),
                                b'r' => bytes.push(b'\r'),
                                b't' => bytes.push(b'\t'),
                                b'b' => bytes.push(0x08),
                                b'f' => bytes.push(0x0C),
                                b'(' | b')' | b'\\' => bytes.push(esc),
                                b'\r' => {
                                    if self.peek() == Some(b'\n') {
                                        self.pos += 1;
                                    }
                                }
                                b'\n' => {}
                                b'0'..=b'7' => {
                                    let mut val = esc - b'0';
                                    for _ in 0..2 {
                                        if let Some(d @ b'0'..=b'7') = self.peek() {
                                            self.pos += 1;
                                            val = val.wrapping_mul(8).wrapping_add(d - b'0');
                                        } else {
                                            break;
                                        }
                                    }
                                    bytes.push(val);
                                }
                                other => bytes.push(other),
                            }
                        }
                        b'(' => {
                            parens += 1;
                            bytes.push(b'(');
                        }
                        b')' => {
                            parens -= 1;
                            if parens == 0 {
                                break;
                            }
                            bytes.push(b')');
                        }
                        other => bytes.push(other),
                    }
                }
                Some(PdfVal::Str(bytes))
            }
            b'/' => {
                self.pos += 1;
                let start = self.pos;
                while let Some(ch) = self.peek() {
                    if is_pdf_ws(ch) || is_pdf_delim(ch) {
                        break;
                    }
                    self.pos += 1;
                }
                let raw = String::from_utf8_lossy(self.data.get(start..self.pos)?);
                Some(PdfVal::Name(decode_pdf_name(&raw)))
            }
            b'+' | b'-' | b'.' | b'0'..=b'9' => {
                let start = self.pos;
                let mut is_real = false;
                if matches!(b, b'+' | b'-') {
                    self.pos += 1;
                }
                while let Some(ch) = self.peek() {
                    if ch.is_ascii_digit() {
                        self.pos += 1;
                    } else if ch == b'.' {
                        is_real = true;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let token = std::str::from_utf8(self.data.get(start..self.pos)?).ok()?;
                if is_real {
                    Some(PdfVal::Real(token.parse::<f64>().ok()?))
                } else {
                    let n = token.parse::<i64>().ok()?;
                    let saved = self.pos;
                    self.skip_ws();
                    if let Some(generation) = self.read_int().and_then(|g| u16::try_from(g).ok()) {
                        self.skip_ws();
                        if self.peek() == Some(b'R')
                            && self
                                .data
                                .get(self.pos + 1)
                                .is_none_or(|&c| is_pdf_ws(c) || is_pdf_delim(c))
                            && let Ok(obj_id) = u32::try_from(n)
                        {
                            self.pos += 1;
                            return Some(PdfVal::Ref(obj_id, generation));
                        }
                    }
                    self.pos = saved;
                    Some(PdfVal::Int(n))
                }
            }
            _ => {
                let start = self.pos;
                while let Some(ch) = self.peek() {
                    if is_pdf_ws(ch) || is_pdf_delim(ch) {
                        break;
                    }
                    self.pos += 1;
                }
                match self.data.get(start..self.pos)? {
                    b"true" => Some(PdfVal::Bool(true)),
                    b"false" => Some(PdfVal::Bool(false)),
                    b"null" => Some(PdfVal::Null),
                    _ => None,
                }
            }
        }
    }
}

fn decode_pdf_name(raw: &str) -> String {
    if !raw.contains('#') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#'
            && let Some(hex_slice) = bytes.get(i + 1..i + 3)
            && let Ok(s) = std::str::from_utf8(hex_slice)
            && let Ok(val) = u8::from_str_radix(s, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_pdf_ws(b: u8) -> bool {
    matches!(b, 0x00 | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn is_pdf_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

// ---------------------------------------------------------------------------
// Read-only rescue decoder for pre-Release-55 legacy EcclesiaPDF AES-256 files
// ---------------------------------------------------------------------------

mod legacy_decrypt {
    use std::collections::{BTreeMap, BTreeSet};

    use sha2::{Digest, Sha256};

    use super::{MetadataEncryption, PdfCryptoError, Result};
    use crate::page_ops::pdf_doc::{ParsedPdf, PdfVal, rewrite_clean};

    /// Hardcoded `/U` validation and key salts emitted by pre-Release-55 EcclesiaPDF AES-256.
    const LEGACY_U_SALTS: [u8; 16] = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
        0x01,
    ];

    /// Hardcoded `/O` validation and key salts emitted by pre-Release-55 EcclesiaPDF AES-256.
    const LEGACY_O_SALTS: [u8; 16] = [
        0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F,
        0x10,
    ];

    const AES_SBOX: [u8; 256] = [
        0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab,
        0x76, 0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4,
        0x72, 0xc0, 0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71,
        0xd8, 0x31, 0x15, 0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2,
        0xeb, 0x27, 0xb2, 0x75, 0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6,
        0xb3, 0x29, 0xe3, 0x2f, 0x84, 0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb,
        0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf, 0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45,
        0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8, 0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5,
        0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2, 0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44,
        0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73, 0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a,
        0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb, 0xe0, 0x32, 0x3a, 0x0a, 0x49,
        0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79, 0xe7, 0xc8, 0x37, 0x6d,
        0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08, 0xba, 0x78, 0x25,
        0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a, 0x70, 0x3e,
        0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e, 0xe1,
        0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
        0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb,
        0x16,
    ];

    const AES_INV_SBOX: [u8; 256] = [
        0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7,
        0xfb, 0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde,
        0xe9, 0xcb, 0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42,
        0xfa, 0xc3, 0x4e, 0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49,
        0x6d, 0x8b, 0xd1, 0x25, 0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c,
        0xcc, 0x5d, 0x65, 0xb6, 0x92, 0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15,
        0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84, 0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7,
        0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06, 0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02,
        0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b, 0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc,
        0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73, 0x96, 0xac, 0x74, 0x22, 0xe7, 0xad,
        0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e, 0x47, 0xf1, 0x1a, 0x71, 0x1d,
        0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b, 0xfc, 0x56, 0x3e, 0x4b,
        0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4, 0x1f, 0xdd, 0xa8,
        0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f, 0x60, 0x51,
        0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef, 0xa0,
        0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
        0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c,
        0x7d,
    ];

    /// Attempts to decrypt a pre-Release-55 legacy EcclesiaPDF `/V 5 /R 6` PDF identified by its
    /// hardcoded salts. Returns `Ok(None)` when `pdf_bytes` does not carry the legacy fingerprint.
    pub(super) fn decrypt_legacy_ecclesia_aes256(
        pdf_bytes: &[u8],
        password: &str,
    ) -> Result<Option<Vec<u8>>> {
        let doc = ParsedPdf::parse(pdf_bytes)?;
        let Some(enc_id) = doc.encrypt_id else {
            return Ok(None);
        };
        let Some(enc_dict) = doc.get_dict(enc_id) else {
            return Ok(None);
        };

        let version = enc_dict.get("V").and_then(PdfVal::as_i64).unwrap_or(0);
        let revision = enc_dict.get("R").and_then(PdfVal::as_i64).unwrap_or(0);
        if version != 5 || revision != 6 {
            return Ok(None);
        }

        let Some(u) = enc_dict.get("U").and_then(PdfVal::as_bytes) else {
            return Ok(None);
        };
        let Some(ue) = enc_dict.get("UE").and_then(PdfVal::as_bytes) else {
            return Ok(None);
        };
        let Some(o) = enc_dict.get("O").and_then(PdfVal::as_bytes) else {
            return Ok(None);
        };
        let Some(oe) = enc_dict.get("OE").and_then(PdfVal::as_bytes) else {
            return Ok(None);
        };
        if u.len() < 48 || ue.len() < 32 || o.len() < 48 || oe.len() < 32 {
            return Ok(None);
        }
        if u[32..48] != LEGACY_U_SALTS || o[32..48] != LEGACY_O_SALTS {
            return Ok(None);
        }

        let key = authenticate_legacy_aes256(u, ue, o, oe, password.as_bytes())?;
        let meta_mode = match enc_dict.get("EncryptMetadata") {
            Some(PdfVal::Bool(false)) => MetadataEncryption::Plaintext,
            _ => MetadataEncryption::Encrypted,
        };

        let mut overrides = BTreeMap::new();
        let mut dropped = BTreeSet::new();
        dropped.insert(enc_id);

        for id in doc.object_ids() {
            if id == enc_id {
                continue;
            }
            let Some(val) = doc.resolve_obj(id) else {
                continue;
            };
            overrides.insert(id, decrypt_pdf_val_aes256(&val, &key, meta_mode));
        }

        Ok(Some(rewrite_clean(
            &doc,
            &overrides,
            &BTreeMap::new(),
            &dropped,
        )))
    }

    fn authenticate_legacy_aes256(
        u: &[u8],
        ue: &[u8],
        o: &[u8],
        oe: &[u8],
        password: &[u8],
    ) -> Result<[u8; 32]> {
        if !password.is_empty() {
            let u_check = sha256_single(password, &u[32..40], &[]);
            if u_check == u[..32] {
                let key = sha256_single(password, &u[40..48], &[]);
                let fk = aes256_cbc_decrypt_no_pad(&key, &[0u8; 16], &ue[..32]);
                if let Ok(out) = <[u8; 32]>::try_from(fk) {
                    return Ok(out);
                }
            }
        }

        let o_check = sha256_single(password, &o[32..40], &u[..48]);
        if o_check == o[..32] {
            let key = sha256_single(password, &o[40..48], &u[..48]);
            let fk = aes256_cbc_decrypt_no_pad(&key, &[0u8; 16], &oe[..32]);
            if let Ok(out) = <[u8; 32]>::try_from(fk) {
                return Ok(out);
            }
        }

        Err(PdfCryptoError::WrongPassword)
    }

    fn sha256_single(password: &[u8], salt: &[u8], u_bytes: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(password);
        hasher.update(salt);
        hasher.update(u_bytes);
        hasher.finalize().into()
    }

    fn decrypt_pdf_val_aes256(
        val: &PdfVal,
        key: &[u8; 32],
        meta_mode: MetadataEncryption,
    ) -> PdfVal {
        match val {
            PdfVal::Str(bytes) | PdfVal::HexStr(bytes) => {
                PdfVal::Str(decrypt_aes256_bytes(bytes, key))
            }
            PdfVal::Array(arr) => PdfVal::Array(
                arr.iter()
                    .map(|v| decrypt_pdf_val_aes256(v, key, meta_mode))
                    .collect(),
            ),
            PdfVal::Dict(d) => PdfVal::Dict(
                d.iter()
                    .map(|(k, v)| (k.clone(), decrypt_pdf_val_aes256(v, key, meta_mode)))
                    .collect(),
            ),
            PdfVal::Stream { dict, data } => {
                let skip_meta = meta_mode == MetadataEncryption::Plaintext
                    && dict.get("Type").and_then(PdfVal::as_name) == Some("Metadata");
                let new_data = if skip_meta {
                    data.clone()
                } else {
                    decrypt_aes256_bytes(data, key)
                };
                let mut new_dict = BTreeMap::new();
                for (k, v) in dict {
                    new_dict.insert(k.clone(), decrypt_pdf_val_aes256(v, key, meta_mode));
                }
                new_dict.insert("Length".into(), PdfVal::Int(new_data.len() as i64));
                PdfVal::Stream {
                    dict: new_dict,
                    data: new_data,
                }
            }
            other => other.clone(),
        }
    }

    fn decrypt_aes256_bytes(data: &[u8], key: &[u8; 32]) -> Vec<u8> {
        let Some(iv_slice) = data.get(..16) else {
            return data.to_vec();
        };
        let Ok(iv) = <[u8; 16]>::try_from(iv_slice) else {
            return data.to_vec();
        };
        aes256_cbc_decrypt_pkcs7(key, &iv, &data[16..])
    }

    fn aes256_expand_key(key: &[u8; 32]) -> [[u8; 16]; 15] {
        const RCON: [u8; 8] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80];
        let mut w = [[0u8; 4]; 60];
        for (slot, chunk) in w.iter_mut().zip(key.as_chunks::<4>().0) {
            *slot = *chunk;
        }
        for i in 8..60 {
            let mut temp = w[i - 1];
            if i.is_multiple_of(8) {
                temp = [
                    AES_SBOX[usize::from(temp[1])] ^ RCON[i / 8 - 1],
                    AES_SBOX[usize::from(temp[2])],
                    AES_SBOX[usize::from(temp[3])],
                    AES_SBOX[usize::from(temp[0])],
                ];
            } else if i % 8 == 4 {
                temp = temp.map(|b| AES_SBOX[usize::from(b)]);
            }
            let prev = w[i - 8];
            for (dst, (&p, &t)) in w[i].iter_mut().zip(prev.iter().zip(&temp)) {
                *dst = p ^ t;
            }
        }
        let mut rkeys = [[0u8; 16]; 15];
        for (r, rk) in rkeys.iter_mut().enumerate() {
            for c in 0..4 {
                rk[4 * c..4 * c + 4].copy_from_slice(&w[4 * r + c]);
            }
        }
        rkeys
    }

    fn gf_mul(mut a: u8, mut b: u8) -> u8 {
        let mut res = 0u8;
        for _ in 0..8 {
            if b & 1 != 0 {
                res ^= a;
            }
            let hi = a & 0x80;
            a <<= 1;
            if hi != 0 {
                a ^= 0x1B;
            }
            b >>= 1;
        }
        res
    }

    fn aes256_ecb_decrypt_block(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
        let rk = aes256_expand_key(key);
        let mut s = *block;
        for (sb, rb) in s.iter_mut().zip(&rk[14]) {
            *sb ^= rb;
        }
        for round in (0..14).rev() {
            s = [
                s[0], s[13], s[10], s[7], s[4], s[1], s[14], s[11], s[8], s[5], s[2], s[15], s[12],
                s[9], s[6], s[3],
            ];
            for b in &mut s {
                *b = AES_INV_SBOX[usize::from(*b)];
            }
            for (sb, rb) in s.iter_mut().zip(&rk[round]) {
                *sb ^= rb;
            }
            if round > 0 {
                for col in s.as_chunks_mut::<4>().0 {
                    let (a0, a1, a2, a3) = (col[0], col[1], col[2], col[3]);
                    col[0] = gf_mul(a0, 14) ^ gf_mul(a1, 11) ^ gf_mul(a2, 13) ^ gf_mul(a3, 9);
                    col[1] = gf_mul(a0, 9) ^ gf_mul(a1, 14) ^ gf_mul(a2, 11) ^ gf_mul(a3, 13);
                    col[2] = gf_mul(a0, 13) ^ gf_mul(a1, 9) ^ gf_mul(a2, 14) ^ gf_mul(a3, 11);
                    col[3] = gf_mul(a0, 11) ^ gf_mul(a1, 13) ^ gf_mul(a2, 9) ^ gf_mul(a3, 14);
                }
            }
        }
        s
    }

    fn aes256_cbc_decrypt_no_pad(key: &[u8; 32], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut prev = *iv;
        for chunk in data.as_chunks::<16>().0 {
            let blk = *chunk;
            let dec = aes256_ecb_decrypt_block(key, &blk);
            for (&d, &p) in dec.iter().zip(&prev) {
                out.push(d ^ p);
            }
            prev = blk;
        }
        out
    }

    fn aes256_cbc_decrypt_pkcs7(key: &[u8; 32], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        let mut dec = aes256_cbc_decrypt_no_pad(key, iv, data);
        if let Some(&pad) = dec.last() {
            let p = usize::from(pad);
            if (1..=16).contains(&p)
                && dec.len() >= p
                && dec[dec.len() - p..].iter().all(|&b| b == pad)
            {
                dec.truncate(dec.len() - p);
            }
        }
        dec
    }
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::Document;

    use super::*;
    use crate::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    fn sample_plain_pdf() -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "BT /F1 14 Tf 72 720 Td (Confidential Payload) Tj ET".into(),
            crop_box: None,
        });
        b.build().expect("plain sample pdf")
    }

    #[test]
    fn permissions_encode_decode_and_enforce() {
        let ro = PdfPermissions::read_only();
        let decoded = PdfPermissions::from_pdf_p(ro.to_pdf_p());
        assert_eq!(decoded, ro);
        assert!(enforce_permission(decoded, DocumentAction::PrintLowRes).is_ok());
        assert!(enforce_permission(decoded, DocumentAction::CopyContent).is_err());
        assert!(enforce_permission(decoded, DocumentAction::ModifyContents).is_err());
    }

    #[test]
    fn aes256_r6_encrypt_decrypt_round_trip_and_document_auth() {
        let plain = sample_plain_pdf();
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "open-user".into(),
            owner_password: "master-owner".into(),
            permissions: PdfPermissions::read_only(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let enc = encrypt_pdf(&plain, &policy).expect("encrypt AES-256 R6");
        let desc = inspect_encryption(&enc)
            .expect("inspect encrypted")
            .expect("encryption descriptor present");
        assert_eq!(desc.algorithm, EncryptionAlgorithm::Aes256);
        assert_eq!(desc.version, 5);
        assert_eq!(desc.revision, 6);
        assert_eq!(desc.key_bits, 256);
        assert_eq!(desc.permissions, PdfPermissions::read_only());

        // MuPDF Document password query and authentication hooks.
        let mut locked = Document::from_bytes(&enc, "application/pdf").expect("open encrypted pdf");
        assert!(locked.needs_password(), "encrypted PDF must need password");
        assert!(
            !locked.authenticate_password("wrong"),
            "wrong password must fail authentication"
        );
        assert!(locked.needs_password());
        assert!(
            locked.authenticate_password("open-user"),
            "user password must authenticate"
        );
        assert!(
            !locked.needs_password(),
            "authenticated document must report needs_password() == false"
        );
        let auth_text = locked
            .load_page(0)
            .expect("load unlocked page 0")
            .text(None)
            .expect("stext")
            .text()
            .expect("text");
        assert!(
            auth_text.contains("Confidential Payload"),
            "expected payload after authentication, got {auth_text}"
        );

        // Decryption rejects wrong passwords and accepts owner or user password.
        assert!(matches!(
            decrypt_pdf(&enc, "wrong"),
            Err(PdfCryptoError::WrongPassword)
        ));
        let dec = decrypt_pdf(&enc, "master-owner").expect("decrypt owner");
        assert!(
            inspect_encryption(&dec)
                .expect("inspect decrypted")
                .is_none()
        );

        let doc = Document::from_bytes(&dec, "application/pdf").expect("mupdf opens decrypted");
        assert!(!doc.needs_password());
        let text = doc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("s")
            .text()
            .expect("t");
        assert!(text.contains("Confidential Payload"), "got {text}");

        let dec_user = decrypt_pdf(&enc, "open-user").expect("decrypt user");
        assert!(
            inspect_encryption(&dec_user)
                .expect("inspect user dec")
                .is_none()
        );
    }

    #[test]
    fn encrypt_pdf_produces_non_deterministic_ciphertext() {
        let plain = sample_plain_pdf();
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "same-user".into(),
            owner_password: "same-owner".into(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let first = encrypt_pdf(&plain, &policy).expect("first encrypt");
        let second = encrypt_pdf(&plain, &policy).expect("second encrypt");
        assert_ne!(
            first, second,
            "encrypting the same PDF twice must produce distinct ciphertext"
        );
        assert!(decrypt_pdf(&first, "same-owner").is_ok());
        assert!(decrypt_pdf(&second, "same-owner").is_ok());
    }

    #[test]
    fn empty_owner_password_never_falls_back_to_literal_owner() {
        let plain = sample_plain_pdf();
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "user-only-secret".into(),
            owner_password: String::new(),
            permissions: PdfPermissions::read_only(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let enc = encrypt_pdf(&plain, &policy).expect("encrypt with user password only");
        assert!(matches!(
            decrypt_pdf(&enc, "owner"),
            Err(PdfCryptoError::WrongPassword)
        ));
        assert!(matches!(
            decrypt_pdf(&enc, ""),
            Err(PdfCryptoError::WrongPassword)
        ));

        let mut locked = Document::from_bytes(&enc, "application/pdf").expect("open locked");
        assert!(locked.needs_password());
        assert!(!locked.authenticate_password("owner"));
        assert!(locked.authenticate_password("user-only-secret"));

        let dec = decrypt_pdf(&enc, "user-only-secret").expect("user password decrypts");
        assert!(inspect_encryption(&dec).expect("inspect").is_none());
    }

    #[test]
    fn permission_only_owner_lock_requires_owner_password_to_decrypt() {
        let plain = sample_plain_pdf();
        let policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: String::new(),
            owner_password: "owner-lock-only".into(),
            permissions: PdfPermissions::read_only(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let enc = encrypt_pdf(&plain, &policy).expect("encrypt permission-only");

        let opened = Document::from_bytes(&enc, "application/pdf").expect("open permission-only");
        assert!(
            !opened.needs_password(),
            "empty user password must open without prompting"
        );

        assert!(matches!(
            decrypt_pdf(&enc, ""),
            Err(PdfCryptoError::WrongPassword)
        ));
        let dec = decrypt_pdf(&enc, "owner-lock-only").expect("owner password decrypts");
        assert!(inspect_encryption(&dec).expect("inspect").is_none());
    }

    #[test]
    fn encrypt_pdf_rejects_rc4_empty_overlong_and_already_encrypted() {
        let plain = sample_plain_pdf();

        let rc4_policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Rc4_128,
            user_password: "user".into(),
            owner_password: "owner-pw".into(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        assert!(matches!(
            encrypt_pdf(&plain, &rc4_policy),
            Err(PdfCryptoError::UnsupportedAlgorithm(_))
        ));

        let empty_policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: String::new(),
            owner_password: String::new(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        assert!(matches!(
            encrypt_pdf(&plain, &empty_policy),
            Err(PdfCryptoError::InvalidPolicy(_))
        ));

        let overlong_policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "a".repeat(128),
            owner_password: "ok".into(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        assert!(matches!(
            encrypt_pdf(&plain, &overlong_policy),
            Err(PdfCryptoError::InvalidPolicy(_))
        ));

        assert!(matches!(
            decrypt_pdf(&plain, "anything"),
            Err(PdfCryptoError::NotEncrypted)
        ));

        let valid_policy = SecurityPolicy {
            algorithm: EncryptionAlgorithm::Aes256,
            user_password: "secret".into(),
            owner_password: "master".into(),
            permissions: PdfPermissions::allow_all(),
            encrypt_metadata: MetadataEncryption::Encrypted,
        };
        let enc = encrypt_pdf(&plain, &valid_policy).expect("encrypt once");
        assert!(matches!(
            encrypt_pdf(&enc, &valid_policy),
            Err(PdfCryptoError::AlreadyEncrypted)
        ));
    }

    #[test]
    fn sanitize_strips_metadata_and_scripts() {
        let base = crate::notebook::pdf_ops::build_blank_pdf(&[(612.0, 792.0)]).expect("base");
        let parsed = ParsedPdf::parse(&base).expect("parse");
        let mut catalog = parsed.get_dict(parsed.root_id).expect("cat");
        catalog.insert("OpenAction".into(), PdfVal::Str(b"js".to_vec()));
        let mut ov = BTreeMap::new();
        ov.insert(parsed.root_id, PdfVal::Dict(catalog));
        let dirty = rewrite_clean(&parsed, &ov, &BTreeMap::new(), &BTreeSet::new());

        let clean = sanitize_pdf(&dirty, SanitizeOptions::default()).expect("sanitize");
        let p2 = ParsedPdf::parse(&clean).expect("p2");
        let cat2 = p2.get_dict(p2.root_id).expect("cat2");
        assert!(!cat2.contains_key("OpenAction"));
        assert!(!cat2.contains_key("OCProperties"));
    }

    fn assert_no_dangerous_actions_in_val(val: &PdfVal) {
        match val {
            PdfVal::Dict(map) | PdfVal::Stream { dict: map, .. } => {
                assert!(
                    !is_dangerous_action_dict(map),
                    "dangerous action dict survived sanitization: {map:?}"
                );
                for (k, v) in map {
                    assert!(
                        !DANGEROUS_ACTION_KEYS.contains(&k.as_str()),
                        "dangerous key /{k} survived sanitization"
                    );
                    assert_no_dangerous_actions_in_val(v);
                }
            }
            PdfVal::Array(items) => {
                for item in items {
                    assert_no_dangerous_actions_in_val(item);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn sanitize_strips_bookmark_javascript_and_link_launch_actions() {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.7\n");
        let objects: &[(u32, &str)] = &[
            (1, "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (
                3,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [7 0 R 9 0 R 10 0 R] >>",
            ),
            (
                4,
                "<< /Type /Outlines /First 5 0 R /Last 11 0 R /Count 2 >>",
            ),
            (
                5,
                "<< /Title (JS Bookmark) /Parent 4 0 R /Next 11 0 R /A 6 0 R >>",
            ),
            (
                6,
                "<< /Type /Action /S /JavaScript /JS (app.alert('BOOKMARK_JS_PAYLOAD');) >>",
            ),
            (
                7,
                "<< /Type /Annot /Subtype /Link /Rect [50 700 200 720] /A 8 0 R >>",
            ),
            (
                8,
                "<< /Type /Action /S /Launch /F 12 0 R /Win << /F (MARKLAUNCH.exe) >> >>",
            ),
            (
                9,
                "<< /Type /Annot /Subtype /Link /Rect [50 660 200 680] /A << /S /Launch /F (MARKLAUNCH.exe) >> >>",
            ),
            (
                10,
                "<< /Type /Annot /Subtype /Link /Rect [50 620 200 640] /A << /S /URI /URI (https://example.org) >> >>",
            ),
            (
                11,
                "<< /Title (Safe GoTo Bookmark) /Parent 4 0 R /Prev 5 0 R /A << /S /GoTo /D [3 0 R /Fit] >> >>",
            ),
            (12, "<< /Type /Filespec /F (MARKLAUNCH.exe) >>"),
        ];
        let mut offsets = vec![0usize; 13];
        for &(id, body) in objects {
            offsets[id as usize] = out.len();
            out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref_off = out.len();
        out.extend_from_slice(b"xref\n0 13\n0000000000 65535 f \n");
        for &off in offsets.iter().skip(1) {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size 13 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n")
                .as_bytes(),
        );

        let clean = sanitize_pdf(&out, SanitizeOptions::default()).expect("sanitize dirty pdf");
        let raw = String::from_utf8_lossy(&clean);
        assert!(
            !raw.contains("BOOKMARK_JS_PAYLOAD"),
            "bookmark JavaScript payload must be stripped"
        );
        assert!(
            !raw.contains("MARKLAUNCH.exe"),
            "link Launch target MARKLAUNCH.exe must be stripped"
        );
        assert!(!raw.contains("/JavaScript"), "/JavaScript must be stripped");
        assert!(!raw.contains("/Launch"), "/Launch must be stripped");

        let parsed = ParsedPdf::parse(&clean).expect("parse sanitized");
        for id in parsed.object_ids() {
            if let Some(val) = parsed.resolve_obj(id) {
                assert_no_dangerous_actions_in_val(&val);
            }
        }

        // Safe URI link and safe GoTo bookmark survive and MuPDF opens the sanitized file cleanly.
        assert!(
            raw.contains("https://example.org"),
            "safe URI link should remain intact"
        );
        assert!(
            raw.contains("Safe GoTo Bookmark"),
            "safe GoTo bookmark should remain intact"
        );
        let doc = Document::from_bytes(&clean, "application/pdf").expect("mupdf opens sanitized");
        assert_eq!(doc.page_count().expect("page count"), 1);
    }
}
