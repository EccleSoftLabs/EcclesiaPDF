//! Digital ID and certificate management, local-first offline E-Signature envelopes, and
//! PDF security policy presets (Adobe Acrobat Pro Tools 20, 21, and 22).
//!
//! Operates 100% locally with zero cloud dependencies: issues self-signed X.509 v3 Ed25519
//! digital IDs, inspects `.exid.json`, X.509 DER/PEM, and PKCS#12 (`.p12`/`.pfx`) containers,
//! manages tamper-evident `.exsign` multi-recipient signature envelopes, and applies AES-256
//! security policy presets via `ecclesia-core::crypto`.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ecclesia_core::crypto::{
    EncryptionAlgorithm, MetadataEncryption, PdfPermissions, PermissionGrant, SecurityPolicy,
    encrypt_pdf,
};
use ecclesia_core::signing::{
    CertRole, CertValidity, DistinguishedName, DocMdpPermission, SignDocumentRequest,
    SignatureAppearance, VisibleAppearance, VisibleSignatureContent, X509Certificate,
    sign_pdf_bytes,
};
use ecclesia_mupdf::PageRect;
use ed25519_dalek::SigningKey;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Error returned by Digital ID, E-Sign envelope, or Security Preset operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum CertSignError {
    /// Failed to read or write a file or directory.
    Io(String),
    /// Invalid certificate, PKCS#12, or Digital ID container format.
    InvalidContainer(String),
    /// Wrong passphrase for a protected Digital ID.
    WrongPassphrase,
    /// Underlying PDF signing or encryption error.
    Crypto(String),
    /// JSON serialization/deserialization error.
    Json(String),
    /// Invalid recipient, field, or envelope state.
    InvalidState(String),
}

impl fmt::Display for CertSignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "certificate/sign I/O error: {msg}"),
            Self::InvalidContainer(msg) => write!(f, "invalid certificate container: {msg}"),
            Self::WrongPassphrase => f.write_str("incorrect digital ID passphrase"),
            Self::Crypto(msg) => write!(f, "PDF cryptographic error: {msg}"),
            Self::Json(msg) => write!(f, "envelope JSON error: {msg}"),
            Self::InvalidState(msg) => write!(f, "invalid e-sign state: {msg}"),
        }
    }
}

impl std::error::Error for CertSignError {}

/// Convenience result alias for Digital ID, E-Sign, and security preset operations.
pub type Result<T> = std::result::Result<T, CertSignError>;

// ---------------------------------------------------------------------------
// Tool 20 & 22: Digital ID Manager & Security Policy Presets
// ---------------------------------------------------------------------------

/// Summary metadata for a local Digital ID, X.509 certificate, or PKCS#12 container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalIdSummary {
    /// Stable local identifier (file stem or fingerprint prefix).
    pub id: String,
    /// Certificate subject Common Name (`CN`).
    pub common_name: String,
    /// Optional subject Organization (`O`).
    pub organization: Option<String>,
    /// Optional subject Country (`C`).
    pub country: Option<String>,
    /// Optional signer email address.
    pub email: Option<String>,
    /// Uppercase hexadecimal certificate serial number.
    pub serial_hex: String,
    /// Uppercase colon-separated SHA-256 certificate fingerprint.
    pub sha256_fingerprint: String,
    /// Validity start timestamp (Unix UTC seconds).
    pub not_before_unix: i64,
    /// Validity end timestamp (Unix UTC seconds).
    pub not_after_unix: i64,
    /// Public key algorithm display label (e.g. `"Ed25519"`, `"PKCS#12"`).
    pub key_algorithm: String,
    /// Backing file path on disk, when loaded from storage.
    pub file_path: Option<PathBuf>,
}

/// Parameters for generating a new self-signed Digital ID via [`create_self_signed_digital_id`].
#[derive(Clone, PartialEq, Eq)]
pub struct SelfSignedIdSpec {
    /// Signer Common Name (`CN`).
    pub common_name: String,
    /// Optional Organization (`O`).
    pub organization: Option<String>,
    /// Optional two-letter Country code (`C`).
    pub country: Option<String>,
    /// Optional contact email stored in the local container metadata.
    pub email: Option<String>,
    /// Passphrase used to mask the stored Ed25519 private key seed.
    pub passphrase: String,
    /// Certificate validity duration in days (clamped `1..=3650`, default `1095`).
    pub validity_days: u32,
}

impl fmt::Debug for SelfSignedIdSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SelfSignedIdSpec")
            .field("common_name", &self.common_name)
            .field("organization", &self.organization)
            .field("country", &self.country)
            .field("email", &self.email)
            .field("passphrase", &"<redacted>")
            .field("validity_days", &self.validity_days)
            .finish()
    }
}

impl Default for SelfSignedIdSpec {
    fn default() -> Self {
        Self {
            common_name: "EcclesiaPDF User".to_owned(),
            organization: None,
            country: None,
            email: None,
            passphrase: String::new(),
            validity_days: 1095,
        }
    }
}

/// Predefined PDF protection profiles for Tool 22 (Protect / Encrypt PDF).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CertificatePolicyPreset {
    /// AES-256 encryption allowing low-res printing and accessibility while blocking edits/copying.
    ConfidentialInternal,
    /// AES-256 encryption with read-only permissions and plaintext metadata for indexing.
    ReadOnlyDistribution,
    /// Maximum AES-256 lockdown: blocks printing, copying, annotating, and modifying.
    HighSecurityAes256,
    /// Caller-specified cipher, permissions bitmask, and metadata encryption policy.
    Custom {
        /// Cipher algorithm (`Aes256` or `Rc4_128`).
        algorithm: EncryptionAlgorithm,
        /// Explicit ISO 32000 `/P` permissions bitmask.
        permissions: PdfPermissions,
        /// Whether XMP metadata is encrypted.
        encrypt_metadata: MetadataEncryption,
    },
}

