//! Customize Tools (Tools 31-34):
//!
//! - **Tool 31 - Create Custom Tool**: Named custom tool sets grouping any subset of Tools 1-34
//!   with persistent JSON storage, ordering, import/export, and starter bundles.
//! - **Tool 32 - Action Wizard**: Reusable multi-step batch processing pipelines executing real
//!   `ecclesia-core` and `ecclesia-features` operations across single or multiple PDF files.
//! - **Tool 33 - Index**: Portable multi-PDF full-text catalog indexer (`.ecclesia-index.json`)
//!   with recursive folder scanning, inverted word index, fast search, and page snippets.
//! - **Tool 34 - JavaScript**: Document-level PDF JavaScript (`/Names /JavaScript`) and document
//!   trigger action (`/OpenAction`, `/AA`) inspector, editor, lexical validator, and stripper.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ecclesia_core::bates::{BatesConfig, apply_bates_to_pdf};
use ecclesia_core::compress::{CompressionProfile, CompressionSettings, compress_pdf};
use ecclesia_core::crypto::{
    EncryptionAlgorithm, MetadataEncryption, PdfPermissions, SanitizeOptions, SecurityPolicy,
    encrypt_pdf, sanitize_pdf,
};
use ecclesia_core::export_doc::{
    DocumentExportOptions, ExportPageRange, pdf_bytes_to_html, pdf_bytes_to_plain_text,
    pdf_to_markdown,
};
use ecclesia_core::headers::{
    BackgroundContent, BackgroundSpec, HeaderFooterSpec, TemplateContext, WatermarkContent,
    WatermarkLayer, WatermarkSpec, apply_background, apply_headers_footers, apply_watermark,
};
use ecclesia_core::page_ops::PageApplyScope;
use ecclesia_core::print_prod::{PdfStandard, convert_to_standard};
use ecclesia_core::pro_tools::auto_detect_url_links;
use ecclesia_mupdf::Document;
use flate2::read::ZlibDecoder;
use serde_json::{Map, Value};

use crate::accessibility::{AccessibilityFixSpec, apply_accessibility_fixes};
use crate::pdf_obj::{PdfStore, PdfVal};

/// Highest valid Pro Tool number (`1..=34`).
pub const MAX_PRO_TOOL_NUMBER: u8 = 34;

/// Error returned by Customize Tools 31-34 operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum CustomizeToolError {
    /// Filesystem read or write failure.
    Io(String),
    /// Invalid user input, empty name, or out-of-range tool number.
    InvalidInput(String),
    /// JSON serialization or schema parsing failure.
    Json(String),
    /// ISO 32000 PDF object-graph parsing or rewrite error.
    Pdf(String),
    /// MuPDF document open or text extraction error.
    Document(String),
    /// One step inside an Action Wizard pipeline failed.
    PipelineStep {
        /// Human-readable step name.
        step: String,
        /// Underlying failure message.
        reason: String,
    },
}

impl fmt::Display for CustomizeToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "customize tool I/O error: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Json(msg) => write!(f, "JSON error: {msg}"),
            Self::Pdf(msg) => write!(f, "PDF structure error: {msg}"),
            Self::Document(msg) => write!(f, "document error: {msg}"),
            Self::PipelineStep { step, reason } => {
                write!(f, "action step '{step}' failed: {reason}")
            }
        }
    }
}

impl std::error::Error for CustomizeToolError {}

/// Convenience result alias for Customize Tools 31-34.
pub type Result<T> = std::result::Result<T, CustomizeToolError>;

fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
    }
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ecclesia"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, bytes).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CustomizeToolError::Io(e.to_string())
    })
}

fn slugify_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "custom-set".to_owned()
    } else {
        out
    }
}

// ===========================================================================
// Tool 31: Create Custom Tool (Named Custom Tool Sets)
// ===========================================================================

/// One named Custom Tool Set grouping an ordered list of Pro Tool numbers (`1..=34`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomToolSet {
    /// Stable slug identifier unique inside a [`CustomToolStore`].
    pub id: String,
    /// Human-readable name displayed in the All Tools Hub.
    pub name: String,
    /// Optional short description of the workflow this bundle covers.
    pub description: String,
    /// Ordered, deduplicated 1-based Pro Tool IDs (`1..=34`).
    pub tool_ids: Vec<u8>,
}

impl CustomToolSet {
    /// Creates and validates a [`CustomToolSet`], deduplicating `tool_ids` while preserving order.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError::InvalidInput`] if `name` is empty, `tool_ids` is empty, or
    /// any tool ID is outside `1..=34`.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        tool_ids: Vec<u8>,
    ) -> Result<Self> {
        let name = name.into().trim().to_owned();
        if name.is_empty() {
            return Err(CustomizeToolError::InvalidInput(
                "custom tool set name cannot be empty".to_owned(),
            ));
        }
        let mut deduped = Vec::with_capacity(tool_ids.len());
        let mut seen = BTreeSet::new();
        for id in tool_ids {
            if id == 0 || id > MAX_PRO_TOOL_NUMBER {
                return Err(CustomizeToolError::InvalidInput(format!(
                    "tool id {id} is out of range 1..={MAX_PRO_TOOL_NUMBER}"
                )));
            }
            if seen.insert(id) {
                deduped.push(id);
            }
        }
        if deduped.is_empty() {
            return Err(CustomizeToolError::InvalidInput(
                "custom tool set must contain at least one tool".to_owned(),
            ));
        }
        let id = slugify_id(&name);
        Ok(Self {
            id,
            name,
            description: description.into().trim().to_owned(),
            tool_ids: deduped,
        })
    }

    fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.id.clone()));
        obj.insert("name".to_owned(), Value::String(self.name.clone()));
        obj.insert(
            "description".to_owned(),
            Value::String(self.description.clone()),
        );
        obj.insert(
            "tool_ids".to_owned(),
            Value::Array(self.tool_ids.iter().map(|&n| Value::from(n)).collect()),
        );
        Value::Object(obj)
    }

    fn from_json_value(val: &Value) -> Result<Self> {
        let obj = val.as_object().ok_or_else(|| {
            CustomizeToolError::Json("custom tool set entry must be a JSON object".to_owned())
        })?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| CustomizeToolError::Json("missing 'name' field".to_owned()))?;
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let raw_ids = obj
            .get("tool_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| CustomizeToolError::Json("missing 'tool_ids' array".to_owned()))?;
        let mut ids = Vec::with_capacity(raw_ids.len());
        for entry in raw_ids {
            let num = entry.as_u64().ok_or_else(|| {
                CustomizeToolError::Json("tool_ids elements must be positive integers".to_owned())
            })?;
            let id = u8::try_from(num).map_err(|_| {
                CustomizeToolError::InvalidInput(format!("tool id {num} overflows u8"))
            })?;
            ids.push(id);
        }
        let mut set = Self::new(name, description, ids)?;
        if let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim)
            && !id.is_empty()
        {
            set.id = slugify_id(id);
        }
        Ok(set)
    }
}

/// Persistent collection of user-defined Custom Tool Sets (Tool 31).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomToolStore {
    /// Ordered custom tool sets.
    pub sets: Vec<CustomToolSet>,
}

impl CustomToolStore {
    /// Returns curated starter Custom Tool Sets for common PDF workflows.
    #[must_use]
    pub fn builtin_starter_sets() -> Vec<CustomToolSet> {
        vec![
            CustomToolSet {
                id: "legal-discovery".to_owned(),
                name: "Legal Discovery Bundle".to_owned(),
                description: "Bates numbering, redaction, password protection, and batch actions."
                    .to_owned(),
                tool_ids: vec![11, 23, 22, 20, 32],
            },
            CustomToolSet {
                id: "prepress-archival".to_owned(),
                name: "Prepress & Archival".to_owned(),
                description:
                    "Crop page boxes, optimize size, PDF/A & PDF/X standards, and print production."
                        .to_owned(),
                tool_ids: vec![7, 24, 25, 29, 30],
            },
            CustomToolSet {
                id: "research-review".to_owned(),
                name: "Research & Review".to_owned(),
                description:
                    "OCR, compare revisions, comments, links, and multi-PDF full-text index."
                        .to_owned(),
                tool_ids: vec![16, 27, 26, 6, 33],
            },
        ]
    }

    /// Loads a [`CustomToolStore`] from a JSON file, returning an empty store if the file does
    /// not yet exist.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] if reading or JSON decoding fails.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
        let mut store = Self::default();
        store.import_json(&text)?;
        Ok(store)
    }

    /// Atomically persists the store as pretty-printed JSON to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] on serialization or filesystem write failure.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json = self.export_json()?;
        write_bytes_atomically(path, json.as_bytes())
    }

    /// Inserts a new set or updates an existing set with the same `id`.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError::InvalidInput`] if the set fails validation.
    pub fn upsert(&mut self, set: CustomToolSet) -> Result<()> {
        let validated = CustomToolSet::new(set.name, set.description, set.tool_ids)?;
        let id = if set.id.trim().is_empty() {
            validated.id.clone()
        } else {
            slugify_id(&set.id)
        };
        let entry = CustomToolSet { id, ..validated };
        if let Some(existing) = self.sets.iter_mut().find(|s| s.id == entry.id) {
            *existing = entry;
        } else {
            self.sets.push(entry);
        }
        Ok(())
    }

    /// Removes the set with matching `id`, returning `true` if a set was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.sets.len();
        self.sets.retain(|s| s.id != id);
        self.sets.len() != before
    }

    /// Reorders `tool_id` within set `set_id` by `delta` (`-1` up, `+1` down).
    pub fn move_tool(&mut self, set_id: &str, tool_id: u8, delta: isize) -> bool {
        let Some(set) = self.sets.iter_mut().find(|s| s.id == set_id) else {
            return false;
        };
        let Some(pos) = set.tool_ids.iter().position(|&id| id == tool_id) else {
            return false;
        };
        let target = pos.saturating_add_signed(delta);
        if target >= set.tool_ids.len() || target == pos {
            return false;
        }
        set.tool_ids.swap(pos, target);
        true
    }

    /// Exports all sets in this store to a versioned JSON string.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError::Json`] if serialization fails.
    pub fn export_json(&self) -> Result<String> {
        let mut root = Map::new();
        root.insert("version".to_owned(), Value::from(1u32));
        root.insert(
            "sets".to_owned(),
            Value::Array(self.sets.iter().map(CustomToolSet::to_json_value).collect()),
        );
        serde_json::to_string_pretty(&Value::Object(root))
            .map_err(|e| CustomizeToolError::Json(e.to_string()))
    }

    /// Imports sets from a JSON string (merging by `id`), returning how many sets were imported.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] if JSON syntax or schema is invalid.
    pub fn import_json(&mut self, json: &str) -> Result<usize> {
        let parsed: Value =
            serde_json::from_str(json).map_err(|e| CustomizeToolError::Json(e.to_string()))?;
        let arr = parsed
            .get("sets")
            .and_then(Value::as_array)
            .or_else(|| parsed.as_array())
            .ok_or_else(|| {
                CustomizeToolError::Json("expected object with 'sets' array".to_owned())
            })?;
        let mut count = 0usize;
        for item in arr {
            let set = CustomToolSet::from_json_value(item)?;
            self.upsert(set)?;
            count += 1;
        }
        Ok(count)
    }
}

