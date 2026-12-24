//! PDF compression profiles: MuPDF stream deflate, object deduplication, image downsampling, and
//! size comparison (plan O.8, D3, D4).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ecclesia_mupdf::{CompressFlags, compress_pdf_bytes};

use crate::page_ops::pdf_doc::{
    ParsedPdf, PdfDocError, PdfVal, read_file_bytes, rewrite_clean, serialize_val,
    write_file_atomically,
};

/// Result alias for compression operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

/// Predefined PDF optimization profile (plan O.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum CompressionProfile {
    /// Aggressive 72 DPI downsampling and maximum deflate for small screen/web sharing.
    Screen,
    /// Balanced 150 DPI downsampling and object deduplication for e-books.
    #[default]
    Ebook,
    /// High-resolution 300 DPI lossless compression for print workflows.
    Print,
}

/// Whether metadata streams (`/Info`, `/Metadata`) are stripped during compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum MetadataRetention {
    /// Keep metadata intact.
    #[default]
    Preserve,
    /// Strip `/Info` and XMP `/Metadata`.
    Strip,
}

/// Detailed compression parameters derived from a [`CompressionProfile`] or customized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressionSettings {
    /// Maximum pixel dimension / DPI threshold for uncompressed raster images.
    pub max_image_dim: u32,
    /// Zlib compression level (`1..=9`).
    pub deflate_level: u32,
    /// Whether identical streams and dictionaries are deduplicated.
    pub deduplicate_objects: DeduplicationMode,
    /// Whether metadata is preserved or stripped.
    pub metadata: MetadataRetention,
}

/// Whether identical indirect PDF objects are merged during compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DeduplicationMode {
    /// Deduplicate identical indirect objects and remap references.
    #[default]
    Enabled,
    /// Keep object identities separate.
    Disabled,
}

impl From<CompressionProfile> for CompressionSettings {
    fn from(profile: CompressionProfile) -> Self {
        match profile {
            CompressionProfile::Screen => Self {
                max_image_dim: 600,
                deflate_level: 9,
                deduplicate_objects: DeduplicationMode::Enabled,
                metadata: MetadataRetention::Strip,
            },
            CompressionProfile::Ebook => Self {
                max_image_dim: 1200,
                deflate_level: 6,
                deduplicate_objects: DeduplicationMode::Enabled,
                metadata: MetadataRetention::Preserve,
            },
            CompressionProfile::Print => Self {
                max_image_dim: 2400,
                deflate_level: 6,
                deduplicate_objects: DeduplicationMode::Enabled,
                metadata: MetadataRetention::Preserve,
            },
        }
    }
}

/// Size and optimization metrics returned alongside compressed PDF bytes (plan O.8).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompressionStats {
    /// Input PDF byte length.
    pub original_bytes: usize,
    /// Compressed PDF byte length.
    pub compressed_bytes: usize,
    /// Indirect object count before compression.
    pub objects_before: usize,
    /// Indirect object count after compression.
    pub objects_after: usize,
    /// Number of duplicate indirect objects merged.
    pub deduplicated_objects: usize,
    /// Number of uncompressed streams compressed with Flate.
    pub streams_deflated: usize,
    /// Number of oversized uncompressed images downsampled.
    pub images_downsampled: usize,
}

impl CompressionStats {
    /// Percentage reduction (`0.0..=100.0`, or negative if input was already tiny).
    #[must_use]
    pub fn savings_percent(&self) -> f64 {
        if self.original_bytes == 0 {
            return 0.0;
        }
        let saved = self.original_bytes as f64 - self.compressed_bytes as f64;
        (saved / self.original_bytes as f64) * 100.0
    }
}

/// Compressed PDF output and statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct CompressionResult {
    /// Resulting PDF bytes.
    pub bytes: Vec<u8>,
    /// Detailed before/after statistics.
    pub stats: CompressionStats,
}