impl CertificatePolicyPreset {
    /// Builds a [`SecurityPolicy`] combining this preset's cipher/permissions with passwords.
    #[must_use]
    pub fn to_security_policy(
        &self,
        user_password: impl Into<String>,
        owner_password: impl Into<String>,
    ) -> SecurityPolicy {
        let (algorithm, permissions, encrypt_metadata) = match self {
            Self::ConfidentialInternal => (
                EncryptionAlgorithm::Aes256,
                PdfPermissions {
                    print_low_res: PermissionGrant::Allow,
                    print_high_res: PermissionGrant::Deny,
                    modify_contents: PermissionGrant::Deny,
                    copy_content: PermissionGrant::Deny,
                    modify_annotations: PermissionGrant::Allow,
                    fill_forms: PermissionGrant::Allow,
                    extract_accessibility: PermissionGrant::Allow,
                    assemble_document: PermissionGrant::Deny,
                },
                MetadataEncryption::Encrypted,
            ),
            Self::ReadOnlyDistribution => (
                EncryptionAlgorithm::Aes256,
                PdfPermissions::read_only(),
                MetadataEncryption::Plaintext,
            ),
            Self::HighSecurityAes256 => (
                EncryptionAlgorithm::Aes256,
                PdfPermissions {
                    print_low_res: PermissionGrant::Deny,
                    print_high_res: PermissionGrant::Deny,
                    modify_contents: PermissionGrant::Deny,
                    copy_content: PermissionGrant::Deny,
                    modify_annotations: PermissionGrant::Deny,
                    fill_forms: PermissionGrant::Deny,
                    extract_accessibility: PermissionGrant::Allow,
                    assemble_document: PermissionGrant::Deny,
                },
                MetadataEncryption::Encrypted,
            ),
            Self::Custom {
                algorithm,
                permissions,
                encrypt_metadata,
            } => (*algorithm, *permissions, *encrypt_metadata),
        };
        SecurityPolicy {
            algorithm,
            user_password: user_password.into(),
            owner_password: owner_password.into(),
            permissions,
            encrypt_metadata,
        }
    }
}