// ===========================================================================
// Tool 32: Action Wizard (Multi-Step Batch PDF Pipeline Engine)
// ===========================================================================

/// Single executable operation inside an [`ActionPipeline`] (Tool 32).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ActionStep {
    /// Add page header and/or footer text supporting `{page}`, `{pages}`, `{filename}` tokens.
    AddHeaderFooter {
        /// Optional top-center template string.
        top_center: Option<String>,
        /// Optional bottom-center template string.
        bottom_center: Option<String>,
    },
    /// Stamp a rotated text watermark on all pages.
    AddWatermark {
        /// Watermark text.
        text: String,
        /// Opacity in `0.05..=1.0`.
        opacity: f32,
        /// Rotation angle in degrees.
        angle_deg: f32,
    },
    /// Stamp sequential Bates numbers, automatically advancing the counter across batch files.
    AddBates {
        /// Prefix string (e.g. `"DISC-"`).
        prefix: String,
        /// Starting number for the first page of the first file.
        start_number: u64,
        /// Zero-padded digit width (`1..=12`).
        digits: usize,
    },
    /// Apply a solid RGB background tint behind all pages.
    ApplyBackgroundColor {
        /// RGB channels (`0.0..=1.0`).
        rgb: [f32; 3],
        /// Opacity (`0.05..=1.0`).
        opacity: f32,
    },
    /// Compress and deduplicate PDF streams using `profile`.
    OptimizePdf {
        /// Compression profile (`Screen`, `Ebook`, or `Print`).
        profile: CompressionProfile,
    },
    /// Encrypt output PDF with AES-256 passwords.
    EncryptPdf {
        /// User open password (may be empty for owner-only permissions lock).
        user_password: String,
        /// Owner password.
        owner_password: String,
    },
    /// Strip metadata, scripts, attachments, hidden layers, thumbnails, and comments.
    SanitizeHiddenInfo,
    /// Convert PDF toward ISO PDF/A-2b archival conformance.
    ConvertToPdfA2b,
    /// Convert PDF toward ISO PDF/X-4 prepress conformance.
    ConvertToPdfX4,
    /// Auto-detect plain-text URLs and wrap them in clickable `/Link` annotations.
    AutoDetectUrls,
    /// Apply PDF/UA accessibility metadata and optional autotagging.
    SetAccessibilityMeta {
        /// Optional document title.
        title: Option<String>,
        /// Optional BCP-47 language tag (e.g. `"en-US"`).
        language: Option<String>,
        /// Whether to autotag pages with `/StructTreeRoot`.
        autotag: bool,
    },
    /// Export companion plain text (`.txt`) alongside the processed PDF.
    ExportPlainText,
    /// Export companion structured Markdown (`.md`) alongside the processed PDF.
    ExportMarkdown,
    /// Export companion HTML (`.html`) alongside the processed PDF.
    ExportHtml,
}

impl ActionStep {
    /// Short human-readable step title.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::AddHeaderFooter { .. } => "Add Header & Footer",
            Self::AddWatermark { .. } => "Add Watermark",
            Self::AddBates { .. } => "Add Bates Numbering",
            Self::ApplyBackgroundColor { .. } => "Apply Background Tint",
            Self::OptimizePdf { .. } => "Optimize PDF",
            Self::EncryptPdf { .. } => "Encrypt PDF (AES-256)",
            Self::SanitizeHiddenInfo => "Sanitize Hidden Information",
            Self::ConvertToPdfA2b => "Convert to PDF/A-2b",
            Self::ConvertToPdfX4 => "Convert to PDF/X-4",
            Self::AutoDetectUrls => "Auto-Detect URL Links",
            Self::SetAccessibilityMeta { .. } => "Make Accessible (PDF/UA)",
            Self::ExportPlainText => "Export Plain Text (.txt)",
            Self::ExportMarkdown => "Export Markdown (.md)",
            Self::ExportHtml => "Export HTML (.html)",
        }
    }

    fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        match self {
            Self::AddHeaderFooter {
                top_center,
                bottom_center,
            } => {
                obj.insert("kind".into(), Value::String("add_header_footer".into()));
                if let Some(t) = top_center {
                    obj.insert("top_center".into(), Value::String(t.clone()));
                }
                if let Some(b) = bottom_center {
                    obj.insert("bottom_center".into(), Value::String(b.clone()));
                }
            }
            Self::AddWatermark {
                text,
                opacity,
                angle_deg,
            } => {
                obj.insert("kind".into(), Value::String("add_watermark".into()));
                obj.insert("text".into(), Value::String(text.clone()));
                obj.insert("opacity".into(), Value::from(f64::from(*opacity)));
                obj.insert("angle_deg".into(), Value::from(f64::from(*angle_deg)));
            }
            Self::AddBates {
                prefix,
                start_number,
                digits,
            } => {
                obj.insert("kind".into(), Value::String("add_bates".into()));
                obj.insert("prefix".into(), Value::String(prefix.clone()));
                obj.insert("start_number".into(), Value::from(*start_number));
                obj.insert("digits".into(), Value::from(*digits));
            }
            Self::ApplyBackgroundColor { rgb, opacity } => {
                obj.insert("kind".into(), Value::String("apply_background".into()));
                obj.insert(
                    "rgb".into(),
                    Value::Array(rgb.iter().map(|&c| Value::from(f64::from(c))).collect()),
                );
                obj.insert("opacity".into(), Value::from(f64::from(*opacity)));
            }
            Self::OptimizePdf { profile } => {
                obj.insert("kind".into(), Value::String("optimize_pdf".into()));
                let p = match profile {
                    CompressionProfile::Screen => "screen",
                    CompressionProfile::Ebook => "ebook",
                    CompressionProfile::Print => "print",
                    _ => "ebook",
                };
                obj.insert("profile".into(), Value::String(p.into()));
            }
            Self::EncryptPdf {
                user_password,
                owner_password,
            } => {
                obj.insert("kind".into(), Value::String("encrypt_pdf".into()));
                obj.insert("user_password".into(), Value::String(user_password.clone()));
                obj.insert(
                    "owner_password".into(),
                    Value::String(owner_password.clone()),
                );
            }
            Self::SanitizeHiddenInfo => {
                obj.insert("kind".into(), Value::String("sanitize_hidden_info".into()));
            }
            Self::ConvertToPdfA2b => {
                obj.insert("kind".into(), Value::String("convert_pdfa2b".into()));
            }
            Self::ConvertToPdfX4 => {
                obj.insert("kind".into(), Value::String("convert_pdfx4".into()));
            }
            Self::AutoDetectUrls => {
                obj.insert("kind".into(), Value::String("auto_detect_urls".into()));
            }
            Self::SetAccessibilityMeta {
                title,
                language,
                autotag,
            } => {
                obj.insert("kind".into(), Value::String("set_accessibility".into()));
                if let Some(t) = title {
                    obj.insert("title".into(), Value::String(t.clone()));
                }
                if let Some(l) = language {
                    obj.insert("language".into(), Value::String(l.clone()));
                }
                obj.insert("autotag".into(), Value::Bool(*autotag));
            }
            Self::ExportPlainText => {
                obj.insert("kind".into(), Value::String("export_txt".into()));
            }
            Self::ExportMarkdown => {
                obj.insert("kind".into(), Value::String("export_md".into()));
            }
            Self::ExportHtml => {
                obj.insert("kind".into(), Value::String("export_html".into()));
            }
        }
        Value::Object(obj)
    }

    fn from_json_value(val: &Value) -> Result<Self> {
        let obj = val.as_object().ok_or_else(|| {
            CustomizeToolError::Json("action step must be a JSON object".to_owned())
        })?;
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| CustomizeToolError::Json("action step missing 'kind'".to_owned()))?;
        match kind {
            "add_header_footer" => Ok(Self::AddHeaderFooter {
                top_center: obj
                    .get("top_center")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                bottom_center: obj
                    .get("bottom_center")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            }),
            "add_watermark" => Ok(Self::AddWatermark {
                text: obj
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("CONFIDENTIAL")
                    .to_owned(),
                opacity: obj.get("opacity").and_then(Value::as_f64).unwrap_or(0.25) as f32,
                angle_deg: obj.get("angle_deg").and_then(Value::as_f64).unwrap_or(45.0) as f32,
            }),
            "add_bates" => Ok(Self::AddBates {
                prefix: obj
                    .get("prefix")
                    .and_then(Value::as_str)
                    .unwrap_or("BATES-")
                    .to_owned(),
                start_number: obj.get("start_number").and_then(Value::as_u64).unwrap_or(1),
                digits: obj.get("digits").and_then(Value::as_u64).unwrap_or(6) as usize,
            }),
            "apply_background" => {
                let rgb_arr = obj.get("rgb").and_then(Value::as_array);
                let rgb = if let Some(arr) = rgb_arr
                    && arr.len() >= 3
                {
                    [
                        arr[0].as_f64().unwrap_or(0.98) as f32,
                        arr[1].as_f64().unwrap_or(0.96) as f32,
                        arr[2].as_f64().unwrap_or(0.90) as f32,
                    ]
                } else {
                    [0.98, 0.96, 0.90]
                };
                Ok(Self::ApplyBackgroundColor {
                    rgb,
                    opacity: obj.get("opacity").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                })
            }
            "optimize_pdf" => {
                let profile = match obj.get("profile").and_then(Value::as_str) {
                    Some("screen") => CompressionProfile::Screen,
                    Some("print") => CompressionProfile::Print,
                    _ => CompressionProfile::Ebook,
                };
                Ok(Self::OptimizePdf { profile })
            }
            "encrypt_pdf" => Ok(Self::EncryptPdf {
                user_password: obj
                    .get("user_password")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                owner_password: obj
                    .get("owner_password")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            "sanitize_hidden_info" => Ok(Self::SanitizeHiddenInfo),
            "convert_pdfa2b" => Ok(Self::ConvertToPdfA2b),
            "convert_pdfx4" => Ok(Self::ConvertToPdfX4),
            "auto_detect_urls" => Ok(Self::AutoDetectUrls),
            "set_accessibility" => Ok(Self::SetAccessibilityMeta {
                title: obj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                language: obj
                    .get("language")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                autotag: obj.get("autotag").and_then(Value::as_bool).unwrap_or(true),
            }),
            "export_txt" => Ok(Self::ExportPlainText),
            "export_md" => Ok(Self::ExportMarkdown),
            "export_html" => Ok(Self::ExportHtml),
            other => Err(CustomizeToolError::Json(format!(
                "unknown action step kind '{other}'"
            ))),
        }
    }
}