/// Compresses `pdf_bytes` using `settings` (or `CompressionProfile::into()`) through MuPDF,
/// deduplicating identical objects, downsampling oversized raster images, deflating streams,
/// and rewriting cleanly with zero incremental history (plan O.8, D3, D4).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_bytes` is malformed.
pub fn compress_pdf(pdf_bytes: &[u8], settings: CompressionSettings) -> Result<CompressionResult> {
    let flags = CompressFlags {
        max_image_dim: settings.max_image_dim,
        deflate_level: settings.deflate_level.clamp(1, 9),
        deduplicate_objects: settings.deduplicate_objects == DeduplicationMode::Enabled,
        strip_metadata: settings.metadata == MetadataRetention::Strip,
        clean_streams: false,
        linearize: false,
    };
    let (bytes, stats) =
        compress_pdf_bytes(pdf_bytes, flags).map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let compressed_bytes = bytes.len();

    Ok(CompressionResult {
        bytes,
        stats: CompressionStats {
            original_bytes: pdf_bytes.len(),
            compressed_bytes,
            objects_before: stats.objects_before,
            objects_after: stats.objects_after,
            deduplicated_objects: stats.deduplicated_objects,
            streams_deflated: stats.streams_deflated,
            images_downsampled: stats.images_downsampled,
        },
    })
}

// ---------------------------------------------------------------------------
// Tool 24: Audit Space Usage & Granular Advanced Optimizer
// ---------------------------------------------------------------------------

/// Byte-level storage breakdown of a PDF document across object categories (Tool 24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpaceAuditReport {
    /// Bytes attributed to image XObjects and their soft masks.
    pub images: usize,
    /// Bytes attributed to font dictionaries, descriptors, ToUnicode CMaps, and embedded font files.
    pub fonts: usize,
    /// Bytes attributed to page content streams and Form XObjects.
    pub content_streams: usize,
    /// Bytes attributed to page annotations, AcroForm fields, widgets, and appearance streams.
    pub annotations_forms: usize,
    /// Bytes attributed to `/Info`, XMP `/Metadata`, bookmarks, structure trees, OCGs, and page tree.
    pub metadata_structure: usize,
    /// Bytes attributed to uncategorized objects, embedded files, and PDF xref/trailer overhead.
    pub other: usize,
    /// Total input PDF byte length.
    pub total_bytes: usize,
    /// Total number of indirect objects inspected.
    pub object_count: usize,
    /// Total number of pages in the document.
    pub page_count: usize,
}

impl SpaceAuditReport {
    /// Returns the percentage (`0.0..=100.0`) of `total_bytes` represented by `category_bytes`.
    #[must_use]
    pub fn percent_of_total(&self, category_bytes: usize) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (category_bytes as f64 / self.total_bytes as f64) * 100.0
    }
}

fn collect_ref_ids(val: &PdfVal, out: &mut BTreeSet<u32>) {
    match val {
        PdfVal::Ref(id, _) => {
            out.insert(*id);
        }
        PdfVal::Array(arr) => {
            for item in arr {
                collect_ref_ids(item, out);
            }
        }
        PdfVal::Dict(map) | PdfVal::Stream { dict: map, .. } => {
            for v in map.values() {
                collect_ref_ids(v, out);
            }
        }
        _ => {}
    }
}