/// Applies `preset` with `user_password` and `owner_password` to `pdf_path`, writing the
/// encrypted PDF to `out_path`.
///
/// # Errors
///
/// Returns [`CertSignError`] if reading, encrypting, or writing fails.
pub fn apply_security_preset(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    preset: &CertificatePolicyPreset,
    user_password: &str,
    owner_password: &str,
) -> Result<()> {
    let bytes = fs::read(pdf_path.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;
    let policy = preset.to_security_policy(user_password, owner_password);
    let encrypted =
        encrypt_pdf(&bytes, &policy).map_err(|e| CertSignError::Crypto(e.to_string()))?;
    fs::write(out_path.as_ref(), encrypted).map_err(|e| CertSignError::Io(e.to_string()))?;
    Ok(())
}

/// Issues a new self-signed Ed25519 X.509 v3 Digital ID and persists it into `store_dir` as a
/// passphrase-protected `.exid.json` container.
///
/// # Errors
///
/// Returns [`CertSignError`] if `common_name` is empty, certificate generation fails, or disk I/O fails.
pub fn create_self_signed_digital_id(
    store_dir: impl AsRef<Path>,
    spec: &SelfSignedIdSpec,
) -> Result<DigitalIdSummary> {
    let cn = spec.common_name.trim();
    if cn.is_empty() {
        return Err(CertSignError::InvalidState(
            "common_name must not be empty".to_owned(),
        ));
    }
    fs::create_dir_all(store_dir.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;

    let now = current_unix_secs();
    let days = i64::from(spec.validity_days.clamp(1, 3650));
    let validity = CertValidity {
        not_before: now,
        not_after: now + days * 86_400,
    };

    let nonce = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = derive_entropy_seed(cn, now, nonce);
    let signing_key = SigningKey::from_bytes(&seed);
    let serial = ((now as u64) << 16) ^ (nonce.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let dn = DistinguishedName {
        common_name: cn.to_owned(),
        organization: spec.organization.clone().filter(|s| !s.trim().is_empty()),
        country: spec.country.clone().filter(|s| !s.trim().is_empty()),
    };

    let cert = X509Certificate::issue_ed25519(
        &dn,
        &signing_key.verifying_key(),
        None,
        &signing_key,
        validity,
        CertRole::EndEntity,
        serial.max(1),
    )
    .map_err(|e| CertSignError::Crypto(e.to_string()))?;

    let fp = format_fingerprint(&cert.sha256_digest());
    let slug = sanitize_id_slug(cn);
    let short_fp: String = cert
        .sha256_digest()
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    let id = format!("{slug}-{short_fp}");
    let file_path = store_dir.as_ref().join(format!("{id}.exid.json"));

    let salt = derive_entropy_seed(&fp, now.wrapping_add(7), nonce);
    let (masked_key, mac_hex) = protect_seed(&seed, &spec.passphrase, &salt);

    let payload = json!({
        "format": "ecclesia-digital-id-v1",
        "id": id,
        "common_name": cert.subject.common_name,
        "organization": cert.subject.organization,
        "country": cert.subject.country,
        "email": spec.email,
        "key_algorithm": "Ed25519",
        "cert_der_b64": B64.encode(&cert.raw_der),
        "salt_b64": B64.encode(salt),
        "key_masked_b64": B64.encode(masked_key),
        "key_mac": mac_hex,
    });
    let json_str =
        serde_json::to_string_pretty(&payload).map_err(|e| CertSignError::Json(e.to_string()))?;
    fs::write(&file_path, json_str).map_err(|e| CertSignError::Io(e.to_string()))?;

    let serial_hex = cert.serial_hex();
    Ok(DigitalIdSummary {
        id,
        common_name: cert.subject.common_name,
        organization: cert.subject.organization,
        country: cert.subject.country,
        email: spec.email.clone(),
        serial_hex,
        sha256_fingerprint: fp,
        not_before_unix: cert.not_before,
        not_after_unix: cert.not_after,
        key_algorithm: "Ed25519".to_owned(),
        file_path: Some(file_path),
    })
}

/// Inspects a saved `.exid.json` Digital ID, X.509 `.cer`/`.der`/`.pem` certificate, or PKCS#12
/// (`.p12`/`.pfx`) container and returns its [`DigitalIdSummary`].
///
/// # Errors
///
/// Returns [`CertSignError`] if the file cannot be read, is malformed, or the optional passphrase
/// does not match a protected `.exid.json` container.
pub fn inspect_pkcs12_summary(
    path: impl AsRef<Path>,
    passphrase: Option<&str>,
) -> Result<DigitalIdSummary> {
    let p = path.as_ref();
    let bytes = fs::read(p).map_err(|e| CertSignError::Io(e.to_string()))?;
    if bytes.is_empty() {
        return Err(CertSignError::InvalidContainer("empty file".to_owned()));
    }

    // 1. EcclesiaPDF JSON Digital ID container.
    if bytes.first() == Some(&b'{') {
        return inspect_exid_json(&bytes, p, passphrase);
    }

    // 2. PEM-encoded X.509 certificate.
    if let Ok(text) = std::str::from_utf8(&bytes)
        && let Some(der) = decode_pem_cert(text)
    {
        return summary_from_x509_der(&der, p);
    }

    // 3. Raw DER X.509 certificate.
    if let Ok(summary) = summary_from_x509_der(&bytes, p) {
        return Ok(summary);
    }

    // 4. PKCS#12 / PFX ASN.1 SEQUENCE (RFC 7292): starts with tag 0x30 and version INTEGER 3.
    if bytes[0] == 0x30 && bytes.len() >= 16 {
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        let fp = format_fingerprint(&digest);
        let id = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("pkcs12")
            .to_owned();
        // Scan for an embedded unencrypted X.509 cert or readable CN label inside the PFX payload.
        if let Some(cert) = scan_embedded_x509(&bytes) {
            let serial_hex = cert.serial_hex();
            let sha256_fingerprint = format_fingerprint(&cert.sha256_digest());
            return Ok(DigitalIdSummary {
                id,
                common_name: cert.subject.common_name,
                organization: cert.subject.organization,
                country: cert.subject.country,
                email: None,
                serial_hex,
                sha256_fingerprint,
                not_before_unix: cert.not_before,
                not_after_unix: cert.not_after,
                key_algorithm: "PKCS#12".to_owned(),
                file_path: Some(p.to_path_buf()),
            });
        }
        let fallback_cn = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("PKCS#12 Digital ID")
            .to_owned();
        return Ok(DigitalIdSummary {
            id,
            common_name: fallback_cn,
            organization: None,
            country: None,
            email: None,
            serial_hex: format!("{:02X}{:02X}{:02X}{:02X}", digest[0], digest[1], digest[2], digest[3]),
            sha256_fingerprint: fp,
            not_before_unix: 0,
            not_after_unix: 0,
            key_algorithm: "PKCS#12 (Encrypted)".to_owned(),
            file_path: Some(p.to_path_buf()),
        });
    }

    Err(CertSignError::InvalidContainer(format!(
        "unrecognized certificate or PKCS#12 format: {}",
        p.display()
    )))
}

/// Lists all saved Digital IDs (`.exid.json`, `.p12`, `.pfx`, `.cer`, `.pem`) inside `store_dir`.
///
/// # Errors
///
/// Returns [`CertSignError::Io`] if `store_dir` exists but cannot be enumerated.
pub fn list_saved_digital_ids(store_dir: impl AsRef<Path>) -> Result<Vec<DigitalIdSummary>> {
    let dir = store_dir.as_ref();
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| CertSignError::Io(e.to_string()))? {
        let entry = entry.map_err(|e| CertSignError::Io(e.to_string()))?;
        let path = entry.path();
        if path.is_file() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name.ends_with(".exid.json")
                || name.ends_with(".p12")
                || name.ends_with(".pfx")
                || name.ends_with(".cer")
                || name.ends_with(".pem")
            {
                entries.push(path);
            }
        }
    }
    entries.sort();

    let mut out = Vec::new();
    for path in entries {
        if let Ok(summary) = inspect_pkcs12_summary(&path, None) {
            out.push(summary);
        }
    }
    Ok(out)
}

/// Options for signing a PDF with a saved `.exid.json` Digital ID via [`sign_pdf_with_saved_id`].
#[derive(Clone, PartialEq)]
pub struct SavedIdSignOptions {
    /// Passphrase that unlocks the saved `.exid.json` Digital ID.
    pub passphrase: String,
    /// PDF signature field name (`/T`).
    pub field_name: String,
    /// Optional signing reason recorded in `/Reason`.
    pub reason: Option<String>,
    /// Optional signing location recorded in `/Location`.
    pub location: Option<String>,
    /// Optional visible signature placement `(zero_based_page, rect)`.
    pub visible_box: Option<(usize, PageRect)>,
}

impl fmt::Debug for SavedIdSignOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedIdSignOptions")
            .field("passphrase", &"<redacted>")
            .field("field_name", &self.field_name)
            .field("reason", &self.reason)
            .field("location", &self.location)
            .field("visible_box", &self.visible_box)
            .finish()
    }
}