/// Reusable multi-step Action Wizard pipeline (Tool 32).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionPipeline {
    /// Stable slug identifier.
    pub id: String,
    /// Display name of the action.
    pub name: String,
    /// Summary of what the pipeline does.
    pub description: String,
    /// Ordered sequence of steps applied to each input PDF.
    pub steps: Vec<ActionStep>,
}

impl ActionPipeline {
    /// Built-in Action Wizard batch processing presets.
    #[must_use]
    pub fn builtin_presets() -> Vec<Self> {
        vec![
            Self {
                id: "prepare-for-distribution".to_owned(),
                name: "Prepare for Distribution".to_owned(),
                description:
                    "Sanitize hidden info, auto-detect URLs, add page numbers, and optimize size."
                        .to_owned(),
                steps: vec![
                    ActionStep::SanitizeHiddenInfo,
                    ActionStep::AutoDetectUrls,
                    ActionStep::AddHeaderFooter {
                        top_center: None,
                        bottom_center: Some("Page {page} of {pages}".to_owned()),
                    },
                    ActionStep::OptimizePdf {
                        profile: CompressionProfile::Ebook,
                    },
                ],
            },
            Self {
                id: "archive-pdfa".to_owned(),
                name: "Archive to PDF/A-2b".to_owned(),
                description:
                    "Sanitize scripts, set accessibility tags, and convert to ISO PDF/A-2b."
                        .to_owned(),
                steps: vec![
                    ActionStep::SanitizeHiddenInfo,
                    ActionStep::SetAccessibilityMeta {
                        title: None,
                        language: Some("en-US".to_owned()),
                        autotag: true,
                    },
                    ActionStep::ConvertToPdfA2b,
                ],
            },
            Self {
                id: "legal-bates-stamp".to_owned(),
                name: "Legal Bates & Confidential".to_owned(),
                description:
                    "Stamp sequential Bates numbers across files and add a subtle watermark."
                        .to_owned(),
                steps: vec![
                    ActionStep::AddBates {
                        prefix: "PROD-".to_owned(),
                        start_number: 1,
                        digits: 6,
                    },
                    ActionStep::AddWatermark {
                        text: "CONFIDENTIAL".to_owned(),
                        opacity: 0.18,
                        angle_deg: 45.0,
                    },
                ],
            },
            Self {
                id: "make-accessible-and-export".to_owned(),
                name: "Make Accessible + Markdown".to_owned(),
                description:
                    "Autotag document for PDF/UA, optimize, and export companion Markdown."
                        .to_owned(),
                steps: vec![
                    ActionStep::SetAccessibilityMeta {
                        title: None,
                        language: Some("en-US".to_owned()),
                        autotag: true,
                    },
                    ActionStep::OptimizePdf {
                        profile: CompressionProfile::Ebook,
                    },
                    ActionStep::ExportMarkdown,
                ],
            },
        ]
    }

    /// Serializes this pipeline to pretty-printed JSON.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError::Json`] if serialization fails.
    pub fn to_json(&self) -> Result<String> {
        let mut obj = Map::new();
        obj.insert("version".into(), Value::from(1u32));
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        obj.insert(
            "description".into(),
            Value::String(self.description.clone()),
        );
        obj.insert(
            "steps".into(),
            Value::Array(self.steps.iter().map(ActionStep::to_json_value).collect()),
        );
        serde_json::to_string_pretty(&Value::Object(obj))
            .map_err(|e| CustomizeToolError::Json(e.to_string()))
    }

    /// Parses a pipeline from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] on malformed JSON or unknown step kinds.
    pub fn from_json(json: &str) -> Result<Self> {
        let parsed: Value =
            serde_json::from_str(json).map_err(|e| CustomizeToolError::Json(e.to_string()))?;
        let obj = parsed.as_object().ok_or_else(|| {
            CustomizeToolError::Json("pipeline JSON must be an object".to_owned())
        })?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CustomizeToolError::Json("pipeline missing 'name'".to_owned()))?
            .to_owned();
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(slugify_id)
            .unwrap_or_else(|| slugify_id(&name));
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let raw_steps = obj
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| CustomizeToolError::Json("pipeline missing 'steps'".to_owned()))?;
        let mut steps = Vec::with_capacity(raw_steps.len());
        for s in raw_steps {
            steps.push(ActionStep::from_json_value(s)?);
        }
        Ok(Self {
            id,
            name,
            description,
            steps,
        })
    }

    /// Saves this pipeline atomically to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] on serialization or write failure.
    pub fn save_json(&self, path: &Path) -> Result<()> {
        let json = self.to_json()?;
        write_bytes_atomically(path, json.as_bytes())
    }

    /// Loads a pipeline from `path`.
    ///
    /// # Errors
    ///
    /// Returns [`CustomizeToolError`] on read or parse failure.
    pub fn load_json(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
        Self::from_json(&text)
    }
}

/// Execution outcome for one PDF inside [`ActionRunReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFileOutcome {
    /// Original source PDF path.
    pub input_path: PathBuf,
    /// Written output PDF path, if processing succeeded.
    pub output_pdf: Option<PathBuf>,
    /// Any companion exported files (`.txt`, `.md`, `.html`).
    pub companion_outputs: Vec<PathBuf>,
    /// Number of steps completed for this file.
    pub steps_completed: usize,
    /// Failure message if a step failed on this file.
    pub error: Option<String>,
}

/// Aggregated summary returned by [`run_action_pipeline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRunReport {
    /// Pipeline name executed.
    pub pipeline_name: String,
    /// Per-file outcomes in input order.
    pub outcomes: Vec<ActionFileOutcome>,
}

impl ActionRunReport {
    /// Number of files processed with no error.
    #[must_use]
    pub fn succeeded_count(&self) -> usize {
        self.outcomes.iter().filter(|o| o.error.is_none()).count()
    }

    /// Number of files that encountered an error.
    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.outcomes.iter().filter(|o| o.error.is_some()).count()
    }
}