/// Audits byte-level space usage across images, fonts, content streams, annotations/forms,
/// metadata/structure, and other overhead from raw PDF bytes (Tool 24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_bytes` cannot be parsed.
pub fn audit_space_usage_bytes(pdf_bytes: &[u8]) -> Result<SpaceAuditReport> {
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let pages = doc.page_objects()?;
    let page_count = pages.len();
    let total_bytes = pdf_bytes.len();
    let all_ids = doc.object_ids();

    let mut content_ids: BTreeSet<u32> = BTreeSet::new();
    let mut image_ids: BTreeSet<u32> = BTreeSet::new();
    let mut font_ids: BTreeSet<u32> = BTreeSet::new();
    let mut annot_form_ids: BTreeSet<u32> = BTreeSet::new();
    let mut meta_struct_ids: BTreeSet<u32> = BTreeSet::new();

    meta_struct_ids.insert(doc.root_id);
    if let Some(info_id) = doc.info_id {
        meta_struct_ids.insert(info_id);
    }
    if let Some(catalog) = doc.get_dict(doc.root_id) {
        for key in [
            "Metadata",
            "Outlines",
            "StructTreeRoot",
            "OCProperties",
            "PageLabels",
        ] {
            if let Some(v) = catalog.get(key) {
                collect_ref_ids(v, &mut meta_struct_ids);
            }
        }
        if let Some(af) = catalog.get("AcroForm") {
            collect_ref_ids(af, &mut annot_form_ids);
        }
    }

    for &pid in &pages {
        meta_struct_ids.insert(pid);
        if let Some(pdict) = doc.get_dict(pid) {
            if let Some(contents) = pdict.get("Contents") {
                collect_ref_ids(contents, &mut content_ids);
            }
            if let Some(annots) = pdict.get("Annots") {
                collect_ref_ids(annots, &mut annot_form_ids);
            }
            if let Some(meta) = pdict.get("Metadata") {
                collect_ref_ids(meta, &mut meta_struct_ids);
            }
        }
    }

    // First pass: classify objects by /Type and /Subtype and seed child stream references.
    let mut resolved_sizes: Vec<(u32, usize, Option<String>, Option<String>)> =
        Vec::with_capacity(all_ids.len());
    for &id in &all_ids {
        let Some(val) = doc.resolve_obj(id) else {
            continue;
        };
        let obj_bytes = serialize_val(&val).len();
        let dict = val.as_dict();
        let ty = dict
            .and_then(|d| d.get("Type"))
            .and_then(PdfVal::as_name)
            .map(str::to_owned);
        let sub = dict
            .and_then(|d| d.get("Subtype"))
            .and_then(PdfVal::as_name)
            .map(str::to_owned);

        if let Some(d) = dict {
            match (ty.as_deref(), sub.as_deref()) {
                (_, Some("Image")) => {
                    image_ids.insert(id);
                    for k in ["SMask", "Mask", "ColorSpace"] {
                        if let Some(v) = d.get(k) {
                            collect_ref_ids(v, &mut image_ids);
                        }
                    }
                }
                (_, Some("Form")) => {
                    content_ids.insert(id);
                }
                (Some("Font" | "FontDescriptor" | "Encoding" | "CMap"), _) => {
                    font_ids.insert(id);
                    for k in [
                        "FontDescriptor",
                        "FontFile",
                        "FontFile2",
                        "FontFile3",
                        "ToUnicode",
                        "DescendantFonts",
                        "Encoding",
                        "CIDToGIDMap",
                    ] {
                        if let Some(v) = d.get(k) {
                            collect_ref_ids(v, &mut font_ids);
                        }
                    }
                }
                (Some("Annot"), _)
                | (_, Some("Widget" | "Link" | "Text" | "FreeText" | "Highlight")) => {
                    annot_form_ids.insert(id);
                    if let Some(ap) = d.get("AP") {
                        collect_ref_ids(ap, &mut annot_form_ids);
                    }
                }
                (
                    Some(
                        "Catalog" | "Pages" | "Page" | "Metadata" | "Outlines" | "StructTreeRoot"
                        | "StructElem" | "OCG" | "OCMD" | "OutputIntent" | "XRef" | "ObjStm",
                    ),
                    _,
                ) => {
                    meta_struct_ids.insert(id);
                }
                _ => {
                    // Font descriptors occasionally omit /Type and carry /FontFile* keys.
                    if d.contains_key("FontFile")
                        || d.contains_key("FontFile2")
                        || d.contains_key("FontFile3")
                        || d.contains_key("FontName")
                    {
                        font_ids.insert(id);
                        for k in ["FontFile", "FontFile2", "FontFile3"] {
                            if let Some(v) = d.get(k) {
                                collect_ref_ids(v, &mut font_ids);
                            }
                        }
                    }
                }
            }
        }
        resolved_sizes.push((id, obj_bytes, ty, sub));
    }

    let mut raw_images = 0usize;
    let mut raw_fonts = 0usize;
    let mut raw_contents = 0usize;
    let mut raw_annots = 0usize;
    let mut raw_meta = 0usize;
    let mut raw_other = 0usize;

    for (id, sz, _, _) in &resolved_sizes {
        if image_ids.contains(id) {
            raw_images += *sz;
        } else if font_ids.contains(id) {
            raw_fonts += *sz;
        } else if annot_form_ids.contains(id) {
            raw_annots += *sz;
        } else if content_ids.contains(id) {
            raw_contents += *sz;
        } else if meta_struct_ids.contains(id) {
            raw_meta += *sz;
        } else {
            raw_other += *sz;
        }
    }

    let sum = raw_images + raw_fonts + raw_contents + raw_annots + raw_meta + raw_other;
    let (images, fonts, content_streams, annotations_forms, metadata_structure, other) =
        if sum <= total_bytes {
            (
                raw_images,
                raw_fonts,
                raw_contents,
                raw_annots,
                raw_meta,
                raw_other + (total_bytes - sum),
            )
        } else {
            // Re-scale proportionally if ObjStm expansion caused sum > total_bytes.
            let ratio = total_bytes as f64 / sum as f64;
            let im = (raw_images as f64 * ratio).round() as usize;
            let fo = (raw_fonts as f64 * ratio).round() as usize;
            let co = (raw_contents as f64 * ratio).round() as usize;
            let an = (raw_annots as f64 * ratio).round() as usize;
            let me = (raw_meta as f64 * ratio).round() as usize;
            let used = im + fo + co + an + me;
            let ot = total_bytes.saturating_sub(used);
            (im, fo, co, an, me, ot)
        };

    Ok(SpaceAuditReport {
        images,
        fonts,
        content_streams,
        annotations_forms,
        metadata_structure,
        other,
        total_bytes,
        object_count: resolved_sizes.len(),
        page_count,
    })
}