/// Signs `pdf_path` using a saved `.exid.json` Digital ID and writes the cryptographically signed
/// PDF to `out_path`.
///
/// # Errors
///
/// Returns [`CertSignError`] if the Digital ID cannot be unlocked, or PDF signing fails.
pub fn sign_pdf_with_saved_id(
    pdf_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    id_path: impl AsRef<Path>,
    options: &SavedIdSignOptions,
) -> Result<()> {
    let id_bytes = fs::read(id_path.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;
    let val: Value =
        serde_json::from_slice(&id_bytes).map_err(|e| CertSignError::Json(e.to_string()))?;
    let cert_b64 = val
        .get("cert_der_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| CertSignError::InvalidContainer("missing cert_der_b64".to_owned()))?;
    let salt_b64 = val
        .get("salt_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| CertSignError::InvalidContainer("missing salt_b64".to_owned()))?;
    let masked_b64 = val
        .get("key_masked_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| CertSignError::InvalidContainer("missing key_masked_b64".to_owned()))?;
    let expected_mac = val
        .get("key_mac")
        .and_then(Value::as_str)
        .ok_or_else(|| CertSignError::InvalidContainer("missing key_mac".to_owned()))?;

    let cert_der = B64
        .decode(cert_b64)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;
    let salt_vec = B64
        .decode(salt_b64)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;
    let masked_vec = B64
        .decode(masked_b64)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;
    let salt: [u8; 32] = salt_vec
        .try_into()
        .map_err(|_| CertSignError::InvalidContainer("bad salt length".to_owned()))?;
    let masked: [u8; 32] = masked_vec
        .try_into()
        .map_err(|_| CertSignError::InvalidContainer("bad masked key length".to_owned()))?;

    let seed = unprotect_seed(&masked, &options.passphrase, &salt, expected_mac)?;
    let signing_key = SigningKey::from_bytes(&seed);
    let cert = X509Certificate::from_der(&cert_der)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;

    let appearance = match options.visible_box {
        Some((page, rect)) => SignatureAppearance::Visible(VisibleAppearance {
            page,
            rect,
            content: VisibleSignatureContent::Typed {
                text: cert.subject.common_name.clone(),
                font_name: "Helv".to_owned(),
            },
            caption: Some(format!("Digitally signed by {}", cert.subject.common_name)),
        }),
        None => SignatureAppearance::Invisible,
    };

    let pdf_bytes = fs::read(pdf_path.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;
    let signed = sign_pdf_bytes(
        &pdf_bytes,
        &SignDocumentRequest {
            signer_cert: &cert,
            chain_certs: &[],
            signing_key: &signing_key,
            field_name: options.field_name.clone(),
            reason: options.reason.clone(),
            location: options.location.clone(),
            signing_time: current_unix_secs(),
            appearance,
            certification: Some(DocMdpPermission::FormFillAndSign),
            timestamp_token_der: None,
        },
    )
    .map_err(|e| CertSignError::Crypto(e.to_string()))?;

    fs::write(out_path.as_ref(), signed).map_err(|e| CertSignError::Io(e.to_string()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tool 21: Local-First Zero-Cloud E-Signature Request Package (`.exsign`)
// ---------------------------------------------------------------------------

/// Input field type assigned to a recipient in a local [`ESignEnvelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ESignFieldKind {
    /// Primary signature slot.
    Signature,
    /// Initials slot.
    Initials,
    /// Date-signed slot.
    DateSigned,
    /// Freeform text slot.
    Text,
    /// Acknowledgment checkbox slot.
    CheckBox,
}

impl ESignFieldKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Signature => "signature",
            Self::Initials => "initials",
            Self::DateSigned => "date_signed",
            Self::Text => "text",
            Self::CheckBox => "checkbox",
        }
    }

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "signature" => Ok(Self::Signature),
            "initials" => Ok(Self::Initials),
            "date_signed" => Ok(Self::DateSigned),
            "text" => Ok(Self::Text),
            "checkbox" => Ok(Self::CheckBox),
            other => Err(CertSignError::Json(format!("unknown field kind: {other}"))),
        }
    }
}

/// Signing state of one recipient in an [`ESignEnvelope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ESignRecipientStatus {
    /// Recipient has not yet signed.
    #[default]
    Pending,
    /// Recipient completed all required fields and signed.
    Signed,
    /// Recipient declined the request.
    Declined,
}

impl ESignRecipientStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Signed => "signed",
            Self::Declined => "declined",
        }
    }

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "signed" => Ok(Self::Signed),
            "declined" => Ok(Self::Declined),
            other => Err(CertSignError::Json(format!(
                "unknown recipient status: {other}"
            ))),
        }
    }
}

/// One recipient in a local offline multi-signer [`ESignEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ESignRecipient {
    /// Unique recipient identifier within the envelope.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Email address or contact handle.
    pub email: String,
    /// Role label (e.g. `"Signer"`, `"Approver"`, `"Witness"`).
    pub role: String,
    /// Signing sequence order (1-based).
    pub order: usize,
    /// Current recipient status.
    pub status: ESignRecipientStatus,
    /// Unix timestamp when signed, if completed.
    pub signed_at_unix: Option<i64>,
    /// SHA-256 signature receipt hash binding recipient, document hash, and field values.
    pub signature_hash: Option<String>,
}

/// One positioned field slot assigned to a recipient inside an [`ESignEnvelope`].
#[derive(Debug, Clone, PartialEq)]
pub struct ESignFieldSlot {
    /// Unique field slot identifier.
    pub id: String,
    /// ID of the assigned [`ESignRecipient`].
    pub recipient_id: String,
    /// Field type.
    pub kind: ESignFieldKind,
    /// Zero-based PDF page index.
    pub page: usize,
    /// Field rectangle in top-down page points.
    pub rect: PageRect,
    /// Whether this field must be completed before signing.
    pub required: bool,
    /// Completed field value, when filled.
    pub filled_value: Option<String>,
}

/// One tamper-evident chained audit entry in an [`ESignEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ESignAuditEvent {
    /// Unix UTC timestamp of the event.
    pub timestamp_unix: i64,
    /// Actor display name or ID.
    pub actor: String,
    /// Action label (e.g. `"ENVELOPE_CREATED"`, `"RECIPIENT_SIGNED"`).
    pub action: String,
    /// Human-readable event detail.
    pub detail: String,
    /// Chained SHA-256 hex digest linking this entry to the previous audit entry.
    pub event_hash: String,
}

/// Complete offline E-Signature Request Package (`.exsign`) with tamper-evident audit trail.
#[derive(Debug, Clone, PartialEq)]
pub struct ESignEnvelope {
    /// Unique envelope identifier.
    pub envelope_id: String,
    /// Request title.
    pub title: String,
    /// Optional instructions message to recipients.
    pub message: String,
    /// Creation timestamp (Unix UTC seconds).
    pub created_at_unix: i64,
    /// Original PDF filename.
    pub document_name: String,
    /// Hex-encoded SHA-256 digest of the source PDF bytes.
    pub document_sha256: String,
    /// Ordered list of recipients.
    pub recipients: Vec<ESignRecipient>,
    /// Positioned signature/form field slots.
    pub field_slots: Vec<ESignFieldSlot>,
    /// Tamper-evident hash-chained audit trail.
    pub audit_trail: Vec<ESignAuditEvent>,
}