/// Executes `pipeline` over every PDF in `files`, writing processed outputs to `out_dir`.
///
/// Sequential Bates numbering steps automatically carry their counter forward from one file to
/// the next across the batch.
///
/// # Errors
///
/// Returns [`CustomizeToolError::InvalidInput`] if `files` or `pipeline.steps` is empty, or
/// [`CustomizeToolError::Io`] if `out_dir` cannot be created.
pub fn run_action_pipeline(
    files: &[PathBuf],
    out_dir: &Path,
    pipeline: &ActionPipeline,
) -> Result<ActionRunReport> {
    if files.is_empty() {
        return Err(CustomizeToolError::InvalidInput(
            "no input PDF files selected for Action Wizard".to_owned(),
        ));
    }
    if pipeline.steps.is_empty() {
        return Err(CustomizeToolError::InvalidInput(
            "action pipeline must contain at least one step".to_owned(),
        ));
    }
    fs::create_dir_all(out_dir).map_err(|e| CustomizeToolError::Io(e.to_string()))?;

    let mut bates_counters: BTreeMap<usize, u64> = BTreeMap::new();
    let mut outcomes = Vec::with_capacity(files.len());

    for (file_idx, input_path) in files.iter().enumerate() {
        let stem = input_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("document");
        let base_name = if files.len() > 1 {
            format!("{stem}_{:03}", file_idx + 1)
        } else {
            format!("{stem}_action")
        };
        let out_pdf_path = out_dir.join(format!("{base_name}.pdf"));
        let mut companion_outputs = Vec::new();
        let mut steps_completed = 0usize;

        let initial_bytes = match fs::read(input_path) {
            Ok(b) => b,
            Err(err) => {
                outcomes.push(ActionFileOutcome {
                    input_path: input_path.clone(),
                    output_pdf: None,
                    companion_outputs,
                    steps_completed: 0,
                    error: Some(format!("failed to read source PDF: {err}")),
                });
                continue;
            }
        };

        let mut current_bytes = initial_bytes;
        let mut file_error: Option<String> = None;

        for (step_idx, step) in pipeline.steps.iter().enumerate() {
            let step_res: Result<()> = match step {
                ActionStep::AddHeaderFooter {
                    top_center,
                    bottom_center,
                } => {
                    let spec = HeaderFooterSpec {
                        top_center: top_center.clone(),
                        bottom_center: bottom_center.clone(),
                        ..HeaderFooterSpec::default()
                    };
                    let ctx = TemplateContext {
                        filename: input_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(stem)
                            .to_owned(),
                        title: stem.to_owned(),
                        ..TemplateContext::default()
                    };
                    apply_headers_footers(&current_bytes, &spec, &ctx)
                        .map(|b| current_bytes = b)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                }
                ActionStep::AddWatermark {
                    text,
                    opacity,
                    angle_deg,
                } => {
                    let spec = WatermarkSpec {
                        content: WatermarkContent::Text {
                            text: text.clone(),
                            font_size_pt: 44.0,
                            color_rgb: [0.65, 0.12, 0.12],
                        },
                        opacity: opacity.clamp(0.05, 1.0),
                        angle_deg: *angle_deg,
                        scale: 1.0,
                        layer: WatermarkLayer::Foreground,
                        scope: PageApplyScope::All,
                    };
                    let ctx = TemplateContext {
                        filename: stem.to_owned(),
                        ..TemplateContext::default()
                    };
                    apply_watermark(&current_bytes, &spec, &ctx)
                        .map(|b| current_bytes = b)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                }
                ActionStep::AddBates {
                    prefix,
                    start_number,
                    digits,
                } => {
                    let next_num = *bates_counters.entry(step_idx).or_insert(*start_number);
                    let cfg = BatesConfig {
                        prefix: prefix.clone(),
                        start_number: next_num,
                        digits: (*digits).clamp(1, 12),
                        ..BatesConfig::default()
                    };
                    match apply_bates_to_pdf(&current_bytes, &cfg) {
                        Ok(out) => {
                            bates_counters.insert(step_idx, out.next_number);
                            current_bytes = out.bytes;
                            Ok(())
                        }
                        Err(e) => Err(CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        }),
                    }
                }
                ActionStep::ApplyBackgroundColor { rgb, opacity } => {
                    let spec = BackgroundSpec {
                        content: BackgroundContent::SolidColor(*rgb),
                        opacity: opacity.clamp(0.05, 1.0),
                        scale: 1.0,
                        scope: PageApplyScope::All,
                    };
                    apply_background(&current_bytes, &spec)
                        .map(|b| current_bytes = b)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                }
                ActionStep::OptimizePdf { profile } => {
                    let settings = CompressionSettings::from(*profile);
                    compress_pdf(&current_bytes, settings)
                        .map(|res| current_bytes = res.bytes)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                }
                ActionStep::EncryptPdf {
                    user_password,
                    owner_password,
                } => {
                    if user_password.is_empty() && owner_password.is_empty() {
                        Err(CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason:
                                "at least one of user_password or owner_password must be non-empty"
                                    .to_owned(),
                        })
                    } else {
                        let resolved_owner = if owner_password.is_empty() {
                            generate_random_owner_password().map_err(|reason| {
                                CustomizeToolError::PipelineStep {
                                    step: step.label().to_owned(),
                                    reason,
                                }
                            })
                        } else {
                            Ok(owner_password.clone())
                        };
                        resolved_owner.and_then(|resolved_owner| {
                            let policy = SecurityPolicy {
                                algorithm: EncryptionAlgorithm::Aes256,
                                user_password: user_password.clone(),
                                owner_password: resolved_owner,
                                permissions: PdfPermissions::default(),
                                encrypt_metadata: MetadataEncryption::Encrypted,
                            };
                            encrypt_pdf(&current_bytes, &policy)
                                .map(|b| current_bytes = b)
                                .map_err(|e| CustomizeToolError::PipelineStep {
                                    step: step.label().to_owned(),
                                    reason: e.to_string(),
                                })
                        })
                    }
                }
                ActionStep::SanitizeHiddenInfo => {
                    sanitize_pdf(&current_bytes, SanitizeOptions::default())
                        .map(|b| current_bytes = b)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                }
                ActionStep::ConvertToPdfA2b | ActionStep::ConvertToPdfX4 => {
                    let std_kind = if matches!(step, ActionStep::ConvertToPdfA2b) {
                        PdfStandard::PdfA2b
                    } else {
                        PdfStandard::PdfX4
                    };
                    run_file_based_step(&current_bytes, out_dir, "std", |in_p, out_p| {
                        convert_to_standard(in_p, out_p, std_kind)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                    .map(|b| current_bytes = b)
                    .map_err(|reason| CustomizeToolError::PipelineStep {
                        step: step.label().to_owned(),
                        reason,
                    })
                }
                ActionStep::AutoDetectUrls => {
                    run_file_based_step(&current_bytes, out_dir, "urls", |in_p, out_p| {
                        auto_detect_url_links(in_p, out_p)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                    .map(|b| current_bytes = b)
                    .map_err(|reason| CustomizeToolError::PipelineStep {
                        step: step.label().to_owned(),
                        reason,
                    })
                }
                ActionStep::SetAccessibilityMeta {
                    title,
                    language,
                    autotag,
                } => {
                    let spec = AccessibilityFixSpec {
                        title: title.clone().or_else(|| Some(stem.to_owned())),
                        language: language.clone(),
                        autotag_pages: *autotag,
                        set_tab_order_structure: *autotag,
                        ..AccessibilityFixSpec::default()
                    };
                    run_file_based_step(&current_bytes, out_dir, "a11y", |in_p, out_p| {
                        apply_accessibility_fixes(in_p, out_p, &spec)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                    .map(|b| current_bytes = b)
                    .map_err(|reason| CustomizeToolError::PipelineStep {
                        step: step.label().to_owned(),
                        reason,
                    })
                }
                ActionStep::ExportPlainText => {
                    let txt_path = out_dir.join(format!("{base_name}.txt"));
                    pdf_bytes_to_plain_text(&current_bytes, &ExportPageRange::All)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                        .and_then(|txt| {
                            write_bytes_atomically(&txt_path, txt.as_bytes())?;
                            companion_outputs.push(txt_path);
                            Ok(())
                        })
                }
                ActionStep::ExportMarkdown => {
                    let md_path = out_dir.join(format!("{base_name}.md"));
                    pdf_to_markdown(&current_bytes, &DocumentExportOptions::default())
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                        .and_then(|md| {
                            write_bytes_atomically(&md_path, md.as_bytes())?;
                            companion_outputs.push(md_path);
                            Ok(())
                        })
                }
                ActionStep::ExportHtml => {
                    let html_path = out_dir.join(format!("{base_name}.html"));
                    pdf_bytes_to_html(&current_bytes, &ExportPageRange::All)
                        .map_err(|e| CustomizeToolError::PipelineStep {
                            step: step.label().to_owned(),
                            reason: e.to_string(),
                        })
                        .and_then(|html| {
                            write_bytes_atomically(&html_path, html.as_bytes())?;
                            companion_outputs.push(html_path);
                            Ok(())
                        })
                }
            };

            match step_res {
                Ok(()) => steps_completed += 1,
                Err(err) => {
                    file_error = Some(err.to_string());
                    break;
                }
            }
        }

        let output_pdf = if file_error.is_none() {
            match write_bytes_atomically(&out_pdf_path, &current_bytes) {
                Ok(()) => Some(out_pdf_path),
                Err(err) => {
                    file_error = Some(err.to_string());
                    None
                }
            }
        } else {
            None
        };

        outcomes.push(ActionFileOutcome {
            input_path: input_path.clone(),
            output_pdf,
            companion_outputs,
            steps_completed,
            error: file_error,
        });
    }

    Ok(ActionRunReport {
        pipeline_name: pipeline.name.clone(),
        outcomes,
    })
}

/// Alphabet used for generated CSPRNG owner permissions passwords.
const OWNER_PASSWORD_ALPHABET: &[u8; 62] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Length of generated CSPRNG owner permissions passwords.
const GENERATED_OWNER_PASSWORD_LEN: usize = 32;

fn generate_random_owner_password() -> std::result::Result<String, String> {
    // 248 is the largest multiple of 62 within u8, avoiding modulo bias.
    const LIMIT: u8 = (u8::MAX / 62) * 62;
    let mut out = String::with_capacity(GENERATED_OWNER_PASSWORD_LEN);
    let mut buf = [0u8; 64];
    while out.len() < GENERATED_OWNER_PASSWORD_LEN {
        getrandom::fill(&mut buf).map_err(|e| format!("OS CSPRNG failure: {e}"))?;
        for &byte in &buf {
            if byte < LIMIT {
                let idx = usize::from(byte % 62);
                out.push(char::from(OWNER_PASSWORD_ALPHABET[idx]));
                if out.len() == GENERATED_OWNER_PASSWORD_LEN {
                    break;
                }
            }
        }
    }
    Ok(out)
}

fn run_file_based_step<F>(
    bytes: &[u8],
    work_dir: &Path,
    tag: &str,
    op: F,
) -> std::result::Result<Vec<u8>, String>
where
    F: FnOnce(&Path, &Path) -> std::result::Result<(), String>,
{
    let pid = std::process::id();
    let in_tmp = work_dir.join(format!(".action_in_{tag}_{pid}.pdf"));
    let out_tmp = work_dir.join(format!(".action_out_{tag}_{pid}.pdf"));
    fs::write(&in_tmp, bytes).map_err(|e| e.to_string())?;
    let res = op(&in_tmp, &out_tmp).and_then(|()| fs::read(&out_tmp).map_err(|e| e.to_string()));
    let _ = fs::remove_file(&in_tmp);
    let _ = fs::remove_file(&out_tmp);
    res
}

// ===========================================================================
// Tool 33: Index (Portable Multi-PDF Full-Text Catalog Index)
// ===========================================================================

/// Metadata recorded for one indexed PDF inside a catalog index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedDocEntry {
    /// Full path to the indexed PDF file.
    pub file_path: PathBuf,
    /// Document title (or file stem if untitled).
    pub title: String,
    /// Total number of pages indexed.
    pub page_count: usize,
    /// Source file byte length at index time.
    pub size_bytes: u64,
    /// Total indexed word tokens across all pages.
    pub word_count: usize,
}

/// High-level summary of a built or loaded PDF catalog index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogIndexSummary {
    /// Path to the `.ecclesia-index.json` catalog file.
    pub index_path: PathBuf,
    /// Root folder scanned to build the index.
    pub root_folder: PathBuf,
    /// Total PDF files indexed.
    pub document_count: usize,
    /// Total pages indexed across all documents.
    pub total_pages: usize,
    /// Total unique normalized vocabulary terms in the inverted index.
    pub unique_terms: usize,
    /// Per-document metadata entries.
    pub documents: Vec<IndexedDocEntry>,
}

/// One matching page returned by [`search_pdf_catalog_index`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSearchHit {
    /// Path to the matching PDF file.
    pub file_path: PathBuf,
    /// Document title.
    pub title: String,
    /// Zero-based page index where the match occurs.
    pub page: usize,
    /// Number of occurrences of the query on that page.
    pub match_count: usize,
    /// Contextual excerpt surrounding the first match on that page.
    pub snippet: String,
}

#[derive(Debug, Clone)]
struct StoredCatalog {
    root_folder: PathBuf,
    documents: Vec<IndexedDocEntry>,
    /// Per-document per-page normalized plain text.
    page_texts: Vec<Vec<String>>,
    /// Lowercase token -> sorted `(doc_idx, page_idx)` posting list.
    postings: BTreeMap<String, Vec<(u32, u32)>>,
}

fn collect_pdf_files(folder: &Path, recursive: bool, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(folder).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
    let mut items: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|de| de.path())).collect();
    items.sort();
    for path in items {
        if path.is_dir() {
            if recursive {
                collect_pdf_files(&path, true, out)?;
            }
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn tokenize_lower(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            if cur.chars().count() >= 2 {
                tokens.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.chars().count() >= 2 {
        tokens.push(cur);
    }
    tokens
}

fn extract_page_plain_text(doc: &Document, page_index: usize) -> String {
    let Ok(page) = doc.load_page(page_index) else {
        return String::new();
    };
    let Ok(stext) = page.text(None) else {
        return String::new();
    };
    let Ok(raw) = stext.text() else {
        return String::new();
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Builds a portable full-text catalog index for all PDFs under `folder` and writes it to
/// `out_index` (Tool 33).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if `folder` cannot be read, contains no PDFs, or writing fails.
pub fn build_pdf_catalog_index(
    folder: &Path,
    recursive: bool,
    out_index: &Path,
) -> Result<CatalogIndexSummary> {
    if !folder.is_dir() {
        return Err(CustomizeToolError::InvalidInput(format!(
            "index folder does not exist: {}",
            folder.display()
        )));
    }
    let mut pdf_paths = Vec::new();
    collect_pdf_files(folder, recursive, &mut pdf_paths)?;
    if pdf_paths.is_empty() {
        return Err(CustomizeToolError::InvalidInput(format!(
            "no PDF files found in {}",
            folder.display()
        )));
    }

    let mut documents = Vec::new();
    let mut page_texts = Vec::new();
    let mut postings: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    let mut total_pages = 0usize;

    for pdf_path in &pdf_paths {
        let Ok(doc) = Document::open(pdf_path) else {
            continue;
        };
        let Ok(page_count) = doc.page_count() else {
            continue;
        };
        let doc_idx = u32::try_from(documents.len()).unwrap_or(u32::MAX);
        let size_bytes = fs::metadata(pdf_path).map(|m| m.len()).unwrap_or(0);
        let title = doc
            .pdf_document_properties()
            .ok()
            .flatten()
            .and_then(|props| {
                props
                    .info
                    .into_iter()
                    .find(|(k, v)| k.eq_ignore_ascii_case("Title") && !v.trim().is_empty())
                    .map(|(_, v)| v)
            })
            .unwrap_or_else(|| {
                pdf_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Untitled")
                    .to_owned()
            });

        let mut pages_for_doc = Vec::with_capacity(page_count);
        let mut doc_word_count = 0usize;

        for page_idx in 0..page_count {
            let text = extract_page_plain_text(&doc, page_idx);
            let tokens = tokenize_lower(&text);
            doc_word_count += tokens.len();
            let unique_page_tokens: BTreeSet<String> = tokens.into_iter().collect();
            let p_u32 = u32::try_from(page_idx).unwrap_or(u32::MAX);
            for tok in unique_page_tokens {
                postings.entry(tok).or_default().push((doc_idx, p_u32));
            }
            pages_for_doc.push(text);
        }

        total_pages += page_count;
        documents.push(IndexedDocEntry {
            file_path: pdf_path.clone(),
            title,
            page_count,
            size_bytes,
            word_count: doc_word_count,
        });
        page_texts.push(pages_for_doc);
    }

    if documents.is_empty() {
        return Err(CustomizeToolError::Document(
            "none of the discovered PDFs could be opened for indexing".to_owned(),
        ));
    }

    let catalog = StoredCatalog {
        root_folder: folder.to_path_buf(),
        documents,
        page_texts,
        postings,
    };
    save_stored_catalog(&catalog, out_index)?;

    Ok(CatalogIndexSummary {
        index_path: out_index.to_path_buf(),
        root_folder: catalog.root_folder,
        document_count: catalog.documents.len(),
        total_pages,
        unique_terms: catalog.postings.len(),
        documents: catalog.documents,
    })
}

fn save_stored_catalog(catalog: &StoredCatalog, out_index: &Path) -> Result<()> {
    let mut root = Map::new();
    root.insert("version".into(), Value::from(1u32));
    root.insert(
        "root_folder".into(),
        Value::String(catalog.root_folder.to_string_lossy().into_owned()),
    );

    let mut docs_arr = Vec::with_capacity(catalog.documents.len());
    for (idx, doc) in catalog.documents.iter().enumerate() {
        let mut d = Map::new();
        d.insert(
            "file_path".into(),
            Value::String(doc.file_path.to_string_lossy().into_owned()),
        );
        d.insert("title".into(), Value::String(doc.title.clone()));
        d.insert("page_count".into(), Value::from(doc.page_count));
        d.insert("size_bytes".into(), Value::from(doc.size_bytes));
        d.insert("word_count".into(), Value::from(doc.word_count));
        let pages = catalog
            .page_texts
            .get(idx)
            .map(|p| p.iter().map(|s| Value::String(s.clone())).collect())
            .unwrap_or_default();
        d.insert("pages".into(), Value::Array(pages));
        docs_arr.push(Value::Object(d));
    }
    root.insert("documents".into(), Value::Array(docs_arr));

    let mut post_obj = Map::new();
    for (term, list) in &catalog.postings {
        let arr = list
            .iter()
            .map(|&(d, p)| Value::Array(vec![Value::from(d), Value::from(p)]))
            .collect();
        post_obj.insert(term.clone(), Value::Array(arr));
    }
    root.insert("postings".into(), Value::Object(post_obj));

    let bytes = serde_json::to_vec(&Value::Object(root))
        .map_err(|e| CustomizeToolError::Json(e.to_string()))?;
    write_bytes_atomically(out_index, &bytes)
}

fn load_stored_catalog(index_path: &Path) -> Result<StoredCatalog> {
    let raw = fs::read_to_string(index_path).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| CustomizeToolError::Json(e.to_string()))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| CustomizeToolError::Json("index file must be a JSON object".to_owned()))?;
    let root_folder = PathBuf::from(
        obj.get("root_folder")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let raw_docs = obj
        .get("documents")
        .and_then(Value::as_array)
        .ok_or_else(|| CustomizeToolError::Json("index missing 'documents' array".to_owned()))?;

    let mut documents = Vec::with_capacity(raw_docs.len());
    let mut page_texts = Vec::with_capacity(raw_docs.len());
    for item in raw_docs {
        let d = item
            .as_object()
            .ok_or_else(|| CustomizeToolError::Json("document entry must be object".to_owned()))?;
        let file_path = PathBuf::from(
            d.get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let title = d
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled")
            .to_owned();
        let page_count = d.get("page_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        let size_bytes = d.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
        let word_count = d.get("word_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        let pages: Vec<String> = d
            .get("pages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|v| v.as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        documents.push(IndexedDocEntry {
            file_path,
            title,
            page_count,
            size_bytes,
            word_count,
        });
        page_texts.push(pages);
    }

    let mut postings = BTreeMap::new();
    if let Some(p_map) = obj.get("postings").and_then(Value::as_object) {
        for (term, list_val) in p_map {
            let mut pairs = Vec::new();
            if let Some(arr) = list_val.as_array() {
                for pair in arr {
                    if let Some(p_arr) = pair.as_array()
                        && p_arr.len() >= 2
                        && let (Some(d), Some(p)) = (p_arr[0].as_u64(), p_arr[1].as_u64())
                    {
                        pairs.push((d as u32, p as u32));
                    }
                }
            }
            postings.insert(term.clone(), pairs);
        }
    }

    Ok(StoredCatalog {
        root_folder,
        documents,
        page_texts,
        postings,
    })
}

/// Reads metadata and statistics from an existing `.ecclesia-index.json` catalog file (Tool 33).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if reading or parsing fails.
pub fn inspect_pdf_catalog_index(index_path: &Path) -> Result<CatalogIndexSummary> {
    let catalog = load_stored_catalog(index_path)?;
    let total_pages = catalog.documents.iter().map(|d| d.page_count).sum();
    Ok(CatalogIndexSummary {
        index_path: index_path.to_path_buf(),
        root_folder: catalog.root_folder,
        document_count: catalog.documents.len(),
        total_pages,
        unique_terms: catalog.postings.len(),
        documents: catalog.documents,
    })
}

fn is_word_boundary(text: &str, byte_idx: usize) -> bool {
    let before_alnum = text[..byte_idx]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric);
    let after_alnum = text[byte_idx..]
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric);
    !(before_alnum && after_alnum)
}

fn build_snippet(text: &str, match_byte_start: usize, match_byte_len: usize) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let start_char_idx = chars
        .iter()
        .position(|&(b, _)| b >= match_byte_start)
        .unwrap_or(0);
    let end_char_idx = chars
        .iter()
        .position(|&(b, _)| b >= match_byte_start + match_byte_len)
        .unwrap_or(chars.len());
    let ctx_start = start_char_idx.saturating_sub(45);
    let ctx_end = (end_char_idx + 65).min(chars.len());
    let byte_lo = chars.get(ctx_start).map_or(0, |&(b, _)| b);
    let byte_hi = chars.get(ctx_end).map_or(text.len(), |&(b, _)| b);
    let mut snippet = String::new();
    if ctx_start > 0 {
        snippet.push_str("...");
    }
    snippet.push_str(text[byte_lo..byte_hi].trim());
    if ctx_end < chars.len() {
        snippet.push_str("...");
    }
    snippet
}

/// Searches a built `.ecclesia-index.json` catalog using its inverted index and returns matching
/// pages with contextual excerpts (Tool 33).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if `query` is blank or the index cannot be loaded.
pub fn search_pdf_catalog_index(
    index_path: &Path,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Result<Vec<CatalogSearchHit>> {
    let needle = query.trim();
    if needle.is_empty() {
        return Err(CustomizeToolError::InvalidInput(
            "search query cannot be empty".to_owned(),
        ));
    }
    let catalog = load_stored_catalog(index_path)?;
    let query_tokens = tokenize_lower(needle);

    // Narrow candidate (doc_idx, page_idx) pairs via inverted index intersection when tokens exist.
    let candidates: Vec<(usize, usize)> = if !query_tokens.is_empty() {
        let mut iter = query_tokens.iter();
        let Some(first_tok) = iter.next() else {
            return Ok(Vec::new());
        };
        let mut set: BTreeSet<(u32, u32)> = catalog
            .postings
            .get(first_tok)
            .map(|v| v.iter().copied().collect())
            .unwrap_or_default();
        for tok in iter {
            if set.is_empty() {
                break;
            }
            if let Some(list) = catalog.postings.get(tok) {
                let next_set: BTreeSet<(u32, u32)> = list.iter().copied().collect();
                set = set.intersection(&next_set).copied().collect();
            } else {
                set.clear();
            }
        }
        set.into_iter()
            .map(|(d, p)| (d as usize, p as usize))
            .collect()
    } else {
        let mut all = Vec::new();
        for (d, pages) in catalog.page_texts.iter().enumerate() {
            for p in 0..pages.len() {
                all.push((d, p));
            }
        }
        all
    };

    let needle_cmp = if case_sensitive {
        needle.to_owned()
    } else {
        needle.to_lowercase()
    };

    let mut hits = Vec::new();
    for (doc_idx, page_idx) in candidates {
        let Some(doc) = catalog.documents.get(doc_idx) else {
            continue;
        };
        let Some(page_text) = catalog
            .page_texts
            .get(doc_idx)
            .and_then(|pages| pages.get(page_idx))
        else {
            continue;
        };

        let hay = if case_sensitive {
            page_text.clone()
        } else {
            page_text.to_lowercase()
        };

        let mut match_count = 0usize;
        let mut first_match_byte = None;
        let mut search_from = 0usize;
        while let Some(rel) = hay[search_from..].find(&needle_cmp) {
            let start = search_from + rel;
            let end = start + needle_cmp.len();
            let valid =
                !whole_word || (is_word_boundary(&hay, start) && is_word_boundary(&hay, end));
            if valid {
                match_count += 1;
                if first_match_byte.is_none() {
                    first_match_byte = Some(start);
                }
            }
            search_from = end.max(start + 1);
        }

        if let Some(first_byte) = first_match_byte {
            // Map byte offset safely onto original page_text (fallback to hay if case folding shifted lengths).
            let snippet = if page_text.len() == hay.len() && page_text.is_char_boundary(first_byte)
            {
                build_snippet(
                    page_text,
                    first_byte,
                    needle_cmp.len().min(page_text.len() - first_byte),
                )
            } else {
                build_snippet(&hay, first_byte, needle_cmp.len())
            };
            hits.push(CatalogSearchHit {
                file_path: doc.file_path.clone(),
                title: doc.title.clone(),
                page: page_idx,
                match_count,
                snippet,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.match_count
            .cmp(&a.match_count)
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then_with(|| a.page.cmp(&b.page))
    });
    Ok(hits)
}

// ===========================================================================
// Tool 34: JavaScript (Document Scripts, Triggers, Validator & Stripper)
// ===========================================================================

/// Document-level PDF lifecycle event trigger mapped to ISO 32000 Catalog keys (Tool 34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DocumentJsTrigger {
    /// Catalog `/OpenAction` fired when the document opens.
    Open,
    /// Catalog `/AA /WC` fired just before closing the document.
    WillClose,
    /// Catalog `/AA /WS` fired just before saving the document.
    WillSave,
    /// Catalog `/AA /DS` fired just after saving the document.
    DidSave,
    /// Catalog `/AA /WP` fired just before printing the document.
    WillPrint,
    /// Catalog `/AA /DP` fired just after printing the document.
    DidPrint,
}

impl DocumentJsTrigger {
    /// All six document lifecycle triggers in standard PDF Document Actions order.
    pub const ALL: [Self; 6] = [
        Self::Open,
        Self::WillClose,
        Self::WillSave,
        Self::DidSave,
        Self::WillPrint,
        Self::DidPrint,
    ];

    /// Human-readable trigger label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Document Open (/OpenAction)",
            Self::WillClose => "Document Will Close (/AA /WC)",
            Self::WillSave => "Document Will Save (/AA /WS)",
            Self::DidSave => "Document Did Save (/AA /DS)",
            Self::WillPrint => "Document Will Print (/AA /WP)",
            Self::DidPrint => "Document Did Print (/AA /DP)",
        }
    }

    /// PDF `/AA` dictionary key for triggers stored inside Catalog `/AA` (`None` for `/OpenAction`).
    #[must_use]
    pub const fn aa_key(self) -> Option<&'static str> {
        match self {
            Self::Open => None,
            Self::WillClose => Some("WC"),
            Self::WillSave => Some("WS"),
            Self::DidSave => Some("DS"),
            Self::WillPrint => Some("WP"),
            Self::DidPrint => Some("DP"),
        }
    }
}

/// One document-level or trigger JavaScript entry discovered inside a PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentJsEntry {
    /// Script name (for `/Names /JavaScript`) or trigger name.
    pub name: String,
    /// Trigger lifecycle hook, or `None` for named scripts in `/Names /JavaScript`.
    pub trigger: Option<DocumentJsTrigger>,
    /// Extracted JavaScript source code.
    pub script: String,
    /// Byte length of the script source.
    pub byte_len: usize,
}

/// Severity level for static JavaScript validation issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum JsIssueSeverity {
    /// Syntax error (unclosed string, comment, or unbalanced delimiter).
    Error,
    /// Security or compatibility advisory (e.g. `eval`, external URL launch).
    Warning,
}

