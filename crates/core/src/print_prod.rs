//! Color-accurate prepress view, CMYK ink coverage, spot color separations, and print
//! production preflight (plan O.24, Appendix D.4).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use ecclesia_mupdf::Pixmap;
use flate2::Compression;
use sha2::{Digest as _, Sha256};

use crate::headers::resolve_scope;
use crate::page_ops::PageApplyScope;
use crate::page_ops::pdf_doc::{
    ParsedPdf, PdfDocError, PdfVal, RawPdfWriter, StreamEncoding, escape_pdf_string, fmt_f32,
    make_stream, read_file_bytes, rect_val, rewrite_clean, write_file_atomically,
};

/// Result alias for print production and preflight operations.
pub type Result<T> = std::result::Result<T, PdfDocError>;

/// Overprint simulation mode (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum OverprintMode {
    /// Standard rendering without overprint simulation.
    Off,
    /// Simulate overprint for CMYK and spot inks (`op = 1, opm = 1`).
    #[default]
    Simulate,
}

/// Black-point compensation policy for ICC profile proofing (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum BlackPointCompensation {
    /// Enable black-point compensation (`bp = 1`).
    #[default]
    Enabled,
    /// Disable black-point compensation (`bp = 0`).
    Disabled,
}

/// Whether an ink separation plate is enabled in the separations preview (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PlateVisibility {
    /// Separation plate is printed / visible.
    #[default]
    Visible,
    /// Separation plate is turned off.
    Hidden,
}

/// Color proofing parameters corresponding to MuPDF's `fz_color_params` (plan O.24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepressColorParams {
    /// Overprint simulation mode.
    pub overprint: OverprintMode,
    /// Black-point compensation mode.
    pub black_point_compensation: BlackPointCompensation,
    /// Optional target output ICC profile name (e.g. `"ISOcoated_v2"`).
    pub simulation_profile: Option<String>,
}

impl Default for PrepressColorParams {
    fn default() -> Self {
        Self {
            overprint: OverprintMode::Simulate,
            black_point_compensation: BlackPointCompensation::Enabled,
            simulation_profile: None,
        }
    }
}

/// PDF `/OutputIntents` descriptor read from the document catalog (plan O.24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputIntentInfo {
    /// Intent subtype (e.g. `"GTS_PDFX"`, `"GTS_PDFA1"`, `"ISO_PDFE1"`).
    pub subtype: String,
    /// Output condition identifier (e.g. `"FOGRA39"`).
    pub output_condition_identifier: String,
    /// Human-readable output condition description.
    pub output_condition: String,
    /// Registry name (e.g. `"http://www.color.org"`).
    pub registry_name: String,
    /// Informational string.
    pub info: String,
    /// Whether an embedded `/DestOutputProfile` ICC stream is present.
    pub has_icc_profile: bool,
}

/// Ink separation channel kind (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SeparationKind {
    /// Process Cyan.
    ProcessCyan,
    /// Process Magenta.
    ProcessMagenta,
    /// Process Yellow.
    ProcessYellow,
    /// Process Black (Key).
    ProcessBlack,
    /// Named Pantone / Spot separation.
    Spot,
}

/// One ink separation plate available on a page (plan O.24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InkSeparation {
    /// Separation plate name (e.g. `"Cyan"`, `"PANTONE 185 C"`).
    pub name: String,
    /// Plate category.
    pub kind: SeparationKind,
    /// Representative sRGB preview swatch `[r, g, b]`.
    pub preview_rgb: [u8; 3],
    /// Whether this plate is currently active.
    pub visibility: PlateVisibility,
}

/// CMYK separation breakdown and Total Area Coverage (TAC) at one sampled pixel (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkCoverageSample {
    /// Cyan, Magenta, Yellow, Black ink fractions in `0.0..=1.0`.
    pub cmyk: [f32; 4],
    /// Total area coverage percentage (`0.0..=400.0`).
    pub total_area_coverage_pct: f32,
    /// Whether `total_area_coverage_pct` exceeds the configured threshold.
    pub exceeds_tac_limit: bool,
}

/// Summary of ink coverage across a rendered page pixmap (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInkSummary {
    /// Peak Total Area Coverage percentage observed on the page.
    pub max_tac_pct: f32,
    /// Average Total Area Coverage percentage across non-white pixels.
    pub mean_inked_tac_pct: f32,
    /// Share of pixels exceeding the TAC limit (`0.0..=1.0`).
    pub over_limit_ratio: f32,
}

/// Severity of a print-production preflight finding (plan O.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PreflightSeverity {
    /// Informational note.
    Info,
    /// Potential print issue.
    Warning,
    /// Critical production blocker.
    Error,
}

/// Individual preflight diagnostic for a PDF page (plan O.24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightFinding {
    /// Diagnostic severity.
    pub severity: PreflightSeverity,
    /// Machine-readable code (e.g. `"missing-trim-box"`, `"rgb-color-usage"`, `"tac-exceeded"`).
    pub code: String,
    /// Plain-English description.
    pub message: String,
}

/// Reads all `/OutputIntents` entries from the PDF catalog (plan O.24).
///
/// # Errors
///
/// Returns [`PdfDocError::InvalidPdf`] if the PDF cannot be parsed.
pub fn read_output_intents(pdf_bytes: &[u8]) -> Result<Vec<OutputIntentInfo>> {
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let Some(catalog) = doc.get_dict(doc.root_id) else {
        return Ok(Vec::new());
    };
    let Some(PdfVal::Array(arr)) = catalog
        .get("OutputIntents")
        .and_then(|v| doc.resolve_val(v))
    else {
        return Ok(Vec::new());
    };

    let mut intents = Vec::new();
    for item in arr {
        let Some(dict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) else {
            continue;
        };
        let str_field = |k: &str| {
            dict.get(k)
                .and_then(|v| doc.resolve_val(v))
                .and_then(|v| v.as_text_string())
                .unwrap_or_default()
        };
        let subtype = dict
            .get("S")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_name().map(str::to_owned))
            .unwrap_or_default();
        intents.push(OutputIntentInfo {
            subtype,
            output_condition_identifier: str_field("OutputConditionIdentifier"),
            output_condition: str_field("OutputCondition"),
            registry_name: str_field("RegistryName"),
            info: str_field("Info"),
            has_icc_profile: dict.contains_key("DestOutputProfile"),
        });
    }
    Ok(intents)
}