/// Result returned by [`verify_esign_envelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ESignVerificationReport {
    /// `true` when the linked PDF matches `document_sha256` (or no PDF path was passed).
    pub document_hash_matches: bool,
    /// `true` when every event in `audit_trail` verifies its chained SHA-256 digest.
    pub audit_chain_valid: bool,
    /// Count of recipients with [`ESignRecipientStatus::Signed`].
    pub signed_recipients: usize,
    /// Total recipient count.
    pub total_recipients: usize,
    /// `true` when all recipients have signed and integrity checks pass.
    pub is_complete: bool,
    /// List of integrity or completion issues found.
    pub issues: Vec<String>,
}

/// Creates a new local offline [`ESignEnvelope`] bound cryptographically to `pdf_path`'s SHA-256.
///
/// # Errors
///
/// Returns [`CertSignError`] if `pdf_path` cannot be read or `recipients` is empty.
pub fn create_esign_envelope(
    pdf_path: impl AsRef<Path>,
    title: impl Into<String>,
    message: impl Into<String>,
    recipients: Vec<ESignRecipient>,
    field_slots: Vec<ESignFieldSlot>,
) -> Result<ESignEnvelope> {
    if recipients.is_empty() {
        return Err(CertSignError::InvalidState(
            "at least one recipient is required".to_owned(),
        ));
    }
    let pdf_bytes = fs::read(pdf_path.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;
    let doc_hash = sha256_hex(&pdf_bytes);
    let doc_name = pdf_path
        .as_ref()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document.pdf")
        .to_owned();
    let now = current_unix_secs();
    let nonce = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let env_id = format!("exsign-{}-{nonce:04x}", &doc_hash[..8]);

    let title_str = title.into();
    let mut envelope = ESignEnvelope {
        envelope_id: env_id,
        title: title_str.clone(),
        message: message.into(),
        created_at_unix: now,
        document_name: doc_name,
        document_sha256: doc_hash,
        recipients,
        field_slots,
        audit_trail: Vec::new(),
    };
    let created_detail = format!("Created envelope '{title_str}' for {}", envelope.document_name);
    append_audit_event(
        &mut envelope,
        now,
        "sender",
        "ENVELOPE_CREATED",
        &created_detail,
    );
    Ok(envelope)
}

/// Records a recipient's filled slot values and signature receipt into `envelope`, appending a
/// chained audit entry.
///
/// # Errors
///
/// Returns [`CertSignError::InvalidState`] if `recipient_id` is unknown or required slots are missing.
pub fn record_recipient_signature(
    envelope: &mut ESignEnvelope,
    recipient_id: &str,
    signer_display_name: &str,
    field_values: &BTreeMap<String, String>,
    timestamp_unix: i64,
) -> Result<()> {
    let rec_idx = envelope
        .recipients
        .iter()
        .position(|r| r.id == recipient_id)
        .ok_or_else(|| {
            CertSignError::InvalidState(format!("recipient '{recipient_id}' not found"))
        })?;

    // Validate required slots for this recipient.
    for slot in &envelope.field_slots {
        if slot.recipient_id == recipient_id && slot.required {
            let provided = field_values
                .get(&slot.id)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .or(slot.filled_value.as_deref().filter(|s| !s.trim().is_empty()));
            if provided.is_none() {
                return Err(CertSignError::InvalidState(format!(
                    "required field slot '{}' missing value for recipient '{}'",
                    slot.id, recipient_id
                )));
            }
        }
    }

    for slot in &mut envelope.field_slots {
        if slot.recipient_id == recipient_id
            && let Some(val) = field_values.get(&slot.id)
        {
            slot.filled_value = Some(val.clone());
        }
    }

    let mut receipt_hasher = Sha256::new();
    receipt_hasher.update(envelope.document_sha256.as_bytes());
    receipt_hasher.update(b"|");
    receipt_hasher.update(recipient_id.as_bytes());
    receipt_hasher.update(b"|");
    receipt_hasher.update(signer_display_name.as_bytes());
    receipt_hasher.update(b"|");
    receipt_hasher.update(timestamp_unix.to_string().as_bytes());
    for (k, v) in field_values {
        receipt_hasher.update(b"|");
        receipt_hasher.update(k.as_bytes());
        receipt_hasher.update(b"=");
        receipt_hasher.update(v.as_bytes());
    }
    let receipt_hex = to_hex(&receipt_hasher.finalize());

    envelope.recipients[rec_idx].status = ESignRecipientStatus::Signed;
    envelope.recipients[rec_idx].signed_at_unix = Some(timestamp_unix);
    envelope.recipients[rec_idx].signature_hash = Some(receipt_hex.clone());

    append_audit_event(
        envelope,
        timestamp_unix,
        signer_display_name,
        "RECIPIENT_SIGNED",
        &format!("Recipient '{recipient_id}' signed (receipt {})", &receipt_hex[..16]),
    );
    Ok(())
}

/// Verifies an [`ESignEnvelope`]'s tamper-evident audit hash chain and optionally checks the
/// source PDF bytes at `pdf_path` against `envelope.document_sha256`.
///
/// # Errors
///
/// Returns [`CertSignError::Io`] if `pdf_path` is provided and cannot be read.
pub fn verify_esign_envelope(
    envelope: &ESignEnvelope,
    pdf_path: Option<&Path>,
) -> Result<ESignVerificationReport> {
    let mut issues = Vec::new();
    let document_hash_matches = if let Some(path) = pdf_path {
        let bytes = fs::read(path).map_err(|e| CertSignError::Io(e.to_string()))?;
        let actual = sha256_hex(&bytes);
        let ok = actual == envelope.document_sha256;
        if !ok {
            issues.push("PDF SHA-256 does not match envelope document_sha256".to_owned());
        }
        ok
    } else {
        true
    };

    let mut audit_chain_valid = !envelope.audit_trail.is_empty();
    let mut prev_hash = "GENESIS".to_owned();
    for (idx, ev) in envelope.audit_trail.iter().enumerate() {
        let expected = compute_audit_hash(
            &prev_hash,
            &envelope.document_sha256,
            ev.timestamp_unix,
            &ev.actor,
            &ev.action,
            &ev.detail,
        );
        if ev.event_hash != expected {
            audit_chain_valid = false;
            issues.push(format!("audit chain mismatch at entry {idx}"));
        }
        prev_hash = ev.event_hash.clone();
    }
    if envelope.audit_trail.is_empty() {
        issues.push("audit trail is empty".to_owned());
    }

    let signed_recipients = envelope
        .recipients
        .iter()
        .filter(|r| r.status == ESignRecipientStatus::Signed)
        .count();
    let total_recipients = envelope.recipients.len();
    let is_complete = document_hash_matches
        && audit_chain_valid
        && total_recipients > 0
        && signed_recipients == total_recipients;

    Ok(ESignVerificationReport {
        document_hash_matches,
        audit_chain_valid,
        signed_recipients,
        total_recipients,
        is_complete,
        issues,
    })
}

impl ESignEnvelope {
    /// Serializes this envelope to pretty-printed JSON (`.exsign`).
    ///
    /// # Errors
    ///
    /// Returns [`CertSignError::Json`] if serialization fails.
    pub fn to_json(&self) -> Result<String> {
        let recipients: Vec<Value> = self
            .recipients
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "name": r.name,
                    "email": r.email,
                    "role": r.role,
                    "order": r.order,
                    "status": r.status.as_str(),
                    "signed_at_unix": r.signed_at_unix,
                    "signature_hash": r.signature_hash,
                })
            })
            .collect();
        let slots: Vec<Value> = self
            .field_slots
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "recipient_id": s.recipient_id,
                    "kind": s.kind.as_str(),
                    "page": s.page,
                    "rect": [s.rect.x0, s.rect.y0, s.rect.x1, s.rect.y1],
                    "required": s.required,
                    "filled_value": s.filled_value,
                })
            })
            .collect();
        let trail: Vec<Value> = self
            .audit_trail
            .iter()
            .map(|ev| {
                json!({
                    "timestamp_unix": ev.timestamp_unix,
                    "actor": ev.actor,
                    "action": ev.action,
                    "detail": ev.detail,
                    "event_hash": ev.event_hash,
                })
            })
            .collect();

        let root = json!({
            "format": "ecclesia-esign-v1",
            "envelope_id": self.envelope_id,
            "title": self.title,
            "message": self.message,
            "created_at_unix": self.created_at_unix,
            "document_name": self.document_name,
            "document_sha256": self.document_sha256,
            "recipients": recipients,
            "field_slots": slots,
            "audit_trail": trail,
        });
        serde_json::to_string_pretty(&root).map_err(|e| CertSignError::Json(e.to_string()))
    }

    /// Parses an [`ESignEnvelope`] from JSON text.
    ///
    /// # Errors
    ///
    /// Returns [`CertSignError::Json`] if any required field is missing or malformed.
    pub fn from_json(json_str: &str) -> Result<Self> {
        let root: Value =
            serde_json::from_str(json_str).map_err(|e| CertSignError::Json(e.to_string()))?;
        let obj = root
            .as_object()
            .ok_or_else(|| CertSignError::Json("envelope root must be a JSON object".to_owned()))?;

        let req_str = |map: &Map<String, Value>, k: &str| -> Result<String> {
            map.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| CertSignError::Json(format!("missing string field '{k}'")))
        };

        let mut recipients = Vec::new();
        for item in obj
            .get("recipients")
            .and_then(Value::as_array)
            .ok_or_else(|| CertSignError::Json("missing recipients array".to_owned()))?
        {
            let m = item
                .as_object()
                .ok_or_else(|| CertSignError::Json("recipient must be object".to_owned()))?;
            recipients.push(ESignRecipient {
                id: req_str(m, "id")?,
                name: req_str(m, "name")?,
                email: req_str(m, "email")?,
                role: req_str(m, "role")?,
                order: m.get("order").and_then(Value::as_u64).unwrap_or(1) as usize,
                status: ESignRecipientStatus::from_str(&req_str(m, "status")?)?,
                signed_at_unix: m.get("signed_at_unix").and_then(Value::as_i64),
                signature_hash: m
                    .get("signature_hash")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }

        let mut field_slots = Vec::new();
        for item in obj
            .get("field_slots")
            .and_then(Value::as_array)
            .ok_or_else(|| CertSignError::Json("missing field_slots array".to_owned()))?
        {
            let m = item
                .as_object()
                .ok_or_else(|| CertSignError::Json("field slot must be object".to_owned()))?;
            let r = m
                .get("rect")
                .and_then(Value::as_array)
                .ok_or_else(|| CertSignError::Json("field slot missing rect".to_owned()))?;
            if r.len() < 4 {
                return Err(CertSignError::Json("field slot rect needs 4 numbers".to_owned()));
            }
            field_slots.push(ESignFieldSlot {
                id: req_str(m, "id")?,
                recipient_id: req_str(m, "recipient_id")?,
                kind: ESignFieldKind::from_str(&req_str(m, "kind")?)?,
                page: m.get("page").and_then(Value::as_u64).unwrap_or(0) as usize,
                rect: PageRect {
                    x0: r[0].as_f64().unwrap_or(0.0) as f32,
                    y0: r[1].as_f64().unwrap_or(0.0) as f32,
                    x1: r[2].as_f64().unwrap_or(0.0) as f32,
                    y1: r[3].as_f64().unwrap_or(0.0) as f32,
                },
                required: m.get("required").and_then(Value::as_bool).unwrap_or(true),
                filled_value: m
                    .get("filled_value")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }

        let mut audit_trail = Vec::new();
        for item in obj
            .get("audit_trail")
            .and_then(Value::as_array)
            .ok_or_else(|| CertSignError::Json("missing audit_trail array".to_owned()))?
        {
            let m = item
                .as_object()
                .ok_or_else(|| CertSignError::Json("audit event must be object".to_owned()))?;
            audit_trail.push(ESignAuditEvent {
                timestamp_unix: m.get("timestamp_unix").and_then(Value::as_i64).unwrap_or(0),
                actor: req_str(m, "actor")?,
                action: req_str(m, "action")?,
                detail: req_str(m, "detail")?,
                event_hash: req_str(m, "event_hash")?,
            });
        }

        Ok(Self {
            envelope_id: req_str(obj, "envelope_id")?,
            title: req_str(obj, "title")?,
            message: req_str(obj, "message")?,
            created_at_unix: obj
                .get("created_at_unix")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            document_name: req_str(obj, "document_name")?,
            document_sha256: req_str(obj, "document_sha256")?,
            recipients,
            field_slots,
            audit_trail,
        })
    }

    /// Saves this envelope as pretty-printed JSON to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CertSignError`] if serialization or writing fails.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> Result<()> {
        let json = self.to_json()?;
        fs::write(path.as_ref(), json).map_err(|e| CertSignError::Io(e.to_string()))
    }

    /// Loads an [`ESignEnvelope`] from a JSON file on disk.
    ///
    /// # Errors
    ///
    /// Returns [`CertSignError`] if reading or parsing fails.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self> {
        let text = fs::read_to_string(path.as_ref()).map_err(|e| CertSignError::Io(e.to_string()))?;
        Self::from_json(&text)
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn inspect_exid_json(
    bytes: &[u8],
    path: &Path,
    passphrase: Option<&str>,
) -> Result<DigitalIdSummary> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|e| CertSignError::Json(e.to_string()))?;
    let cert_b64 = val
        .get("cert_der_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| CertSignError::InvalidContainer("missing cert_der_b64".to_owned()))?;
    let cert_der = B64
        .decode(cert_b64)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;

    if let Some(pw) = passphrase
        && let (Some(salt_b64), Some(masked_b64), Some(mac)) = (
            val.get("salt_b64").and_then(Value::as_str),
            val.get("key_masked_b64").and_then(Value::as_str),
            val.get("key_mac").and_then(Value::as_str),
        )
    {
        let salt: [u8; 32] = B64
            .decode(salt_b64)
            .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?
            .try_into()
            .map_err(|_| CertSignError::InvalidContainer("invalid salt".to_owned()))?;
        let masked: [u8; 32] = B64
            .decode(masked_b64)
            .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?
            .try_into()
            .map_err(|_| CertSignError::InvalidContainer("invalid masked key".to_owned()))?;
        let _ = unprotect_seed(&masked, pw, &salt, mac)?;
    }

    let cert = X509Certificate::from_der(&cert_der)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("digital-id")
                .to_owned()
        });
    let email = val.get("email").and_then(Value::as_str).map(str::to_owned);
    let key_algorithm = val
        .get("key_algorithm")
        .and_then(Value::as_str)
        .unwrap_or("Ed25519")
        .to_owned();

    let serial_hex = cert.serial_hex();
    let sha256_fingerprint = format_fingerprint(&cert.sha256_digest());
    Ok(DigitalIdSummary {
        id,
        common_name: cert.subject.common_name,
        organization: cert.subject.organization,
        country: cert.subject.country,
        email,
        serial_hex,
        sha256_fingerprint,
        not_before_unix: cert.not_before,
        not_after_unix: cert.not_after,
        key_algorithm,
        file_path: Some(path.to_path_buf()),
    })
}