/// One diagnostic finding produced by [`validate_pdf_js_snippet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsValidationIssue {
    /// Error vs warning severity.
    pub severity: JsIssueSeverity,
    /// 1-based line number where the issue was detected.
    pub line: usize,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// Validation report returned by [`validate_pdf_js_snippet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsValidationReport {
    /// Whether zero syntax errors were detected.
    pub syntax_ok: bool,
    /// Total lines in the script.
    pub line_count: usize,
    /// Ordered list of syntax errors and security warnings.
    pub issues: Vec<JsValidationIssue>,
}

/// Performs static lexical balance and PDF security validation on a PDF JavaScript snippet.
#[must_use]
pub fn validate_pdf_js_snippet(script: &str) -> JsValidationReport {
    let mut issues = Vec::new();
    let line_count = script.lines().count().max(usize::from(!script.is_empty()));
    if script.trim().is_empty() {
        issues.push(JsValidationIssue {
            severity: JsIssueSeverity::Error,
            line: 1,
            message: "Script is empty.".to_owned(),
        });
        return JsValidationReport {
            syntax_ok: false,
            line_count: 0,
            issues,
        };
    }

    let chars: Vec<char> = script.chars().collect();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut stack: Vec<(char, usize)> = Vec::new();

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        // Single-line comment
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            let start_line = line;
            i += 2;
            let mut closed = false;
            while i + 1 < chars.len() {
                if chars[i] == '\n' {
                    line += 1;
                }
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                issues.push(JsValidationIssue {
                    severity: JsIssueSeverity::Error,
                    line: start_line,
                    message: "Unterminated block comment /* ... */.".to_owned(),
                });
                break;
            }
            continue;
        }
        // String or template literal
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            let start_line = line;
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '\n' {
                    line += 1;
                    if quote != '`' {
                        break;
                    }
                }
                if c == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                issues.push(JsValidationIssue {
                    severity: JsIssueSeverity::Error,
                    line: start_line,
                    message: format!("Unterminated string literal starting with {quote}."),
                });
            }
            continue;
        }

        match ch {
            '(' | '{' | '[' => stack.push((ch, line)),
            ')' | '}' | ']' => {
                let expected = match ch {
                    ')' => '(',
                    '}' => '{',
                    _ => '[',
                };
                match stack.pop() {
                    Some((open, _)) if open == expected => {}
                    Some((open, open_line)) => {
                        issues.push(JsValidationIssue {
                            severity: JsIssueSeverity::Error,
                            line,
                            message: format!(
                                "Mismatched closing '{ch}' (expected closing for '{open}' opened on line {open_line})."
                            ),
                        });
                    }
                    None => {
                        issues.push(JsValidationIssue {
                            severity: JsIssueSeverity::Error,
                            line,
                            message: format!("Unexpected closing '{ch}' with no matching opener."),
                        });
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    for (open, open_line) in stack {
        issues.push(JsValidationIssue {
            severity: JsIssueSeverity::Error,
            line: open_line,
            message: format!("Unclosed '{open}' opened on line {open_line}."),
        });
    }

    // PDF JavaScript security pattern warnings
    let security_checks: [(&str, &str); 5] = [
        (
            "eval(",
            "Uses eval(); dynamic code evaluation is blocked in hardened PDF viewers.",
        ),
        (
            "app.launchURL",
            "Calls app.launchURL(); triggers external browser navigation prompts.",
        ),
        (
            "submitForm",
            "Calls submitForm(); transmits form data to an external endpoint.",
        ),
        (
            "exportDataObject",
            "Calls exportDataObject(); attempts to write embedded files to disk.",
        ),
        (
            "util.printf",
            "Uses util.printf(); verify format strings to avoid legacy viewer quirks.",
        ),
    ];
    for (line_idx, text_line) in script.lines().enumerate() {
        for (pat, msg) in security_checks {
            if text_line.contains(pat) {
                issues.push(JsValidationIssue {
                    severity: JsIssueSeverity::Warning,
                    line: line_idx + 1,
                    message: msg.to_owned(),
                });
            }
        }
    }

    let syntax_ok = issues
        .iter()
        .all(|iss| iss.severity != JsIssueSeverity::Error);
    JsValidationReport {
        syntax_ok,
        line_count,
        issues,
    }
}

fn decode_js_val(store: &PdfStore, val: &PdfVal) -> Option<String> {
    let resolved = store.resolve(val)?;
    if let Some(text) = resolved.as_text() {
        return Some(text);
    }
    if let PdfVal::Stream { dict, data } = resolved {
        let is_flate = dict
            .get("Filter")
            .and_then(|f| store.resolve(f))
            .is_some_and(|f| match f {
                PdfVal::Name(n) => n == "FlateDecode",
                PdfVal::Array(arr) => arr.iter().any(|item| item.as_name() == Some("FlateDecode")),
                _ => false,
            });
        let raw_bytes = if is_flate {
            let mut dec = ZlibDecoder::new(data.as_slice());
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                out
            } else {
                data.clone()
            }
        } else {
            data.clone()
        };
        return PdfVal::Str(raw_bytes).as_text();
    }
    None
}

fn extract_js_action_script(store: &PdfStore, val: &PdfVal) -> Option<String> {
    let dict = store.resolve(val)?.as_dict()?;
    let is_js =
        dict.get("S").and_then(PdfVal::as_name) == Some("JavaScript") || dict.contains_key("JS");
    if !is_js {
        return None;
    }
    let js_val = dict.get("JS")?;
    decode_js_val(store, js_val)
}

fn collect_name_tree_js(
    store: &PdfStore,
    node: &PdfVal,
    depth: usize,
    out: &mut Vec<(String, String)>,
) {
    if depth > 12 {
        return;
    }
    let Some(dict) = store.resolve(node).and_then(PdfVal::as_dict) else {
        return;
    };
    if let Some(names) = dict
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_array)
    {
        let mut idx = 0usize;
        while idx + 1 < names.len() {
            if let Some(name) = store.resolve(&names[idx]).and_then(PdfVal::as_text)
                && let Some(script) = extract_js_action_script(store, &names[idx + 1])
            {
                out.push((name, script));
            }
            idx += 2;
        }
    }
    if let Some(kids) = dict
        .get("Kids")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_array)
    {
        for kid in kids {
            collect_name_tree_js(store, kid, depth + 1, out);
        }
    }
}