/// Audits byte-level space usage of `pdf_path` across images, fonts, content streams,
/// annotations/forms, metadata/structure, and other overhead (Tool 24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if the file cannot be read or parsed.
pub fn audit_space_usage(pdf_path: &Path) -> Result<SpaceAuditReport> {
    let bytes = read_file_bytes(pdf_path)?;
    audit_space_usage_bytes(&bytes)
}

/// Granular optimization configuration for [`optimize_pdf_advanced`] (Tool 24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdvancedOptimizeOptions {
    /// Target DPI for color raster images (`0` disables downsampling).
    pub color_image_dpi: u32,
    /// Target DPI for grayscale raster images (`0` disables downsampling).
    pub gray_image_dpi: u32,
    /// Target DPI for monochrome images (`0` disables downsampling).
    pub mono_image_dpi: u32,
    /// Quality factor (`1..=100`) influencing image downsampling aggressiveness.
    pub jpeg_quality: u8,
    /// Flate compression level (`1..=9`).
    pub deflate_level: u32,
    /// Deduplicate identical indirect objects and streams.
    pub deduplicate_objects: bool,
    /// Strip `/Info` and XMP `/Metadata`.
    pub strip_metadata: bool,
    /// Strip embedded page thumbnails (`/Thumb`).
    pub strip_thumbnails: bool,
    /// Strip page annotations (`/Annots`).
    pub strip_annotations: bool,
    /// Strip embedded files (`/EmbeddedFiles`, `/AF`, `/FileAttachment`).
    pub strip_embedded_files: bool,
    /// Strip JavaScript actions (`/JavaScript`, `/JS`, `/AA`, JS `/OpenAction`).
    pub strip_javascript: bool,
    /// Linearize output PDF for fast web view.
    pub linearize: bool,
}

impl Default for AdvancedOptimizeOptions {
    fn default() -> Self {
        Self {
            color_image_dpi: 150,
            gray_image_dpi: 150,
            mono_image_dpi: 300,
            jpeg_quality: 75,
            deflate_level: 6,
            deduplicate_objects: true,
            strip_metadata: false,
            strip_thumbnails: true,
            strip_annotations: false,
            strip_embedded_files: false,
            strip_javascript: true,
            linearize: false,
        }
    }
}

fn is_js_action(doc: &ParsedPdf, val: &PdfVal) -> bool {
    doc.resolve_val(val)
        .and_then(|v| v.as_dict().cloned())
        .is_some_and(|d| {
            d.get("S").and_then(PdfVal::as_name) == Some("JavaScript") || d.contains_key("JS")
        })
}