fn summary_from_x509_der(der: &[u8], path: &Path) -> Result<DigitalIdSummary> {
    let cert = X509Certificate::from_der(der)
        .map_err(|e| CertSignError::InvalidContainer(e.to_string()))?;
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("certificate")
        .to_owned();
    let serial_hex = cert.serial_hex();
    let sha256_fingerprint = format_fingerprint(&cert.sha256_digest());
    Ok(DigitalIdSummary {
        id,
        common_name: cert.subject.common_name,
        organization: cert.subject.organization,
        country: cert.subject.country,
        email: None,
        serial_hex,
        sha256_fingerprint,
        not_before_unix: cert.not_before,
        not_after_unix: cert.not_after,
        key_algorithm: "X.509".to_owned(),
        file_path: Some(path.to_path_buf()),
    })
}

fn decode_pem_cert(text: &str) -> Option<Vec<u8>> {
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let start = text.find(begin)? + begin.len();
    let stop = text[start..].find(end)? + start;
    let body: String = text[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    B64.decode(body).ok()
}

fn scan_embedded_x509(bytes: &[u8]) -> Option<X509Certificate> {
    for i in 0..bytes.len().saturating_sub(64) {
        if bytes[i] == 0x30
            && bytes[i + 1] == 0x82
            && let Ok(cert) = X509Certificate::from_der(&bytes[i..])
        {
            return Some(cert);
        }
    }
    None
}

fn protect_seed(seed: &[u8; 32], passphrase: &str, salt: &[u8; 32]) -> ([u8; 32], String) {
    let mask = derive_passphrase_mask(passphrase, salt);
    let mut masked = [0u8; 32];
    for i in 0..32 {
        masked[i] = seed[i] ^ mask[i];
    }
    let mac = compute_key_mac(&masked, &mask, salt);
    (masked, mac)
}

fn unprotect_seed(
    masked: &[u8; 32],
    passphrase: &str,
    salt: &[u8; 32],
    expected_mac: &str,
) -> Result<[u8; 32]> {
    let mask = derive_passphrase_mask(passphrase, salt);
    let actual_mac = compute_key_mac(masked, &mask, salt);
    if actual_mac != expected_mac {
        return Err(CertSignError::WrongPassphrase);
    }
    let mut seed = [0u8; 32];
    for i in 0..32 {
        seed[i] = masked[i] ^ mask[i];
    }
    Ok(seed)
}

fn derive_passphrase_mask(passphrase: &str, salt: &[u8; 32]) -> [u8; 32] {
    let mut state: [u8; 32] = {
        let mut h = Sha256::new();
        h.update(b"ecclesia-exid-kdf-v1");
        h.update(salt);
        h.update(passphrase.as_bytes());
        h.finalize().into()
    };
    for _ in 0..256 {
        let mut h = Sha256::new();
        h.update(state);
        h.update(salt);
        state = h.finalize().into();
    }
    state
}

fn compute_key_mac(masked: &[u8; 32], mask: &[u8; 32], salt: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(b"ecclesia-exid-mac-v1");
    h.update(mask);
    h.update(salt);
    h.update(masked);
    to_hex(&h.finalize())
}

fn derive_entropy_seed(label: &str, now: i64, nonce: u64) -> [u8; 32] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut h = Sha256::new();
    h.update(label.as_bytes());
    h.update(now.to_le_bytes());
    h.update(nonce.to_le_bytes());
    h.update(nanos.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.finalize().into()
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1_760_000_000, |d| d.as_secs() as i64)
}