fn build_js_action_dict(script: &str) -> BTreeMap<String, PdfVal> {
    let mut act = BTreeMap::new();
    act.insert("Type".into(), PdfVal::Name("Action".into()));
    act.insert("S".into(), PdfVal::Name("JavaScript".into()));
    act.insert("JS".into(), PdfVal::Str(script.as_bytes().to_vec()));
    act
}

fn load_pdf_store(pdf_path: &Path) -> Result<PdfStore> {
    let bytes = fs::read(pdf_path).map_err(|e| CustomizeToolError::Io(e.to_string()))?;
    PdfStore::parse(&bytes).map_err(CustomizeToolError::Pdf)
}

fn write_named_js_tree(store: &mut PdfStore, scripts: &[(String, String)]) -> Result<()> {
    let mut catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;

    let mut names_dict = catalog
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        .cloned()
        .unwrap_or_default();

    if scripts.is_empty() {
        names_dict.remove("JavaScript");
        if names_dict.is_empty() {
            catalog.remove("Names");
        } else {
            let names_id = store.alloc_id();
            store.set(names_id, PdfVal::Dict(names_dict));
            catalog.insert("Names".into(), PdfVal::Ref(names_id, 0));
        }
    } else {
        let mut sorted = scripts.to_vec();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));

        let mut pairs = Vec::with_capacity(sorted.len() * 2);
        for (name, code) in sorted {
            let act_id = store.alloc_id();
            store.set(act_id, PdfVal::Dict(build_js_action_dict(&code)));
            pairs.push(PdfVal::Str(name.into_bytes()));
            pairs.push(PdfVal::Ref(act_id, 0));
        }
        let mut js_tree = BTreeMap::new();
        js_tree.insert("Names".into(), PdfVal::Array(pairs));
        let js_tree_id = store.alloc_id();
        store.set(js_tree_id, PdfVal::Dict(js_tree));

        names_dict.insert("JavaScript".into(), PdfVal::Ref(js_tree_id, 0));
        let names_id = store.alloc_id();
        store.set(names_id, PdfVal::Dict(names_dict));
        catalog.insert("Names".into(), PdfVal::Ref(names_id, 0));
    }

    store.set(store.root_id, PdfVal::Dict(catalog));
    Ok(())
}