fn prune_pdf_for_optimize(pdf_bytes: &[u8], opts: &AdvancedOptimizeOptions) -> Result<Vec<u8>> {
    if !opts.strip_metadata
        && !opts.strip_thumbnails
        && !opts.strip_annotations
        && !opts.strip_embedded_files
        && !opts.strip_javascript
    {
        return Ok(pdf_bytes.to_vec());
    }
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let mut overrides = BTreeMap::new();
    let mut dropped = BTreeSet::new();

    if opts.strip_metadata
        && let Some(info_id) = doc.info_id
    {
        dropped.insert(info_id);
    }

    if let Some(mut catalog) = doc.get_dict(doc.root_id) {
        let mut cat_changed = false;
        if opts.strip_metadata && catalog.remove("Metadata").is_some() {
            cat_changed = true;
        }
        if opts.strip_embedded_files && catalog.remove("AF").is_some() {
            cat_changed = true;
        }
        if opts.strip_javascript {
            if catalog.remove("AA").is_some() {
                cat_changed = true;
            }
            if let Some(oa) = catalog.get("OpenAction")
                && is_js_action(&doc, oa)
            {
                catalog.remove("OpenAction");
                cat_changed = true;
            }
        }
        if (opts.strip_embedded_files || opts.strip_javascript)
            && let Some(mut names) = catalog
                .get("Names")
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_dict().cloned())
        {
            let mut names_changed = false;
            if opts.strip_embedded_files && names.remove("EmbeddedFiles").is_some() {
                names_changed = true;
            }
            if opts.strip_javascript && names.remove("JavaScript").is_some() {
                names_changed = true;
            }
            if names_changed {
                if names.is_empty() {
                    catalog.remove("Names");
                } else {
                    catalog.insert("Names".into(), PdfVal::Dict(names));
                }
                cat_changed = true;
            }
        }
        if cat_changed {
            overrides.insert(doc.root_id, PdfVal::Dict(catalog));
        }
    }

    for pid in doc.page_objects()? {
        let Some(mut pdict) = doc.get_dict(pid) else {
            continue;
        };
        let mut page_changed = false;
        if opts.strip_thumbnails && pdict.remove("Thumb").is_some() {
            page_changed = true;
        }
        if opts.strip_javascript && pdict.remove("AA").is_some() {
            page_changed = true;
        }
        if opts.strip_annotations {
            if pdict.remove("Annots").is_some() {
                page_changed = true;
            }
        } else if (opts.strip_embedded_files || opts.strip_javascript)
            && let Some(PdfVal::Array(annots)) =
                pdict.get("Annots").and_then(|v| doc.resolve_val(v))
        {
            let mut kept = Vec::with_capacity(annots.len());
            let mut annots_changed = false;
            for item in annots {
                if let Some(mut adict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) {
                    if opts.strip_embedded_files
                        && adict.get("Subtype").and_then(PdfVal::as_name) == Some("FileAttachment")
                    {
                        annots_changed = true;
                        continue;
                    }
                    if opts.strip_javascript {
                        let mut a_mod = false;
                        if adict.remove("AA").is_some() {
                            a_mod = true;
                        }
                        if let Some(act) = adict.get("A")
                            && is_js_action(&doc, act)
                        {
                            adict.remove("A");
                            a_mod = true;
                        }
                        if a_mod {
                            annots_changed = true;
                            if let Some(aid) = item.as_ref_id() {
                                overrides.insert(aid, PdfVal::Dict(adict));
                                kept.push(item);
                            } else {
                                kept.push(PdfVal::Dict(adict));
                            }
                            continue;
                        }
                    }
                }
                kept.push(item);
            }
            if annots_changed {
                if kept.is_empty() {
                    pdict.remove("Annots");
                } else {
                    pdict.insert("Annots".into(), PdfVal::Array(kept));
                }
                page_changed = true;
            }
        }
        if page_changed {
            overrides.insert(pid, PdfVal::Dict(pdict));
        }
    }

    if overrides.is_empty() && dropped.is_empty() {
        return Ok(pdf_bytes.to_vec());
    }
    Ok(rewrite_clean(&doc, &overrides, &BTreeMap::new(), &dropped))
}