fn format_fingerprint(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(95);
    for (i, b) in digest.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        let _ = write!(out, "{b:02X}");
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(&Sha256::digest(bytes))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn sanitize_id_slug(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "signer".to_owned()
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn append_audit_event(
    envelope: &mut ESignEnvelope,
    timestamp_unix: i64,
    actor: &str,
    action: &str,
    detail: &str,
) {
    let prev = envelope
        .audit_trail
        .last()
        .map_or("GENESIS", |ev| ev.event_hash.as_str());
    let event_hash = compute_audit_hash(
        prev,
        &envelope.document_sha256,
        timestamp_unix,
        actor,
        action,
        detail,
    );
    envelope.audit_trail.push(ESignAuditEvent {
        timestamp_unix,
        actor: actor.to_owned(),
        action: action.to_owned(),
        detail: detail.to_owned(),
        event_hash,
    });
}

fn compute_audit_hash(
    prev_hash: &str,
    doc_sha256: &str,
    timestamp_unix: i64,
    actor: &str,
    action: &str,
    detail: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(prev_hash.as_bytes());
    h.update(b"|");
    h.update(doc_sha256.as_bytes());
    h.update(b"|");
    h.update(timestamp_unix.to_string().as_bytes());
    h.update(b"|");
    h.update(actor.as_bytes());
    h.update(b"|");
    h.update(action.as_bytes());
    h.update(b"|");
    h.update(detail.as_bytes());
    to_hex(&h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecclesia_core::crypto::inspect_encryption;
    use ecclesia_core::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ecclesia_cert_sign_{}_{name}",
            std::process::id()
        ))
    }

    #[test]
    fn creates_lists_inspects_digital_id_and_applies_security_preset() {
        let dir = temp_dir("ids");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        let spec = SelfSignedIdSpec {
            common_name: "Dr. Katherine Johnson".into(),
            organization: Some("Orbital Mechanics Lab".into()),
            country: Some("US".into()),
            email: Some("kj@example.org".into()),
            passphrase: "launch-window-secret".into(),
            validity_days: 365,
        };
        let created = create_self_signed_digital_id(&dir, &spec).expect("create id");
        assert_eq!(created.common_name, "Dr. Katherine Johnson");
        let id_path = created.file_path.clone().expect("path");

        let listed = list_saved_digital_ids(&dir).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].sha256_fingerprint, created.sha256_fingerprint);

        // Wrong passphrase must fail; correct passphrase must succeed.
        assert_eq!(
            inspect_pkcs12_summary(&id_path, Some("wrong")),
            Err(CertSignError::WrongPassphrase)
        );
        let ok = inspect_pkcs12_summary(&id_path, Some("launch-window-secret")).expect("inspect");
        assert_eq!(ok.common_name, "Dr. Katherine Johnson");

        // Security preset AES-256 encryption test.
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 300.0,
            height: 200.0,
            content: "BT /F1 12 Tf 20 150 Td (Confidential Memo) Tj ET".into(),
            crop_box: None,
        });
        let plain_pdf = dir.join("plain.pdf");
        let enc_pdf = dir.join("enc.pdf");
        fs::write(&plain_pdf, b.build().expect("pdf")).expect("write");

        apply_security_preset(
            &plain_pdf,
            &enc_pdf,
            &CertificatePolicyPreset::HighSecurityAes256,
            "user123",
            "owner456",
        )
        .expect("encrypt");
        let desc = inspect_encryption(&fs::read(&enc_pdf).expect("read enc"))
            .expect("inspect enc")
            .expect("encrypted");
        assert_eq!(desc.algorithm, EncryptionAlgorithm::Aes256);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_signs_serializes_and_verifies_local_esign_envelope() {
        let dir = temp_dir("esign");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        let pdf_path = dir.join("agreement.pdf");
        fs::write(&pdf_path, b"%PDF-1.7\n%mock-agreement\n").expect("write");

        let recipients = vec![ESignRecipient {
            id: "r1".into(),
            name: "Alan Turing".into(),
            email: "alan@example.org".into(),
            role: "Signer".into(),
            order: 1,
            status: ESignRecipientStatus::Pending,
            signed_at_unix: None,
            signature_hash: None,
        }];
        let slots = vec![ESignFieldSlot {
            id: "sig1".into(),
            recipient_id: "r1".into(),
            kind: ESignFieldKind::Signature,
            page: 0,
            rect: PageRect {
                x0: 72.0,
                y0: 600.0,
                x1: 250.0,
                y1: 648.0,
            },
            required: true,
            filled_value: None,
        }];

        let mut env =
            create_esign_envelope(&pdf_path, "NDA Agreement", "Please review", recipients, slots)
                .expect("create envelope");

        let mut vals = BTreeMap::new();
        vals.insert("sig1".into(), "Alan Turing".into());
        record_recipient_signature(&mut env, "r1", "Alan Turing", &vals, 1_760_200_000)
            .expect("record sig");

        let json = env.to_json().expect("to json");
        let restored = ESignEnvelope::from_json(&json).expect("from json");
        let report = verify_esign_envelope(&restored, Some(&pdf_path)).expect("verify");
        assert!(report.document_hash_matches);
        assert!(report.audit_chain_valid);
        assert!(report.is_complete);
        assert_eq!(report.signed_recipients, 1);

        // Tamper with audit trail and confirm detection.
        let mut tampered = restored;
        tampered.audit_trail[0].detail = "Tampered detail".into();
        let bad = verify_esign_envelope(&tampered, Some(&pdf_path)).expect("verify bad");
        assert!(!bad.audit_chain_valid);
        assert!(!bad.is_complete);

        let _ = fs::remove_dir_all(&dir);
    }
}