/// Lists all document-level JavaScript entries (`/Names /JavaScript`) and document trigger
/// JavaScript actions (`/OpenAction`, `/AA`) in `pdf_path` (Tool 34).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if reading or parsing the PDF fails.
pub fn list_document_scripts(pdf_path: &Path) -> Result<Vec<DocumentJsEntry>> {
    let store = load_pdf_store(pdf_path)?;
    let catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;

    let mut entries = Vec::new();

    // 1. Named Document JavaScripts (/Names /JavaScript)
    if let Some(names_dict) = catalog
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        && let Some(js_node) = names_dict.get("JavaScript")
    {
        let mut named = Vec::new();
        collect_name_tree_js(&store, js_node, 0, &mut named);
        for (name, script) in named {
            let byte_len = script.len();
            entries.push(DocumentJsEntry {
                name,
                trigger: None,
                script,
                byte_len,
            });
        }
    }

    // 2. Document OpenAction (/OpenAction)
    if let Some(open_val) = catalog.get("OpenAction")
        && let Some(script) = extract_js_action_script(&store, open_val)
    {
        let byte_len = script.len();
        entries.push(DocumentJsEntry {
            name: DocumentJsTrigger::Open.label().to_owned(),
            trigger: Some(DocumentJsTrigger::Open),
            script,
            byte_len,
        });
    }

    // 3. Document Additional Actions (/AA << /WC /WS /DS /WP /DP >>)
    if let Some(aa_dict) = catalog
        .get("AA")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
    {
        for trigger in DocumentJsTrigger::ALL {
            if let Some(key) = trigger.aa_key()
                && let Some(act_val) = aa_dict.get(key)
                && let Some(script) = extract_js_action_script(&store, act_val)
            {
                let byte_len = script.len();
                entries.push(DocumentJsEntry {
                    name: trigger.label().to_owned(),
                    trigger: Some(trigger),
                    script,
                    byte_len,
                });
            }
        }
    }

    Ok(entries)
}

/// Adds or replaces a named document-level JavaScript entry under `/Names /JavaScript` and writes
/// the updated PDF atomically to `out_path`, returning the total named script count (Tool 34).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if `name` is empty, `script` is empty, or PDF I/O fails.
pub fn upsert_document_script(
    pdf_path: &Path,
    out_path: &Path,
    name: &str,
    script: &str,
) -> Result<usize> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err(CustomizeToolError::InvalidInput(
            "script name cannot be empty".to_owned(),
        ));
    }
    if script.trim().is_empty() {
        return Err(CustomizeToolError::InvalidInput(
            "script body cannot be empty".to_owned(),
        ));
    }

    let mut store = load_pdf_store(pdf_path)?;
    let catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;
    let mut existing = Vec::new();
    if let Some(names_dict) = catalog
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        && let Some(js_node) = names_dict.get("JavaScript")
    {
        collect_name_tree_js(&store, js_node, 0, &mut existing);
    }

    if let Some(slot) = existing.iter_mut().find(|(n, _)| n == clean_name) {
        slot.1 = script.to_owned();
    } else {
        existing.push((clean_name.to_owned(), script.to_owned()));
    }
    let total = existing.len();
    write_named_js_tree(&mut store, &existing)?;
    write_bytes_atomically(out_path, &store.save_clean())?;
    Ok(total)
}

/// Deletes a named document-level JavaScript entry from `/Names /JavaScript`, returning `true` if
/// an entry with that name was removed (Tool 34).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if reading, parsing, or writing fails.
pub fn delete_document_script(pdf_path: &Path, out_path: &Path, name: &str) -> Result<bool> {
    let target = name.trim();
    let mut store = load_pdf_store(pdf_path)?;
    let catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;
    let mut existing = Vec::new();
    if let Some(names_dict) = catalog
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        && let Some(js_node) = names_dict.get("JavaScript")
    {
        collect_name_tree_js(&store, js_node, 0, &mut existing);
    }
    let before = existing.len();
    existing.retain(|(n, _)| n != target);
    let removed = existing.len() != before;
    write_named_js_tree(&mut store, &existing)?;
    write_bytes_atomically(out_path, &store.save_clean())?;
    Ok(removed)
}

/// Attaches or clears a document lifecycle JavaScript trigger (`/OpenAction` or `/AA /WC|/WS|/DS|/WP|/DP`)
/// and writes the updated PDF to `out_path` (Tool 34).
///
/// Passing `None` or whitespace-only text removes the trigger cleanly.
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if PDF parsing or writing fails.
pub fn set_document_trigger_action(
    pdf_path: &Path,
    out_path: &Path,
    trigger: DocumentJsTrigger,
    script: Option<&str>,
) -> Result<()> {
    let mut store = load_pdf_store(pdf_path)?;
    let mut catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;
    let clean_script = script.map(str::trim).filter(|s| !s.is_empty());

    match trigger.aa_key() {
        None => {
            // /OpenAction
            if let Some(code) = clean_script {
                let act_id = store.alloc_id();
                store.set(act_id, PdfVal::Dict(build_js_action_dict(code)));
                catalog.insert("OpenAction".into(), PdfVal::Ref(act_id, 0));
            } else {
                catalog.remove("OpenAction");
            }
        }
        Some(aa_key) => {
            let mut aa_dict = catalog
                .get("AA")
                .and_then(|v| store.resolve(v))
                .and_then(PdfVal::as_dict)
                .cloned()
                .unwrap_or_default();
            if let Some(code) = clean_script {
                let act_id = store.alloc_id();
                store.set(act_id, PdfVal::Dict(build_js_action_dict(code)));
                aa_dict.insert(aa_key.to_owned(), PdfVal::Ref(act_id, 0));
            } else {
                aa_dict.remove(aa_key);
            }
            if aa_dict.is_empty() {
                catalog.remove("AA");
            } else {
                let aa_id = store.alloc_id();
                store.set(aa_id, PdfVal::Dict(aa_dict));
                catalog.insert("AA".into(), PdfVal::Ref(aa_id, 0));
            }
        }
    }

    store.set(store.root_id, PdfVal::Dict(catalog));
    write_bytes_atomically(out_path, &store.save_clean())
}