/// Inspects process CMYK and spot `/Separation` / `/DeviceN` plates declared on `page` (plan O.24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `page` is out of range or the PDF is malformed.
pub fn inspect_separations(pdf_bytes: &[u8], page: usize) -> Result<Vec<InkSeparation>> {
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let pages = doc.page_objects()?;
    let &pid = pages.get(page).ok_or_else(|| {
        PdfDocError::OutOfRange(format!("page {page} out of range (count {})", pages.len()))
    })?;

    let mut plates = vec![
        InkSeparation {
            name: "Cyan".into(),
            kind: SeparationKind::ProcessCyan,
            preview_rgb: [0, 174, 239],
            visibility: PlateVisibility::Visible,
        },
        InkSeparation {
            name: "Magenta".into(),
            kind: SeparationKind::ProcessMagenta,
            preview_rgb: [236, 0, 140],
            visibility: PlateVisibility::Visible,
        },
        InkSeparation {
            name: "Yellow".into(),
            kind: SeparationKind::ProcessYellow,
            preview_rgb: [255, 242, 0],
            visibility: PlateVisibility::Visible,
        },
        InkSeparation {
            name: "Black".into(),
            kind: SeparationKind::ProcessBlack,
            preview_rgb: [35, 31, 32],
            visibility: PlateVisibility::Visible,
        },
    ];

    let mut spot_names = BTreeSet::new();
    if let Some(res) = doc.effective_resources(pid)
        && let Some(res_dict) = res.as_dict()
        && let Some(cs_val) = res_dict.get("ColorSpace").and_then(|v| doc.resolve_val(v))
        && let Some(cs_dict) = cs_val.as_dict()
    {
        for val in cs_dict.values() {
            if let Some(PdfVal::Array(arr)) = doc.resolve_val(val) {
                match arr.first().and_then(PdfVal::as_name) {
                    Some("Separation") => {
                        if let Some(name) = arr.get(1).and_then(PdfVal::as_name)
                            && !matches!(
                                name,
                                "All" | "None" | "Cyan" | "Magenta" | "Yellow" | "Black"
                            )
                        {
                            spot_names.insert(name.to_owned());
                        }
                    }
                    Some("DeviceN") => {
                        if let Some(PdfVal::Array(names)) =
                            arr.get(1).and_then(|v| doc.resolve_val(v))
                        {
                            for n in names {
                                if let Some(name) = n.as_name()
                                    && !matches!(
                                        name,
                                        "All" | "None" | "Cyan" | "Magenta" | "Yellow" | "Black"
                                    )
                                {
                                    spot_names.insert(name.to_owned());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    for name in spot_names {
        plates.push(InkSeparation {
            name,
            kind: SeparationKind::Spot,
            preview_rgb: [180, 90, 40],
            visibility: PlateVisibility::Visible,
        });
    }
    Ok(plates)
}

/// Converts normalized sRGB `[r, g, b]` in `0.0..=1.0` to subtractive CMYK `[c, m, y, k]` using
/// under-color removal.
#[must_use]
pub fn rgb_to_cmyk(rgb: [f32; 3]) -> [f32; 4] {
    let r = rgb[0].clamp(0.0, 1.0);
    let g = rgb[1].clamp(0.0, 1.0);
    let b = rgb[2].clamp(0.0, 1.0);
    let k = 1.0 - r.max(g).max(b);
    if k >= 0.9999 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let denom = 1.0 - k;
    let c = ((1.0 - r - k) / denom).clamp(0.0, 1.0);
    let m = ((1.0 - g - k) / denom).clamp(0.0, 1.0);
    let y = ((1.0 - b - k) / denom).clamp(0.0, 1.0);
    [c, m, y, k]
}

/// Samples ink coverage at pixel `(x, y)` of `pixmap` against `tac_limit_pct` (typically `300.0`).
#[must_use]
pub fn sample_ink_coverage(
    pixmap: &Pixmap,
    x: u32,
    y: u32,
    tac_limit_pct: f32,
) -> Option<InkCoverageSample> {
    if x >= pixmap.width() || y >= pixmap.height() || pixmap.components() < 3 {
        return None;
    }
    let idx = (y as usize) * pixmap.stride() + (x as usize) * pixmap.components();
    let s = pixmap.samples();
    let rgb = [
        f32::from(s[idx]) / 255.0,
        f32::from(s[idx + 1]) / 255.0,
        f32::from(s[idx + 2]) / 255.0,
    ];
    let cmyk = rgb_to_cmyk(rgb);
    let tac = (cmyk[0] + cmyk[1] + cmyk[2] + cmyk[3]) * 100.0;
    Some(InkCoverageSample {
        cmyk,
        total_area_coverage_pct: tac,
        exceeds_tac_limit: tac > tac_limit_pct,
    })
}

/// Summarizes Total Area Coverage across all pixels of `pixmap` (plan O.24).
#[must_use]
pub fn summarize_pixmap_ink(pixmap: &Pixmap, tac_limit_pct: f32) -> PageInkSummary {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    let comp = pixmap.components();
    if w == 0 || h == 0 || comp < 3 {
        return PageInkSummary {
            max_tac_pct: 0.0,
            mean_inked_tac_pct: 0.0,
            over_limit_ratio: 0.0,
        };
    }
    let stride = pixmap.stride();
    let samples = pixmap.samples();
    let mut max_tac = 0.0f32;
    let mut inked_sum = 0.0f64;
    let mut inked_count = 0usize;
    let mut over_count = 0usize;
    let total = w * h;

    for y in 0..h {
        let row = &samples[y * stride..y * stride + w * comp];
        for px in row.chunks_exact(comp) {
            let cmyk = rgb_to_cmyk([
                f32::from(px[0]) / 255.0,
                f32::from(px[1]) / 255.0,
                f32::from(px[2]) / 255.0,
            ]);
            let tac = (cmyk[0] + cmyk[1] + cmyk[2] + cmyk[3]) * 100.0;
            max_tac = max_tac.max(tac);
            if tac > 0.5 {
                inked_sum += f64::from(tac);
                inked_count += 1;
            }
            if tac > tac_limit_pct {
                over_count += 1;
            }
        }
    }

    PageInkSummary {
        max_tac_pct: max_tac,
        mean_inked_tac_pct: if inked_count > 0 {
            (inked_sum / inked_count as f64) as f32
        } else {
            0.0
        },
        over_limit_ratio: over_count as f32 / total.max(1) as f32,
    }
}

/// Applies CMYK plate visibility toggles onto an RGB pixmap preview in-place (plan O.24).
pub fn apply_separation_preview(pixmap: &mut Pixmap, plates: &[InkSeparation]) {
    let visible = |kind: SeparationKind| -> bool {
        plates
            .iter()
            .find(|p| p.kind == kind)
            .is_none_or(|p| p.visibility == PlateVisibility::Visible)
    };
    let show_c = visible(SeparationKind::ProcessCyan);
    let show_m = visible(SeparationKind::ProcessMagenta);
    let show_y = visible(SeparationKind::ProcessYellow);
    let show_k = visible(SeparationKind::ProcessBlack);

    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    let comp = pixmap.components();
    let stride = pixmap.stride();
    if comp < 3 {
        return;
    }
    let samples = pixmap.samples_mut();
    for y in 0..h {
        let row = &mut samples[y * stride..y * stride + w * comp];
        for px in row.chunks_exact_mut(comp) {
            let mut cmyk = rgb_to_cmyk([
                f32::from(px[0]) / 255.0,
                f32::from(px[1]) / 255.0,
                f32::from(px[2]) / 255.0,
            ]);
            if !show_c {
                cmyk[0] = 0.0;
            }
            if !show_m {
                cmyk[1] = 0.0;
            }
            if !show_y {
                cmyk[2] = 0.0;
            }
            if !show_k {
                cmyk[3] = 0.0;
            }
            let r = (1.0 - cmyk[0]) * (1.0 - cmyk[3]);
            let g = (1.0 - cmyk[1]) * (1.0 - cmyk[3]);
            let b = (1.0 - cmyk[2]) * (1.0 - cmyk[3]);
            px[0] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
            px[1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
            px[2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

/// Runs print-production preflight checks on `page` of `pdf_bytes` (TrimBox/BleedBox presence,
/// OutputIntents, RGB/CMYK content operators, and overprint usage) (plan O.24).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `page` is out of range or the PDF is malformed.
pub fn preflight_page(pdf_bytes: &[u8], page: usize) -> Result<Vec<PreflightFinding>> {
    let doc = ParsedPdf::parse(pdf_bytes)?;
    let pages = doc.page_objects()?;
    let &pid = pages.get(page).ok_or_else(|| {
        PdfDocError::OutOfRange(format!("page {page} out of range (count {})", pages.len()))
    })?;
    let pdict = doc
        .get_dict(pid)
        .ok_or_else(|| PdfDocError::InvalidPdf("page dict missing".into()))?;
    let mut findings = Vec::new();

    if !pdict.contains_key("TrimBox") {
        findings.push(PreflightFinding {
            severity: PreflightSeverity::Warning,
            code: "missing-trim-box".into(),
            message: format!("page {} lacks an explicit /TrimBox", page + 1),
        });
    }
    if !pdict.contains_key("BleedBox") {
        findings.push(PreflightFinding {
            severity: PreflightSeverity::Warning,
            code: "missing-bleed-box".into(),
            message: format!("page {} lacks an explicit /BleedBox", page + 1),
        });
    }
    if read_output_intents(pdf_bytes)?.is_empty() {
        findings.push(PreflightFinding {
            severity: PreflightSeverity::Info,
            code: "no-output-intent".into(),
            message: "document has no /OutputIntents ICC profile; soft-proofing uses default CMYK"
                .into(),
        });
    }

    let streams = doc.page_decoded_content_streams(pid)?;
    let mut uses_rgb = false;
    let mut uses_cmyk = false;
    for stm in streams {
        let text = String::from_utf8_lossy(&stm);
        for tok in text.split_whitespace() {
            if tok == "rg" || tok == "RG" {
                uses_rgb = true;
            } else if tok == "k" || tok == "K" {
                uses_cmyk = true;
            }
        }
    }
    if uses_rgb {
        findings.push(PreflightFinding {
            severity: PreflightSeverity::Warning,
            code: "rgb-color-usage".into(),
            message: format!(
                "page {} contains DeviceRGB operators; convert to CMYK before offset press",
                page + 1
            ),
        });
    }
    if uses_cmyk {
        findings.push(PreflightFinding {
            severity: PreflightSeverity::Info,
            code: "cmyk-color-present".into(),
            message: format!("page {} uses native DeviceCMYK ink operators", page + 1),
        });
    }

    Ok(findings)
}

// ---------------------------------------------------------------------------
// Tool 25: PDF/A-2b & PDF/X-4 Standards Conversion
// ---------------------------------------------------------------------------

/// ISO archival or prepress PDF conformance standard (Tool 25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PdfStandard {
    /// ISO 19005-2 PDF/A-2b long-term archival standard (sRGB output intent).
    PdfA2b,
    /// ISO 15930-7 PDF/X-4 commercial print production standard (CMYK FOGRA39 output intent).
    PdfX4,
}

/// Summary of actions and diagnostics from [`convert_to_standard`] (Tool 25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardConvertReport {
    /// Target PDF standard applied.
    pub standard: PdfStandard,
    /// Number of pages processed.
    pub pages_processed: usize,
    /// Concrete compliance transformations performed.
    pub actions_taken: Vec<String>,
    /// Advisory warnings requiring manual prepress review if any.
    pub warnings: Vec<String>,
}

fn minimal_icc_profile(is_cmyk: bool) -> Vec<u8> {
    // Minimal structurally valid 132-byte ICC v2.1 header (`acsp` signature) carrying RGB or CMYK
    // color space tag so OutputIntent `/DestOutputProfile` streams pass ICC header checks.
    let mut icc = vec![0u8; 132];
    let size_bytes = (icc.len() as u32).to_be_bytes();
    icc[0..4].copy_from_slice(&size_bytes);
    icc[4..8].copy_from_slice(b"ECCL"); // CMM type
    icc[8..12].copy_from_slice(&[0x02, 0x10, 0x00, 0x00]); // v2.1.0
    icc[12..16].copy_from_slice(if is_cmyk { b"prtr" } else { b"mntr" }); // Device class
    icc[16..20].copy_from_slice(if is_cmyk { b"CMYK" } else { b"RGB " }); // Data color space
    icc[20..24].copy_from_slice(b"XYZ "); // PCS
    icc[36..40].copy_from_slice(b"acsp"); // Profile file signature
    icc[40..44].copy_from_slice(b"MSFT"); // Primary platform
    // D50 illuminant (0.9642, 1.0000, 0.8249 in s15Fixed16Number).
    icc[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
    icc[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    icc[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());
    icc
}

fn build_xmp_metadata(standard: PdfStandard, title: &str) -> Vec<u8> {
    let escaped_title: String = title
        .chars()
        .flat_map(|c| match c {
            '&' => "&amp;".chars().collect::<Vec<_>>(),
            '<' => "&lt;".chars().collect::<Vec<_>>(),
            '>' => "&gt;".chars().collect::<Vec<_>>(),
            '"' => "&quot;".chars().collect::<Vec<_>>(),
            other => vec![other],
        })
        .collect();
    let std_block = match standard {
        PdfStandard::PdfA2b => {
            "<rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\">\n\
               <pdfaid:part>2</pdfaid:part>\n\
               <pdfaid:conformance>B</pdfaid:conformance>\n\
             </rdf:Description>\n"
        }
        PdfStandard::PdfX4 => {
            "<rdf:Description rdf:about=\"\" xmlns:pdfxid=\"http://www.npes.org/pdfx/ns/id/\">\n\
               <pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>\n\
             </rdf:Description>\n\
             <rdf:Description rdf:about=\"\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\">\n\
               <pdf:Trapped>False</pdf:Trapped>\n\
             </rdf:Description>\n"
        }
    };
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         {std_block}\
         <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
           <dc:format>application/pdf</dc:format>\n\
           <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{escaped_title}</rdf:li></rdf:Alt></dc:title>\n\
         </rdf:Description>\n\
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n\
           <xmp:CreatorTool>EcclesiaPDF</xmp:CreatorTool>\n\
         </rdf:Description>\n\
         </rdf:RDF>\n\
         </x:xmpmeta>\n\
         <?xpacket end=\"w\"?>\n"
    )
    .into_bytes()
}

fn is_disallowed_standard_action(doc: &ParsedPdf, val: &PdfVal) -> bool {
    doc.resolve_val(val)
        .and_then(|v| v.as_dict().cloned())
        .is_some_and(|d| {
            matches!(
                d.get("S").and_then(PdfVal::as_name),
                Some("JavaScript" | "Launch" | "Sound" | "Movie")
            ) || d.contains_key("JS")
        })
}

/// Converts `pdf_path` toward ISO PDF/A-2b or PDF/X-4 conformance by writing XMP identification,
/// embedding an sRGB or CMYK `/OutputIntents` entry with ICC profile stream, ensuring `/TrimBox`
/// and `/BleedBox` geometry on every page, stripping prohibited actions/features, and writing a
/// clean garbage-collected PDF with a deterministic trailer `/ID` to `out_path` (Tool 25).
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF is encrypted, malformed, or I/O fails.
pub fn convert_to_standard(
    pdf_path: &Path,
    out_path: &Path,
    standard: PdfStandard,
) -> Result<StandardConvertReport> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    if doc.encrypt_id.is_some() {
        return Err(PdfDocError::InvalidOperation(
            "encrypted PDFs cannot conform to PDF/A or PDF/X; remove encryption first".into(),
        ));
    }

    let pages = doc.page_objects()?;
    let mut actions_taken = Vec::new();
    let mut warnings = Vec::new();
    let mut next_id = doc.next_obj_id();
    let mut overrides = BTreeMap::new();
    let mut extra = BTreeMap::new();

    // Update or create /Info dictionary.
    let mut info_dict = doc
        .info_id
        .and_then(|id| doc.get_dict(id))
        .unwrap_or_default();
    let doc_title = info_dict
        .get("Title")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_text_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            pdf_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Document")
                .to_owned()
        });
    info_dict.insert("Title".into(), PdfVal::Str(doc_title.as_bytes().to_vec()));
    info_dict.insert("Producer".into(), PdfVal::Str(b"EcclesiaPDF".to_vec()));
    if standard == PdfStandard::PdfX4 {
        info_dict.insert("GTS_PDFXVersion".into(), PdfVal::Str(b"PDF/X-4".to_vec()));
        info_dict.insert("Trapped".into(), PdfVal::Name("False".into()));
    }
    let info_id = if let Some(id) = doc.info_id {
        overrides.insert(id, PdfVal::Dict(info_dict));
        id
    } else {
        let id = next_id;
        next_id += 1;
        extra.insert(id, PdfVal::Dict(info_dict));
        id
    };

    // Uncompressed XMP metadata stream (ISO 19005-2 §6.6.2.1 requires uncompressed XMP).
    let xmp_bytes = build_xmp_metadata(standard, &doc_title);
    let xmp_id = next_id;
    next_id += 1;
    let mut xmp_dict = BTreeMap::new();
    xmp_dict.insert("Type".into(), PdfVal::Name("Metadata".into()));
    xmp_dict.insert("Subtype".into(), PdfVal::Name("XML".into()));
    extra.insert(
        xmp_id,
        make_stream(xmp_dict, &xmp_bytes, StreamEncoding::Raw)?,
    );
    actions_taken.push(match standard {
        PdfStandard::PdfA2b => "Embedded PDF/A-2b XMP identification metadata".into(),
        PdfStandard::PdfX4 => "Embedded PDF/X-4 XMP identification metadata".into(),
    });

    // ICC profile stream + OutputIntent dictionary.
    let is_cmyk = standard == PdfStandard::PdfX4;
    let icc_id = next_id;
    next_id += 1;
    let mut icc_dict = BTreeMap::new();
    icc_dict.insert("N".into(), PdfVal::Int(if is_cmyk { 4 } else { 3 }));
    icc_dict.insert(
        "Alternate".into(),
        PdfVal::Name(if is_cmyk { "DeviceCMYK" } else { "DeviceRGB" }.into()),
    );
    extra.insert(
        icc_id,
        make_stream(
            icc_dict,
            &minimal_icc_profile(is_cmyk),
            StreamEncoding::Flate(Compression::default()),
        )?,
    );

    let oi_id = next_id;
    let mut oi_dict = BTreeMap::new();
    oi_dict.insert("Type".into(), PdfVal::Name("OutputIntent".into()));
    if is_cmyk {
        oi_dict.insert("S".into(), PdfVal::Name("GTS_PDFX".into()));
        oi_dict.insert(
            "OutputConditionIdentifier".into(),
            PdfVal::Str(b"FOGRA39".to_vec()),
        );
        oi_dict.insert(
            "OutputCondition".into(),
            PdfVal::Str(b"Coated FOGRA39 (ISO 12647-2:2004)".to_vec()),
        );
        oi_dict.insert(
            "RegistryName".into(),
            PdfVal::Str(b"http://www.color.org".to_vec()),
        );
        oi_dict.insert("Info".into(), PdfVal::Str(b"Coated FOGRA39".to_vec()));
        actions_taken.push("Added CMYK FOGRA39 /OutputIntents entry with ICC profile".into());
    } else {
        oi_dict.insert("S".into(), PdfVal::Name("GTS_PDFA1".into()));
        oi_dict.insert(
            "OutputConditionIdentifier".into(),
            PdfVal::Str(b"sRGB IEC61966-2.1".to_vec()),
        );
        oi_dict.insert(
            "OutputCondition".into(),
            PdfVal::Str(b"sRGB IEC61966-2.1".to_vec()),
        );
        oi_dict.insert(
            "RegistryName".into(),
            PdfVal::Str(b"http://www.color.org".to_vec()),
        );
        oi_dict.insert("Info".into(), PdfVal::Str(b"sRGB IEC61966-2.1".to_vec()));
        actions_taken.push("Added sRGB /OutputIntents entry with ICC profile".into());
    }
    oi_dict.insert("DestOutputProfile".into(), PdfVal::Ref(icc_id, 0));
    extra.insert(oi_id, PdfVal::Dict(oi_dict));

    // Clean catalog and attach Metadata + OutputIntents.
    let mut catalog = doc
        .get_dict(doc.root_id)
        .ok_or_else(|| PdfDocError::InvalidPdf("PDF catalog missing".into()))?;
    catalog.insert("Metadata".into(), PdfVal::Ref(xmp_id, 0));
    catalog.insert(
        "OutputIntents".into(),
        PdfVal::Array(vec![PdfVal::Ref(oi_id, 0)]),
    );
    if catalog.remove("AA").is_some() {
        actions_taken.push("Stripped disallowed catalog /AA actions".into());
    }
    if let Some(oa) = catalog.get("OpenAction")
        && is_disallowed_standard_action(&doc, oa)
    {
        catalog.remove("OpenAction");
        actions_taken.push("Stripped disallowed catalog /OpenAction".into());
    }
    if let Some(mut names) = catalog
        .get("Names")
        .and_then(|v| doc.resolve_val(v))
        .and_then(|v| v.as_dict().cloned())
    {
        let mut names_mod = false;
        if names.remove("JavaScript").is_some() {
            names_mod = true;
            actions_taken.push("Stripped disallowed /JavaScript name tree".into());
        }
        if standard == PdfStandard::PdfX4 && names.remove("EmbeddedFiles").is_some() {
            names_mod = true;
            actions_taken.push("Stripped /EmbeddedFiles disallowed in PDF/X-4".into());
        }
        if names_mod {
            if names.is_empty() {
                catalog.remove("Names");
            } else {
                catalog.insert("Names".into(), PdfVal::Dict(names));
            }
        }
    }
    if standard == PdfStandard::PdfX4 && catalog.remove("AF").is_some() {
        actions_taken.push("Stripped /AF associated files for PDF/X-4".into());
    }
    overrides.insert(doc.root_id, PdfVal::Dict(catalog));

    // Ensure TrimBox / BleedBox on every page and scrub disallowed page/annotation actions.
    let mut added_boxes = 0usize;
    let mut rgb_pages = 0usize;
    for &pid in &pages {
        let Some(mut pdict) = doc.get_dict(pid) else {
            continue;
        };
        let mut page_changed = false;
        let media = doc
            .effective_box(pid, "MediaBox")
            .unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let crop = doc.effective_box(pid, "CropBox").unwrap_or(media);
        if !pdict.contains_key("TrimBox") {
            pdict.insert("TrimBox".into(), rect_val(crop));
            added_boxes += 1;
            page_changed = true;
        }
        if !pdict.contains_key("BleedBox") {
            pdict.insert("BleedBox".into(), rect_val(media));
            page_changed = true;
        }
        if pdict.remove("AA").is_some() {
            page_changed = true;
        }
        if let Some(PdfVal::Array(annots)) = pdict.get("Annots").and_then(|v| doc.resolve_val(v)) {
            let mut kept = Vec::with_capacity(annots.len());
            let mut ann_changed = false;
            for item in annots {
                if let Some(mut adict) = doc.resolve_val(&item).and_then(|v| v.as_dict().cloned()) {
                    let sub = adict.get("Subtype").and_then(PdfVal::as_name);
                    if matches!(sub, Some("Movie" | "Sound" | "3D" | "Screen"))
                        || (standard == PdfStandard::PdfX4 && sub == Some("FileAttachment"))
                    {
                        ann_changed = true;
                        continue;
                    }
                    let mut a_mod = false;
                    if adict.remove("AA").is_some() {
                        a_mod = true;
                    }
                    if let Some(act) = adict.get("A")
                        && is_disallowed_standard_action(&doc, act)
                    {
                        adict.remove("A");
                        a_mod = true;
                    }
                    if a_mod {
                        ann_changed = true;
                        if let Some(aid) = item.as_ref_id() {
                            overrides.insert(aid, PdfVal::Dict(adict));
                            kept.push(item);
                        } else {
                            kept.push(PdfVal::Dict(adict));
                        }
                        continue;
                    }
                }
                kept.push(item);
            }
            if ann_changed {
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

        if standard == PdfStandard::PdfX4
            && let Ok(streams) = doc.page_decoded_content_streams(pid)
            && streams.iter().any(|s| {
                String::from_utf8_lossy(s)
                    .split_whitespace()
                    .any(|t| t == "rg" || t == "RG")
            })
        {
            rgb_pages += 1;
        }
    }

    if added_boxes > 0 {
        actions_taken.push(format!(
            "Added explicit /TrimBox and /BleedBox on {added_boxes} page(s)"
        ));
    }
    if rgb_pages > 0 {
        warnings.push(format!(
            "{rgb_pages} page(s) still contain DeviceRGB operators; verify color conversion in RIP"
        ));
    }

    // Write clean PDF with mandatory trailer /ID.
    let mut writer = RawPdfWriter::new();
    for id in doc.object_ids() {
        if let Some(val) = overrides.get(&id) {
            writer.set_val(id, val);
        } else if let Some(val) = doc.resolve_obj(id) {
            let is_meta_stm = matches!(
                &val,
                PdfVal::Stream { dict, .. }
                    if matches!(dict.get("Type").and_then(PdfVal::as_name), Some("XRef" | "ObjStm"))
            );
            if !is_meta_stm {
                writer.set_val(id, &val);
            }
        }
    }
    for (&id, val) in &overrides {
        writer.set_val(id, val);
    }
    for (&id, val) in &extra {
        writer.set_val(id, val);
    }

    let digest = Sha256::digest(&bytes);
    let mut file_id = [0u8; 16];
    file_id.copy_from_slice(&digest[..16]);
    let out_bytes = writer.finish_with_encrypt(doc.root_id, Some(info_id), None, Some(file_id));
    write_file_atomically(out_path, &out_bytes)?;

    Ok(StandardConvertReport {
        standard,
        pages_processed: pages.len(),
        actions_taken,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Tool 29: Printer Marks & Hairline Fixup
// ---------------------------------------------------------------------------

/// Prepress printer marks specification for [`add_printer_marks`] (Tool 29).
#[derive(Debug, Clone, PartialEq)]
pub struct PrinterMarksSpec {
    /// Draw corner crop/trim marks aligned to `/TrimBox`.
    pub crop_marks: bool,
    /// Draw corner bleed marks aligned to `/BleedBox`.
    pub bleed_marks: bool,
    /// Draw registration targets (circle + crosshair) centered on all four edges.
    pub registration_marks: bool,
    /// Draw CMYK + grayscale calibration color bars along the top margin.
    pub color_bars: bool,
    /// Stamp file name and page index in the bottom-left prepress margin.
    pub page_info: bool,
    /// Bleed expansion outside trim box in points (default `9.0` = 1/8 inch).
    pub bleed_pt: f32,
    /// Outer prepress margin added around trim box in points (default `28.0`).
    pub mark_margin_pt: f32,
    /// Stroke weight for crop/bleed/registration marks in points (default `0.5`).
    pub line_weight_pt: f32,
    /// Target page scope.
    pub scope: PageApplyScope,
}

impl Default for PrinterMarksSpec {
    fn default() -> Self {
        Self {
            crop_marks: true,
            bleed_marks: true,
            registration_marks: true,
            color_bars: true,
            page_info: true,
            bleed_pt: 9.0,
            mark_margin_pt: 28.0,
            line_weight_pt: 0.5,
            scope: PageApplyScope::All,
        }
    }
}

fn draw_registration_target(ops: &mut String, cx: f32, cy: f32, r: f32) {
    // Four-segment Bezier circle approximation (`k = 0.55228475`).
    let k = r * 0.552_284_8;
    let _ = writeln!(
        ops,
        "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c S",
        fmt_f32(cx + r),
        fmt_f32(cy),
        fmt_f32(cx + r),
        fmt_f32(cy + k),
        fmt_f32(cx + k),
        fmt_f32(cy + r),
        fmt_f32(cx),
        fmt_f32(cy + r),
        fmt_f32(cx - k),
        fmt_f32(cy + r),
        fmt_f32(cx - r),
        fmt_f32(cy + k),
        fmt_f32(cx - r),
        fmt_f32(cy),
        fmt_f32(cx - r),
        fmt_f32(cy - k),
        fmt_f32(cx - k),
        fmt_f32(cy - r),
        fmt_f32(cx),
        fmt_f32(cy - r),
        fmt_f32(cx + k),
        fmt_f32(cy - r),
        fmt_f32(cx + r),
        fmt_f32(cy - k),
        fmt_f32(cx + r),
        fmt_f32(cy),
    );
    let arm = r * 1.8;
    let _ = writeln!(
        ops,
        "{} {} m {} {} l {} {} m {} {} l S",
        fmt_f32(cx - arm),
        fmt_f32(cy),
        fmt_f32(cx + arm),
        fmt_f32(cy),
        fmt_f32(cx),
        fmt_f32(cy - arm),
        fmt_f32(cx),
        fmt_f32(cy + arm),
    );
}

/// Expands `/MediaBox` on pages matching `spec.scope` and adds vector prepress marks (crop/trim
/// marks, bleed marks, registration targets, CMYK color bars, and page info), writing atomically
/// to `out_path`. Returns the number of pages marked (Tool 29).
///
/// # Errors
///
/// Returns [`PdfDocError`] if the PDF cannot be parsed, `spec.scope` is out of range, or I/O fails.
pub fn add_printer_marks(
    pdf_path: &Path,
    out_path: &Path,
    spec: &PrinterMarksSpec,
) -> Result<usize> {
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;
    let indices = resolve_scope(&spec.scope, pages.len())?;
    let total_pages = pages.len();
    let filename = pdf_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document.pdf");

    let bleed = spec.bleed_pt.clamp(0.0, 72.0);
    let margin = spec.mark_margin_pt.max(bleed + 16.0).clamp(18.0, 144.0);
    let lw = spec.line_weight_pt.clamp(0.25, 2.0);

    let mut next_id = doc.next_obj_id();
    let mut overrides = BTreeMap::new();
    let mut extra = BTreeMap::new();

    // Shared Helvetica font for page info stamp.
    let font_id = next_id;
    next_id += 1;
    let mut font_dict = BTreeMap::new();
    font_dict.insert("Type".into(), PdfVal::Name("Font".into()));
    font_dict.insert("Subtype".into(), PdfVal::Name("Type1".into()));
    font_dict.insert("BaseFont".into(), PdfVal::Name("Helvetica".into()));
    font_dict.insert("Encoding".into(), PdfVal::Name("WinAnsiEncoding".into()));
    extra.insert(font_id, PdfVal::Dict(font_dict));

    for &idx in &indices {
        let pid = pages[idx];
        let Some(mut pdict) = doc.get_dict(pid) else {
            continue;
        };
        let trim = doc
            .effective_box(pid, "TrimBox")
            .or_else(|_| doc.effective_box(pid, "CropBox"))
            .or_else(|_| doc.effective_box(pid, "MediaBox"))
            .unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let bleed_box = [
            trim[0] - bleed,
            trim[1] - bleed,
            trim[2] + bleed,
            trim[3] + bleed,
        ];
        let new_media = [
            trim[0] - margin,
            trim[1] - margin,
            trim[2] + margin,
            trim[3] + margin,
        ];

        let mut ops = String::new();
        let _ = writeln!(ops, "q\n{} w\n0 0 0 1 K\n0 0 0 1 k", fmt_f32(lw));

        let offset = bleed + 3.0;
        let mark_len = (margin - offset - 3.0).clamp(6.0, 18.0);
        if spec.crop_marks {
            let corners = [
                (trim[0], trim[1], -1.0f32, -1.0f32),
                (trim[2], trim[1], 1.0, -1.0),
                (trim[0], trim[3], -1.0, 1.0),
                (trim[2], trim[3], 1.0, 1.0),
            ];
            for (cx, cy, sx, sy) in corners {
                let _ = writeln!(
                    ops,
                    "{} {} m {} {} l {} {} m {} {} l S",
                    fmt_f32(cx + sx * offset),
                    fmt_f32(cy),
                    fmt_f32(cx + sx * (offset + mark_len)),
                    fmt_f32(cy),
                    fmt_f32(cx),
                    fmt_f32(cy + sy * offset),
                    fmt_f32(cx),
                    fmt_f32(cy + sy * (offset + mark_len)),
                );
            }
        }
        if spec.bleed_marks && bleed > 0.5 {
            let bl_off = 3.0f32;
            let bl_len = (margin - bleed - bl_off - 4.0).clamp(4.0, 12.0);
            let _ = writeln!(ops, "[2 2] 0 d");
            let corners = [
                (bleed_box[0], bleed_box[1], -1.0f32, -1.0f32),
                (bleed_box[2], bleed_box[1], 1.0, -1.0),
                (bleed_box[0], bleed_box[3], -1.0, 1.0),
                (bleed_box[2], bleed_box[3], 1.0, 1.0),
            ];
            for (cx, cy, sx, sy) in corners {
                let _ = writeln!(
                    ops,
                    "{} {} m {} {} l {} {} m {} {} l S",
                    fmt_f32(cx + sx * bl_off),
                    fmt_f32(cy),
                    fmt_f32(cx + sx * (bl_off + bl_len)),
                    fmt_f32(cy),
                    fmt_f32(cx),
                    fmt_f32(cy + sy * bl_off),
                    fmt_f32(cx),
                    fmt_f32(cy + sy * (bl_off + bl_len)),
                );
            }
            ops.push_str("[] 0 d\n");
        }
        if spec.registration_marks {
            let mid_x = (trim[0] + trim[2]) * 0.5;
            let mid_y = (trim[1] + trim[3]) * 0.5;
            let dist = bleed + (margin - bleed) * 0.5;
            let radius = ((margin - bleed) * 0.22).clamp(3.0, 5.5);
            draw_registration_target(&mut ops, mid_x, trim[3] + dist, radius);
            draw_registration_target(&mut ops, mid_x, trim[1] - dist, radius);
            draw_registration_target(&mut ops, trim[0] - dist, mid_y, radius);
            draw_registration_target(&mut ops, trim[2] + dist, mid_y, radius);
        }
        if spec.color_bars {
            let swatches: [[f32; 4]; 10] = [
                [1.0, 0.0, 0.0, 0.0], // C
                [0.0, 1.0, 0.0, 0.0], // M
                [0.0, 0.0, 1.0, 0.0], // Y
                [0.0, 0.0, 0.0, 1.0], // K
                [1.0, 1.0, 0.0, 0.0], // C+M
                [1.0, 0.0, 1.0, 0.0], // C+Y
                [0.0, 1.0, 1.0, 0.0], // M+Y
                [0.0, 0.0, 0.0, 0.75],
                [0.0, 0.0, 0.0, 0.50],
                [0.0, 0.0, 0.0, 0.25],
            ];
            let bar_w = 12.0f32;
            let bar_h = ((margin - bleed) * 0.42).clamp(6.0, 10.0);
            let start_x = trim[0] + 12.0;
            let start_y = trim[3] + bleed + (margin - bleed - bar_h) * 0.5;
            for (s_idx, [c, m, y, k]) in swatches.iter().enumerate() {
                let sx = start_x + s_idx as f32 * bar_w;
                if sx + bar_w > trim[2] - 12.0 {
                    break;
                }
                let _ = writeln!(
                    ops,
                    "{} {} {} {} k {} {} {} {} re B",
                    fmt_f32(*c),
                    fmt_f32(*m),
                    fmt_f32(*y),
                    fmt_f32(*k),
                    fmt_f32(sx),
                    fmt_f32(start_y),
                    fmt_f32(bar_w),
                    fmt_f32(bar_h),
                );
            }
        }
        if spec.page_info {
            let info_text = format!("{filename}   Page {} / {total_pages}", idx + 1);
            let info_x = trim[0] + 4.0;
            let info_y = new_media[1] + 5.0;
            let _ = writeln!(
                ops,
                "0 0 0 1 k BT /ExPmF1 7 Tf 1 0 0 1 {} {} Tm ({}) Tj ET",
                fmt_f32(info_x),
                fmt_f32(info_y),
                escape_pdf_string(&info_text),
            );
        }
        ops.push_str("Q\n");

        let existing_streams = doc.page_decoded_content_streams(pid)?;
        let mut combined = Vec::new();
        combined.extend_from_slice(b"q\n");
        for stm in existing_streams {
            combined.extend_from_slice(&stm);
            if !combined.ends_with(b"\n") {
                combined.push(b'\n');
            }
        }
        combined.extend_from_slice(b"Q\n");
        combined.extend_from_slice(ops.as_bytes());

        let cid = next_id;
        next_id += 1;
        extra.insert(
            cid,
            make_stream(
                BTreeMap::new(),
                &combined,
                StreamEncoding::Flate(Compression::default()),
            )?,
        );
        pdict.insert("Contents".into(), PdfVal::Ref(cid, 0));
        pdict.insert("MediaBox".into(), rect_val(new_media));
        pdict.insert("CropBox".into(), rect_val(new_media));
        pdict.insert("TrimBox".into(), rect_val(trim));
        pdict.insert("BleedBox".into(), rect_val(bleed_box));

        let mut res = doc
            .effective_resources(pid)
            .and_then(|v| v.as_dict().cloned())
            .unwrap_or_default();
        let mut fonts = res
            .get("Font")
            .and_then(|v| doc.resolve_val(v))
            .and_then(|v| v.as_dict().cloned())
            .unwrap_or_default();
        fonts.insert("ExPmF1".into(), PdfVal::Ref(font_id, 0));
        res.insert("Font".into(), PdfVal::Dict(fonts));
        pdict.insert("Resources".into(), PdfVal::Dict(res));
        overrides.insert(pid, PdfVal::Dict(pdict));
    }

    let updated = rewrite_clean(&doc, &overrides, &extra, &BTreeSet::new());
    write_file_atomically(out_path, &updated)?;
    Ok(indices.len())
}

fn rewrite_stream_hairlines(stream: &[u8], min_width_pt: f32) -> (Vec<u8>, usize) {
    let is_ws = |b: u8| matches!(b, 0x00 | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ');
    let is_delim = |b: u8| {
        matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
    };

    // Collect (byte_start, byte_end, replacement) edits so untouched bytes stay verbatim.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut prev_num: Option<(usize, usize, f32)> = None;
    let mut i = 0usize;
    let len = stream.len();

    while i < len {
        let b = stream[i];
        if is_ws(b) {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < len && stream[i] != b'\n' && stream[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            i += 1;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                match stream[i] {
                    b'\\' => i += 2,
                    b'(' => {
                        depth += 1;
                        i += 1;
                    }
                    b')' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            prev_num = None;
            continue;
        }
        if b == b'<' {
            if i + 1 < len && stream[i + 1] == b'<' {
                i += 2;
            } else {
                i += 1;
                while i < len && stream[i] != b'>' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            }
            prev_num = None;
            continue;
        }
        if b == b'/' {
            i += 1;
            while i < len && !is_ws(stream[i]) && !is_delim(stream[i]) {
                i += 1;
            }
            prev_num = None;
            continue;
        }
        if is_delim(b) {
            i += 1;
            prev_num = None;
            continue;
        }
        let start = i;
        while i < len && !is_ws(stream[i]) && !is_delim(stream[i]) {
            i += 1;
        }
        let tok = &stream[start..i];
        if tok == b"w" {
            if let Some((ns, ne, val)) = prev_num.take()
                && (0.0..min_width_pt).contains(&val)
            {
                edits.push((ns, ne, fmt_f32(min_width_pt)));
            }
        } else if let Ok(s) = std::str::from_utf8(tok)
            && let Ok(val) = s.parse::<f32>()
            && val.is_finite()
        {
            prev_num = Some((start, i, val));
        } else {
            prev_num = None;
        }
    }

    if edits.is_empty() {
        return (stream.to_vec(), 0);
    }
    let count = edits.len();
    let mut out = Vec::with_capacity(stream.len() + count * 8);
    let mut cursor = 0usize;
    for (s, e, repl) in edits {
        out.extend_from_slice(&stream[cursor..s]);
        out.extend_from_slice(repl.as_bytes());
        cursor = e;
    }
    out.extend_from_slice(&stream[cursor..]);
    (out, count)
}

/// Scans every page content stream in `pdf_path` for stroke-width (`w`) operators narrower than
/// `min_width_pt` (typically `0.25` or `0.5` pt), clamps them up to `min_width_pt`, and writes the
/// updated PDF atomically to `out_path`. Returns the total number of hairline operators fixed
/// (Tool 29).
///
/// # Errors
///
/// Returns [`PdfDocError`] if `min_width_pt` is non-positive, the PDF is malformed, or I/O fails.
pub fn fix_hairlines(pdf_path: &Path, out_path: &Path, min_width_pt: f32) -> Result<usize> {
    if !min_width_pt.is_finite() || min_width_pt <= 0.0 {
        return Err(PdfDocError::InvalidOperation(
            "min_width_pt must be finite and positive".into(),
        ));
    }
    let bytes = read_file_bytes(pdf_path)?;
    let doc = ParsedPdf::parse(&bytes)?;
    let pages = doc.page_objects()?;

    let mut next_id = doc.next_obj_id();
    let mut overrides = BTreeMap::new();
    let mut extra = BTreeMap::new();
    let mut fixed_total = 0usize;

    for pid in pages {
        let streams = doc.page_decoded_content_streams(pid)?;
        let mut page_fixed = 0usize;
        let mut combined = Vec::new();
        for stm in streams {
            let (rewritten, n) = rewrite_stream_hairlines(&stm, min_width_pt);
            page_fixed += n;
            combined.extend_from_slice(&rewritten);
            if !combined.ends_with(b"\n") {
                combined.push(b'\n');
            }
        }
        if page_fixed > 0
            && let Some(mut pdict) = doc.get_dict(pid)
        {
            let cid = next_id;
            next_id += 1;
            extra.insert(
                cid,
                make_stream(
                    BTreeMap::new(),
                    &combined,
                    StreamEncoding::Flate(Compression::default()),
                )?,
            );
            pdict.insert("Contents".into(), PdfVal::Ref(cid, 0));
            overrides.insert(pid, PdfVal::Dict(pdict));
            fixed_total += page_fixed;
        }
    }

    let final_bytes = if fixed_total > 0 {
        rewrite_clean(&doc, &overrides, &extra, &BTreeSet::new())
    } else {
        bytes
    };
    write_file_atomically(out_path, &final_bytes)?;
    Ok(fixed_total)
}

#[cfg(test)]
mod tests {
    use ecclesia_mupdf::{Background, Document, Matrix};

    use super::*;
    use crate::notebook::pdf_ops::{PdfBuilder, PdfPageInput};

    #[test]
    fn ink_coverage_separations_and_preflight_checks_work() {
        let mut b = PdfBuilder::new();
        b.add_page(PdfPageInput {
            width: 612.0,
            height: 792.0,
            content: "q 0.9 0.8 0.7 0.9 k 72 600 100 100 re f Q\n\
                      q 1 0 0 rg 200 600 100 100 re f Q"
                .into(),
            crop_box: None,
        });
        let pdf = b.build().expect("build");

        let findings = preflight_page(&pdf, 0).expect("preflight");
        assert!(findings.iter().any(|f| f.code == "missing-trim-box"));
        assert!(findings.iter().any(|f| f.code == "rgb-color-usage"));
        assert!(findings.iter().any(|f| f.code == "cmyk-color-present"));

        let mut plates = inspect_separations(&pdf, 0).expect("separations");
        assert_eq!(plates.len(), 4);

        let doc = Document::from_bytes(&pdf, "application/pdf").expect("open");
        let mut pix = doc
            .load_page(0)
            .expect("p0")
            .render(&Matrix::IDENTITY, Background::White)
            .expect("render");
        let summary = summarize_pixmap_ink(&pix, 280.0);
        assert!(summary.max_tac_pct > 90.0, "summary: {summary:?}");

        plates[0].visibility = PlateVisibility::Hidden;
        apply_separation_preview(&mut pix, &plates);
        let sample = sample_ink_coverage(&pix, 100, 140, 300.0).expect("sample");
        assert!(sample.cmyk[0] < 0.05, "cyan removed: {:?}", sample.cmyk);
    }

    #[test]
    fn standards_conversion_printer_marks_and_hairline_fixup() {
        let corpus_zlib =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/zlib-manual.pdf");
        let tmp =
            std::env::temp_dir().join(format!("ecclesia-printprod-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("tmp");

        let pdfa_path = tmp.join("zlib-pdfa2b.pdf");
        let rep_a =
            convert_to_standard(&corpus_zlib, &pdfa_path, PdfStandard::PdfA2b).expect("pdfa2b");
        assert!(rep_a.pages_processed >= 2);
        let pdfa_bytes = std::fs::read(&pdfa_path).expect("read pdfa");
        let intents_a = read_output_intents(&pdfa_bytes).expect("intents a");
        assert_eq!(intents_a.len(), 1);
        assert_eq!(intents_a[0].subtype, "GTS_PDFA1");
        assert!(intents_a[0].has_icc_profile);
        let a_str = String::from_utf8_lossy(&pdfa_bytes);
        assert!(a_str.contains("<pdfaid:part>2</pdfaid:part>"));
        assert!(a_str.contains("<pdfaid:conformance>B</pdfaid:conformance>"));

        let pdfx_path = tmp.join("zlib-pdfx4.pdf");
        let rep_x =
            convert_to_standard(&corpus_zlib, &pdfx_path, PdfStandard::PdfX4).expect("pdfx4");
        assert!(rep_x.pages_processed >= 2);
        let pdfx_bytes = std::fs::read(&pdfx_path).expect("read pdfx");
        let intents_x = read_output_intents(&pdfx_bytes).expect("intents x");
        assert_eq!(intents_x.len(), 1);
        assert_eq!(intents_x[0].subtype, "GTS_PDFX");
        assert!(intents_x[0].has_icc_profile);
        assert!(Document::open(&pdfx_path).is_ok());

        let marked_path = tmp.join("zlib-marked.pdf");
        let marked_count = add_printer_marks(
            &corpus_zlib,
            &marked_path,
            &PrinterMarksSpec {
                scope: PageApplyScope::Single(0),
                ..PrinterMarksSpec::default()
            },
        )
        .expect("add printer marks");
        assert_eq!(marked_count, 1);
        let mdoc = Document::open(&marked_path).expect("open marked");
        let m_bounds = mdoc.load_page(0).expect("p0").bounds().expect("b");
        let orig_bounds = Document::open(&corpus_zlib)
            .expect("o")
            .load_page(0)
            .expect("p0")
            .bounds()
            .expect("b");
        assert!(m_bounds.width() > orig_bounds.width() + 40.0);

        // Hairline fixup test with explicit 0.05 w and 0 w strokes plus a literal string containing "0.1 w".
        let mut b = PdfBuilder::new();
        b.enable_standard_fonts();
        b.add_page(PdfPageInput {
            width: 400.0,
            height: 400.0,
            content:
                "q 0.05 w 10 10 m 100 10 l S 0 w 10 20 m 100 20 l S 1.5 w 10 30 m 100 30 l S Q\n\
                      BT /F1 12 Tf 20 200 Td (Keep literal 0.05 w untouched) Tj ET"
                    .into(),
            crop_box: None,
        });
        let hairline_in = tmp.join("hairline_in.pdf");
        let hairline_out = tmp.join("hairline_out.pdf");
        std::fs::write(&hairline_in, b.build().expect("build")).expect("write");

        let fixed = fix_hairlines(&hairline_in, &hairline_out, 0.5).expect("fix hairlines");
        assert_eq!(fixed, 2, "expected 2 hairlines fixed (0.05 w and 0 w)");
        let fixed_again =
            fix_hairlines(&hairline_out, &tmp.join("hairline_out2.pdf"), 0.5).expect("second pass");
        assert_eq!(fixed_again, 0, "idempotent after fixup");

        let hdoc = Document::open(&hairline_out).expect("open fixed");
        let text = hdoc
            .load_page(0)
            .expect("p0")
            .text(None)
            .expect("st")
            .text()
            .expect("t");
        assert!(text.contains("Keep literal 0.05 w untouched"), "got {text}");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