/// Runs granular object pruning and MuPDF compression on raw PDF bytes (Tool 24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `pdf_bytes` cannot be parsed or compressed.
pub fn optimize_pdf_advanced_bytes(
    pdf_bytes: &[u8],
    opts: &AdvancedOptimizeOptions,
) -> Result<CompressionResult> {
    let original_bytes = pdf_bytes.len();
    let pruned = prune_pdf_for_optimize(pdf_bytes, opts)?;
    let dpis = [
        opts.color_image_dpi,
        opts.gray_image_dpi,
        opts.mono_image_dpi,
    ];
    let min_dpi = dpis.into_iter().filter(|&d| d > 0).min().unwrap_or(0);
    let max_image_dim = if min_dpi == 0 {
        0
    } else {
        // Scale 11-inch reference page dimension by target DPI and quality bias.
        let quality_factor = f32::from(opts.jpeg_quality.clamp(10, 100)) / 100.0;
        let base = (min_dpi as f32 * 11.0 * (0.65 + 0.35 * quality_factor)).round() as u32;
        base.clamp(150, 4800)
    };

    let flags = CompressFlags {
        max_image_dim,
        deflate_level: opts.deflate_level.clamp(1, 9),
        deduplicate_objects: opts.deduplicate_objects,
        strip_metadata: opts.strip_metadata,
        clean_streams: true,
        linearize: opts.linearize,
    };
    let (bytes, stats) =
        compress_pdf_bytes(&pruned, flags).map_err(|e| PdfDocError::InvalidPdf(e.to_string()))?;
    let compressed_bytes = bytes.len();

    Ok(CompressionResult {
        bytes,
        stats: CompressionStats {
            original_bytes,
            compressed_bytes,
            objects_before: stats.objects_before,
            objects_after: stats.objects_after,
            deduplicated_objects: stats.deduplicated_objects,
            streams_deflated: stats.streams_deflated,
            images_downsampled: stats.images_downsampled,
        },
    })
}

/// Optimizes `pdf_path` using granular [`AdvancedOptimizeOptions`] and writes atomically to
/// `out_path`, returning compression statistics (Tool 24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if reading, optimizing, or writing fails.
pub fn optimize_pdf_advanced(
    pdf_path: &Path,
    out_path: &Path,
    opts: &AdvancedOptimizeOptions,
) -> Result<CompressionStats> {
    let bytes = read_file_bytes(pdf_path)?;
    let res = optimize_pdf_advanced_bytes(&bytes, opts)?;
    write_file_atomically(out_path, &res.bytes)?;
    Ok(res.stats)
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::Document;

    use super::*;
    use crate::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    #[test]
    fn compression_deflates_deduplicates_and_downsamples_cleanly() {
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        let big_text = "Repeated paragraph content for compression testing. ".repeat(40);
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: format!("BT /F1 12 Tf 72 720 Td ({big_text}) Tj ET"),
            crop_box: None,
        });
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: format!("BT /F1 12 Tf 72 720 Td ({big_text}) Tj ET"),
            crop_box: None,
        });
        let raw_pdf = b.build().expect("build");

        let res = compress_pdf(&raw_pdf, CompressionProfile::Screen.into()).expect("compress");
        assert!(
            res.stats.compressed_bytes < res.stats.original_bytes,
            "compressed {} < original {}",
            res.stats.compressed_bytes,
            res.stats.original_bytes
        );
        assert!(res.stats.streams_deflated >= 1);
        assert!(res.stats.deduplicated_objects >= 1);
        assert!(res.stats.savings_percent() > 0.0);

        let doc =
            Document::from_bytes(&res.bytes, "application/pdf").expect("mupdf opens compressed");
        assert_eq!(doc.page_count().expect("pages"), 2);
    }

    #[test]
    fn space_audit_and_advanced_optimizer_work_on_zlib_corpus() {
        let corpus_zlib =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let audit = audit_space_usage(&corpus_zlib).expect("audit");
        assert!(audit.total_bytes > 1000);
        assert!(audit.page_count >= 2);
        assert!(audit.object_count > 5);
        assert_eq!(
            audit.images
                + audit.fonts
                + audit.content_streams
                + audit.annotations_forms
                + audit.metadata_structure
                + audit.other,
            audit.total_bytes
        );
        assert!(audit.content_streams > 0 || audit.fonts > 0);

        let tmp =
            std::env::temp_dir().join(format!("ecclesia-opt-adv-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");
        let out_pdf = tmp.join("optimized.pdf");
        let stats = optimize_pdf_advanced(
            &corpus_zlib,
            &out_pdf,
            &AdvancedOptimizeOptions {
                color_image_dpi: 120,
                gray_image_dpi: 120,
                mono_image_dpi: 240,
                jpeg_quality: 70,
                deflate_level: 9,
                deduplicate_objects: true,
                strip_metadata: true,
                strip_thumbnails: true,
                strip_annotations: false,
                strip_embedded_files: true,
                strip_javascript: true,
                linearize: false,
            },
        )
        .expect("optimize advanced");
        assert_eq!(stats.original_bytes, audit.total_bytes);
        assert!(stats.compressed_bytes > 0);
        let doc = Document::open(&out_pdf).expect("open optimized");
        assert_eq!(doc.page_count().expect("pc"), audit.page_count);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