/// Strips all document-level JavaScript entries (`/Names /JavaScript`), JS `/OpenAction`, JS
/// Catalog `/AA` hooks, and JS page/annotation actions, returning the count removed (Tool 34).
///
/// # Errors
///
/// Returns [`CustomizeToolError`] if reading, parsing, or writing fails.
pub fn strip_all_document_scripts(pdf_path: &Path, out_path: &Path) -> Result<usize> {
    let mut store = load_pdf_store(pdf_path)?;
    let mut catalog = store
        .get_dict(store.root_id)
        .ok_or_else(|| CustomizeToolError::Pdf("catalog missing".to_owned()))?;
    let mut removed = 0usize;

    // 1. /Names /JavaScript
    if let Some(names_dict) = catalog
        .get("Names")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        .cloned()
        && let Some(js_node) = names_dict.get("JavaScript")
    {
        let mut named = Vec::new();
        collect_name_tree_js(&store, js_node, 0, &mut named);
        removed += named.len().max(1);
        let mut updated_names = names_dict;
        updated_names.remove("JavaScript");
        if updated_names.is_empty() {
            catalog.remove("Names");
        } else {
            let names_id = store.alloc_id();
            store.set(names_id, PdfVal::Dict(updated_names));
            catalog.insert("Names".into(), PdfVal::Ref(names_id, 0));
        }
    }

    // 2. /OpenAction when JS
    if let Some(open_val) = catalog.get("OpenAction")
        && extract_js_action_script(&store, open_val).is_some()
    {
        catalog.remove("OpenAction");
        removed += 1;
    }

    // 3. Catalog /AA entries when JS
    if let Some(aa_dict) = catalog
        .get("AA")
        .and_then(|v| store.resolve(v))
        .and_then(PdfVal::as_dict)
        .cloned()
    {
        let mut kept_aa = BTreeMap::new();
        for (k, v) in aa_dict {
            if extract_js_action_script(&store, &v).is_some() {
                removed += 1;
            } else {
                kept_aa.insert(k, v);
            }
        }
        if kept_aa.is_empty() {
            catalog.remove("AA");
        } else {
            let aa_id = store.alloc_id();
            store.set(aa_id, PdfVal::Dict(kept_aa));
            catalog.insert("AA".into(), PdfVal::Ref(aa_id, 0));
        }
    }

    store.set(store.root_id, PdfVal::Dict(catalog));

    // 4. Strip JS actions on page /AA or annotation /A and /AA dictionaries.
    let all_ids: Vec<u32> = store.objects.keys().copied().collect();
    for id in all_ids {
        let Some(mut dict) = store.get_dict(id) else {
            continue;
        };
        let mut changed = false;
        if let Some(a_val) = dict.get("A")
            && extract_js_action_script(&store, a_val).is_some()
        {
            dict.remove("A");
            removed += 1;
            changed = true;
        }
        if let Some(aa_dict) = dict
            .get("AA")
            .and_then(|v| store.resolve(v))
            .and_then(PdfVal::as_dict)
            .cloned()
        {
            let mut kept = BTreeMap::new();
            let mut aa_changed = false;
            for (k, v) in aa_dict {
                if extract_js_action_script(&store, &v).is_some() {
                    removed += 1;
                    aa_changed = true;
                } else {
                    kept.insert(k, v);
                }
            }
            if aa_changed {
                if kept.is_empty() {
                    dict.remove("AA");
                } else {
                    dict.insert("AA".into(), PdfVal::Dict(kept));
                }
                changed = true;
            }
        }
        if changed && let Some(PdfVal::Dict(_)) = store.get(id) {
            store.set(id, PdfVal::Dict(dict));
        }
    }

    write_bytes_atomically(out_path, &store.save_clean())?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "ecclesia_customize_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn corpus_pdf() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf")
    }

    #[test]
    fn tool_31_custom_tool_store_roundtrip_reorder_and_validation() {
        let dir = temp_dir("tool31");
        let store_path = dir.join("custom_tools.json");

        let mut store = CustomToolStore::default();
        let set = CustomToolSet::new(
            "My Daily Desk",
            "Quick editing and archiving",
            vec![5, 14, 5, 24, 32],
        )
        .expect("valid custom tool set");
        assert_eq!(set.tool_ids, vec![5, 14, 24, 32]);
        store.upsert(set).expect("upsert");
        assert!(store.move_tool("my-daily-desk", 24, -1));
        assert_eq!(store.sets[0].tool_ids, vec![5, 24, 14, 32]);

        store.save(&store_path).expect("save store");
        let reloaded = CustomToolStore::load(&store_path).expect("reload store");
        assert_eq!(reloaded, store);

        assert!(CustomToolSet::new("", "bad", vec![1]).is_err());
        assert!(CustomToolSet::new("OutOfRange", "bad", vec![35]).is_err());
        assert!(CustomToolSet::new("Empty", "bad", vec![]).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_32_action_wizard_batch_pipeline_advances_bates_and_exports() {
        let dir = temp_dir("tool32");
        let src = corpus_pdf();
        assert!(src.exists(), "missing corpus PDF at {}", src.display());

        let copy_a = dir.join("doc_a.pdf");
        let copy_b = dir.join("doc_b.pdf");
        fs::copy(&src, &copy_a).expect("copy a");
        fs::copy(&src, &copy_b).expect("copy b");

        let out_dir = dir.join("out");
        let pipeline = ActionPipeline {
            id: "test-batch".to_owned(),
            name: "Test Batch Pipeline".to_owned(),
            description: "Bates + Optimize + Plain Text".to_owned(),
            steps: vec![
                ActionStep::AddBates {
                    prefix: "EXH-".to_owned(),
                    start_number: 10,
                    digits: 4,
                },
                ActionStep::OptimizePdf {
                    profile: CompressionProfile::Ebook,
                },
                ActionStep::ExportPlainText,
            ],
        };

        let json = pipeline.to_json().expect("serialize pipeline");
        let parsed = ActionPipeline::from_json(&json).expect("deserialize pipeline");
        assert_eq!(parsed.steps.len(), 3);

        let report = run_action_pipeline(&[copy_a, copy_b], &out_dir, &pipeline)
            .expect("run action pipeline");
        assert_eq!(report.succeeded_count(), 2);
        assert_eq!(report.failed_count(), 0);
        for outcome in &report.outcomes {
            let pdf = outcome.output_pdf.as_ref().expect("output pdf exists");
            assert!(pdf.exists());
            assert_eq!(outcome.companion_outputs.len(), 1);
            assert!(outcome.companion_outputs[0].exists());
            let doc = Document::open(pdf).expect("MuPDF opens processed PDF");
            assert!(doc.page_count().expect("page count") >= 1);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_33_pdf_catalog_index_build_inspect_and_search() {
        let dir = temp_dir("tool33");
        let docs_dir = dir.join("pdfs");
        fs::create_dir_all(&docs_dir).expect("create docs dir");
        fs::copy(corpus_pdf(), docs_dir.join("zlib-manual.pdf")).expect("copy corpus");

        let index_path = dir.join("catalog.ecclesia-index.json");
        let summary = build_pdf_catalog_index(&docs_dir, true, &index_path).expect("build index");
        assert_eq!(summary.document_count, 1);
        assert!(summary.total_pages >= 1);
        assert!(summary.unique_terms > 20);

        let inspected = inspect_pdf_catalog_index(&index_path).expect("inspect index");
        assert_eq!(inspected.document_count, summary.document_count);
        assert_eq!(inspected.unique_terms, summary.unique_terms);

        let hits = search_pdf_catalog_index(&index_path, "zlib", false, true).expect("search");
        assert!(
            !hits.is_empty(),
            "expected matches for 'zlib' in zlib-manual.pdf"
        );
        assert!(hits[0].match_count >= 1);
        assert!(!hits[0].snippet.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_34_document_javascript_crud_triggers_validate_and_strip() {
        let dir = temp_dir("tool34");
        let src = corpus_pdf();
        let step1 = dir.join("with_js.pdf");
        let step2 = dir.join("with_trigger.pdf");
        let step3 = dir.join("deleted.pdf");
        let step4 = dir.join("stripped.pdf");

        let ok_report = validate_pdf_js_snippet("var x = (1 + 2);\napp.alert('Ready');");
        assert!(ok_report.syntax_ok);
        assert!(ok_report.issues.is_empty());

        let bad_report = validate_pdf_js_snippet("function broken() { eval('1+1'); ");
        assert!(!bad_report.syntax_ok);
        assert!(
            bad_report
                .issues
                .iter()
                .any(|i| i.severity == JsIssueSeverity::Error)
        );
        assert!(
            bad_report
                .issues
                .iter()
                .any(|i| i.severity == JsIssueSeverity::Warning)
        );

        let count = upsert_document_script(&src, &step1, "init_hook", "var loaded = true;")
            .expect("upsert script");
        assert_eq!(count, 1);

        set_document_trigger_action(
            &step1,
            &step2,
            DocumentJsTrigger::WillSave,
            Some("console.println('Saving...');"),
        )
        .expect("set WillSave trigger");

        let scripts = list_document_scripts(&step2).expect("list scripts");
        assert_eq!(scripts.len(), 2);
        assert!(
            scripts
                .iter()
                .any(|e| e.name == "init_hook" && e.trigger.is_none())
        );
        assert!(
            scripts
                .iter()
                .any(|e| e.trigger == Some(DocumentJsTrigger::WillSave))
        );

        let removed = delete_document_script(&step2, &step3, "init_hook").expect("delete named");
        assert!(removed);
        let remaining = list_document_scripts(&step3).expect("list after delete");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].trigger, Some(DocumentJsTrigger::WillSave));

        let stripped = strip_all_document_scripts(&step2, &step4).expect("strip all");
        assert!(stripped >= 2);
        let after_strip = list_document_scripts(&step4).expect("list after strip");
        assert!(after_strip.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_32_encrypt_step_rejects_empty_passwords_and_never_uses_hardcoded_owner() {
        let dir = temp_dir("tool32_enc");
        let src = corpus_pdf();
        assert!(src.exists(), "missing corpus PDF at {}", src.display());

        let parsed = ActionPipeline::from_json(
            r#"{"name":"Enc","steps":[{"kind":"encrypt_pdf","user_password":"open-only"}]}"#,
        )
        .expect("parse encrypt_pdf JSON");
        assert_eq!(
            parsed.steps,
            vec![ActionStep::EncryptPdf {
                user_password: "open-only".to_owned(),
                owner_password: String::new(),
            }]
        );

        let empty_pipeline = ActionPipeline {
            id: "empty-pw".to_owned(),
            name: "Empty Passwords".to_owned(),
            description: "Should fail cleanly".to_owned(),
            steps: vec![ActionStep::EncryptPdf {
                user_password: String::new(),
                owner_password: String::new(),
            }],
        };
        let empty_report = run_action_pipeline(
            std::slice::from_ref(&src),
            &dir.join("out_empty"),
            &empty_pipeline,
        )
        .expect("pipeline executes and records step failure");
        assert_eq!(empty_report.succeeded_count(), 0);
        assert_eq!(empty_report.failed_count(), 1);
        assert!(empty_report.outcomes[0].output_pdf.is_none());

        let user_only_pipeline = ActionPipeline {
            id: "user-only".to_owned(),
            name: "User Password Only".to_owned(),
            description: "Generates random AES-256 owner password".to_owned(),
            steps: vec![ActionStep::EncryptPdf {
                user_password: "reader-secret-42".to_owned(),
                owner_password: String::new(),
            }],
        };
        let report = run_action_pipeline(
            std::slice::from_ref(&src),
            &dir.join("out_user_only"),
            &user_only_pipeline,
        )
        .expect("run user-only encrypt pipeline");
        assert_eq!(report.succeeded_count(), 1);
        let out_pdf = report.outcomes[0]
            .output_pdf
            .as_ref()
            .expect("encrypted output exists");
        let bytes = fs::read(out_pdf).expect("read encrypted output");
        let desc = ecclesia_core::crypto::inspect_encryption(&bytes)
            .expect("inspect encryption")
            .expect("output must be encrypted");
        assert_eq!(desc.algorithm, EncryptionAlgorithm::Aes256);
        assert_eq!(desc.key_bits, 256);
        assert!(
            ecclesia_core::crypto::decrypt_pdf(&bytes, "reader-secret-42").is_ok(),
            "user password must unlock the PDF"
        );
        assert!(
            ecclesia_core::crypto::decrypt_pdf(&bytes, "ecclesia-owner").is_err(),
            "hardcoded ecclesia-owner fallback must never unlock the PDF"
        );
        assert!(
            ecclesia_core::crypto::decrypt_pdf(&bytes, "owner").is_err(),
            "hardcoded owner fallback must never unlock the PDF"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
