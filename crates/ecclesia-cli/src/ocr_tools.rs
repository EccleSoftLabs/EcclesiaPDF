//! Bridges `ecclesia-features` (O.4 OCR, A.24 XFDF, A.28 W3C annotations, DjVu conversion) and
//! `ecclesia-core` ebook-to-PDF conversion into `ecclesia-core`'s [`ToolRegistry`].

use std::path::Path;
use std::str::FromStr;

use ecclesia_core::annot::{page_annotations, page_replies};
use ecclesia_core::bilevel_codecs::MaskCodec;
use ecclesia_core::create_pdf::PageOrientation;
use ecclesia_core::ebook_pdf::{EbookPdfOptions, convert_ebook_to_pdf_file};
use ecclesia_core::export_doc::PdfPaperSize;
use ecclesia_core::page_ops::PdfDocError;
use ecclesia_core::tools::builtin::{encode_base64, parse_page_spec_1based};
use ecclesia_core::tools::{ToolCapability, ToolContext, ToolError, ToolRegistry, ToolSpec};
use ecclesia_features::annotate::{w3c, xfdf};
use ecclesia_features::djvu_convert::{
    DjvuConvertError, DjvuConvertOptions, DjvuConvertReport, DjvuOcrBackend, DjvuOcrMode,
    DjvuOutputFormat, DjvuPdfPreset, DpiTarget, EpubLayout, convert_djvu_file,
};
use ecclesia_features::ocr::{
    AutoOcrEngine, DeskewMode, DeterministicTestEngine, ExistingTextPolicy, OcrConfig, OcrEngine,
    PreprocessConfig, TesseractCliEngine, WindowsOcrEngine, ocr_pdf_file,
};
use ecclesia_mupdf::Document as MuDocument;
use serde_json::{Value, json};

/// Upper bound used when parsing 1-based page ranges before the target document is loaded.
/// Actual page-count bounds are enforced by the underlying DjVu and ebook converters.
const MAX_PAGE_RANGE_BOUND: usize = 100_000;

/// Returns `true` when `path` has a `.djvu` or `.djv` extension (case-insensitive).
pub(crate) fn is_djvu_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("djvu") || e.eq_ignore_ascii_case("djv"))
}

/// Parses a 1-based page specification like `"1-3,5"` into 0-based page indices.
pub(crate) fn parse_pages_1based_range(spec: &str) -> Result<Vec<usize>, ToolError> {
    parse_page_spec_1based(spec, MAX_PAGE_RANGE_BOUND)
}

/// Parses a 1-bit mask codec name (`jbig2`, `ccitt`, `flate`).
pub(crate) fn parse_mask_codec(raw: &str) -> Result<MaskCodec, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "jbig2" => Ok(MaskCodec::Jbig2),
        "ccitt" | "ccitt-g4" | "ccitt_g4" => Ok(MaskCodec::CcittG4),
        "flate" => Ok(MaskCodec::Flate),
        other => Err(format!(
            "unsupported mask codec '{other}' (expected jbig2, ccitt, or flate)"
        )),
    }
}

/// Parses a DPI target string (`native` or `72..=600`).
pub(crate) fn parse_dpi_target(raw: &str) -> Result<DpiTarget, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("native") {
        return Ok(DpiTarget::Native);
    }
    let dpi: u32 = trimmed
        .parse()
        .map_err(|_| format!("invalid dpi '{raw}' (expected native or 72..=600)"))?;
    if !(72..=600).contains(&dpi) {
        return Err(format!("dpi {dpi} out of range (expected 72..=600)"));
    }
    Ok(DpiTarget::Fixed(dpi))
}

/// Parses an OCR backend name and optional deterministic test text into [`DjvuOcrBackend`].
pub(crate) fn parse_djvu_ocr_backend(
    raw: &str,
    test_text: Option<&str>,
) -> Result<DjvuOcrBackend, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(DjvuOcrBackend::Auto),
        "tesseract" => Ok(DjvuOcrBackend::Tesseract),
        "windows" => Ok(DjvuOcrBackend::Windows),
        "test" => Ok(DjvuOcrBackend::Test(
            test_text.unwrap_or("OCR recognized text").to_owned(),
        )),
        other => Err(format!(
            "unsupported ocr engine '{other}' (expected auto, tesseract, windows, or test)"
        )),
    }
}

/// Parses a target paper size name (`a4`, `letter`, `legal`, `a3`, `a5`).
pub(crate) fn parse_paper_size(raw: &str) -> Result<PdfPaperSize, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "a4" => Ok(PdfPaperSize::A4),
        "letter" => Ok(PdfPaperSize::Letter),
        "legal" => Ok(PdfPaperSize::Legal),
        "a3" => Ok(PdfPaperSize::A3),
        "a5" => Ok(PdfPaperSize::Custom {
            width_pt: 419.53,
            height_pt: 595.28,
        }),
        other => Err(format!(
            "unsupported paper size '{other}' (expected a4, letter, legal, a3, or a5)"
        )),
    }
}

/// Parses a page orientation name (`portrait` or `landscape`).
pub(crate) fn parse_orientation(raw: &str) -> Result<PageOrientation, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "portrait" => Ok(PageOrientation::Portrait),
        "landscape" => Ok(PageOrientation::Landscape),
        other => Err(format!(
            "unsupported orientation '{other}' (expected portrait or landscape)"
        )),
    }
}

/// Serializes a [`DjvuConvertReport`] to a structured JSON object.
pub(crate) fn djvu_report_to_json(report: &DjvuConvertReport) -> Value {
    json!({
        "input": report.input.to_string_lossy(),
        "output": report.output.to_string_lossy(),
        "format": report.format.extension(),
        "total_pages": report.total_pages,
        "converted_pages": report.converted_pages,
        "pages_ocred": report.pages_ocred,
        "mrc_pages": report.mrc_pages,
        "input_bytes": report.input_bytes,
        "output_bytes": report.output_bytes,
        "elapsed_ms": report.elapsed_ms,
    })
}

/// Registers feature-backed implementations of `doc.ocr`, `annot.export` (XFDF/W3C/FDF/JSON),
/// `doc.djvu_convert`, and `doc.convert_to_pdf`.
pub fn register_feature_tools(registry: &mut ToolRegistry) {
    registry.register_fn(
        ToolSpec {
            name: "doc.ocr".to_owned(),
            description: "Run OCR on scanned PDF pages and write a searchable PDF with an invisible Tr 3 text layer.".to_owned(),
            input_schema: json!({
                "type": "object",
                "required": ["path", "output"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "minLength": 1 },
                    "output": { "type": "string", "minLength": 1 },
                    "languages": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 }
                    },
                    "dpi": { "type": "integer", "minimum": 72, "maximum": 1200 },
                    "deskew": { "type": "string", "enum": ["auto", "off"] },
                    "engine": { "type": "string", "enum": ["auto", "tesseract", "windows", "test"] },
                    "skip_existing_text": { "type": "boolean" },
                    "test_text": { "type": "string" }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["output", "page_count", "pages_ocred", "total_words"],
                "properties": {
                    "output": { "type": "string" },
                    "page_count": { "type": "integer" },
                    "pages_ocred": { "type": "integer" },
                    "total_words": { "type": "integer" },
                    "pages": { "type": "array" }
                }
            }),
            example_input: json!({
                "path": "tests/corpus/heavy-vector.pdf",
                "output": "out/searchable.pdf",
                "languages": ["eng"],
                "dpi": 300,
                "engine": "test"
            }),
            capability: ToolCapability::FileSystemWrite,
        },
        run_ocr_tool,
    );

    registry.register_fn(
        ToolSpec {
            name: "annot.export".to_owned(),
            description: "Export PDF annotations in json, fdf, xfdf, or w3c JSON-LD format.".to_owned(),
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "minLength": 1 },
                    "format": { "type": "string", "enum": ["json", "fdf", "xfdf", "w3c"] },
                    "output": { "type": "string", "minLength": 1 }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["format", "count"],
                "properties": {
                    "format": { "type": "string" },
                    "count": { "type": "integer" },
                    "output": { "type": ["string", "null"] },
                    "data": {}
                }
            }),
            example_input: json!({ "path": "tests/corpus/base14-outline-annot.pdf", "format": "xfdf" }),
            capability: ToolCapability::ReadOnly,
        },
        run_export_annots_tool,
    );

    registry.register_fn(
        ToolSpec {
            name: "doc.djvu_convert".to_owned(),
            description: "Convert a DjVu file (single-page, bundled, or indirect) to MRC PDF, EPUB 3, CBZ, TIFF, images, plain text, or Markdown with optional OCR.".to_owned(),
            input_schema: json!({
                "type": "object",
                "required": ["path", "output"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "minLength": 1 },
                    "output": { "type": "string", "minLength": 1 },
                    "format": {
                        "type": "string",
                        "enum": ["pdf", "epub", "cbz", "tiff", "tif", "png", "jpg", "jpeg", "webp", "txt", "text", "md", "markdown"]
                    },
                    "epub_layout": { "type": "string", "enum": ["fixed", "reflowable"] },
                    "preset": { "type": "string", "enum": ["ultra-small", "balanced", "high-clarity", "lossless"] },
                    "mask_codec": { "type": "string", "enum": ["jbig2", "ccitt", "ccitt-g4", "flate"] },
                    "dpi": { "type": ["integer", "string"] },
                    "quality": { "type": "integer", "minimum": 40, "maximum": 98 },
                    "pages": { "type": ["string", "array"] },
                    "ocr": { "type": "string", "enum": ["off", "missing", "force"] },
                    "languages": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 }
                    },
                    "ocr_engine": { "type": "string", "enum": ["auto", "tesseract", "windows", "test"] },
                    "test_text": { "type": "string" },
                    "preserve_bookmarks": { "type": "boolean" },
                    "preserve_links": { "type": "boolean" },
                    "preserve_text": { "type": "boolean" },
                    "threads": { "type": "integer", "minimum": 1, "maximum": 16 }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": [
                    "input",
                    "output",
                    "format",
                    "total_pages",
                    "converted_pages",
                    "pages_ocred",
                    "mrc_pages",
                    "input_bytes",
                    "output_bytes",
                    "elapsed_ms"
                ],
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string" },
                    "format": { "type": "string" },
                    "total_pages": { "type": "integer" },
                    "converted_pages": { "type": "integer" },
                    "pages_ocred": { "type": "integer" },
                    "mrc_pages": { "type": "integer" },
                    "input_bytes": { "type": "integer" },
                    "output_bytes": { "type": "integer" },
                    "elapsed_ms": { "type": "integer" }
                }
            }),
            example_input: json!({
                "path": "book.djvu",
                "output": "out/book.pdf",
                "format": "pdf",
                "preset": "balanced"
            }),
            capability: ToolCapability::FileSystemWrite,
        },
        run_djvu_convert_tool,
    );

    registry.register_fn(
        ToolSpec {
            name: "doc.convert_to_pdf".to_owned(),
            description: "Convert an ebook or document (EPUB, MOBI, PRC, FB2, XPS, OXPS, CBZ, SVG, or DjVu) into a vector-preserving PDF.".to_owned(),
            input_schema: json!({
                "type": "object",
                "required": ["path", "output"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "minLength": 1 },
                    "output": { "type": "string", "minLength": 1 },
                    "paper": { "type": "string", "enum": ["a4", "letter", "legal", "a3", "a5"] },
                    "orientation": { "type": "string", "enum": ["portrait", "landscape"] },
                    "margin_pt": { "type": "number", "minimum": 0 },
                    "font_size_pt": { "type": "number", "minimum": 6, "maximum": 48 },
                    "font_family": { "type": "string", "minLength": 1 },
                    "pages": { "type": ["string", "array"] }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["input", "output", "page_count", "input_bytes", "output_bytes", "outline_entries"],
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string" },
                    "page_count": { "type": "integer" },
                    "input_bytes": { "type": "integer" },
                    "output_bytes": { "type": "integer" },
                    "outline_entries": { "type": "integer" }
                }
            }),
            example_input: json!({
                "path": "book.epub",
                "output": "out/book.pdf",
                "paper": "a4",
                "orientation": "portrait"
            }),
            capability: ToolCapability::FileSystemWrite,
        },
        run_convert_to_pdf_tool,
    );
}

fn run_ocr_tool(ctx: &ToolContext, args: &Value) -> Result<Value, ToolError> {
    let input_raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_owned()))?;
    let output_raw = args
        .get("output")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'output'".to_owned()))?;

    let input = ctx.resolve_path(input_raw)?;
    let output = ctx.resolve_path(output_raw)?;

    let languages: Vec<String> = args
        .get("languages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["eng".to_owned()]);
    let dpi = args
        .get("dpi")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(300);
    let deskew = match args.get("deskew").and_then(Value::as_str) {
        Some("off") => DeskewMode::Disabled,
        _ => DeskewMode::Auto,
    };
    let existing_text = if args.get("skip_existing_text").and_then(Value::as_bool) == Some(true) {
        ExistingTextPolicy::SkipPagesWithText
    } else {
        ExistingTextPolicy::ForceAllPages
    };
    let config = OcrConfig {
        languages,
        dpi,
        preprocess: PreprocessConfig {
            deskew,
            ..Default::default()
        },
        existing_text,
        tessdata_dir: None,
    };

    let engine_name = args.get("engine").and_then(Value::as_str).unwrap_or("auto");
    let test_text = args
        .get("test_text")
        .and_then(Value::as_str)
        .unwrap_or("OCR recognized text");

    let report = match engine_name {
        "test" => {
            let engine = DeterministicTestEngine::with_text(test_text);
            run_ocr_with(&input, &output, &engine, &config)?
        }
        "tesseract" => {
            let engine = TesseractCliEngine::default();
            run_ocr_with(&input, &output, &engine, &config)?
        }
        "windows" => {
            let engine = WindowsOcrEngine::new();
            run_ocr_with(&input, &output, &engine, &config)?
        }
        "auto" => {
            let engine = AutoOcrEngine::default();
            run_ocr_with(&input, &output, &engine, &config)?
        }
        other => {
            return Err(ToolError::InvalidArguments(format!(
                "unknown ocr engine '{other}'"
            )));
        }
    };

    let pages: Vec<Value> = report
        .pages
        .iter()
        .map(|p| {
            json!({
                "page": p.page_index,
                "ocred": p.ocred,
                "words_placed": p.words_placed,
                "mean_confidence": p.mean_confidence,
                "skew_degrees": p.skew_degrees,
                "text": p.text,
            })
        })
        .collect();

    Ok(json!({
        "output": output.to_string_lossy(),
        "page_count": report.page_count,
        "pages_ocred": report.pages_ocred,
        "total_words": report.total_words,
        "pages": pages,
    }))
}

fn run_ocr_with(
    input: &Path,
    output: &Path,
    engine: &dyn OcrEngine,
    config: &OcrConfig,
) -> Result<ecclesia_features::ocr::OcrDocumentReport, ToolError> {
    ocr_pdf_file(input, output, engine, config).map_err(|err| ToolError::Execution(err.to_string()))
}

fn run_export_annots_tool(ctx: &ToolContext, args: &Value) -> Result<Value, ToolError> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_owned()))?;
    let path = ctx.resolve_path(raw_path)?;
    let doc = MuDocument::open(&path)?;
    let format = args.get("format").and_then(Value::as_str).unwrap_or("json");
    let count = doc.page_count()?;
    let mut all = Vec::new();
    let mut spaces = Vec::with_capacity(count);
    for page in 0..count {
        all.extend(page_annotations(&doc, page)?);
        all.extend(page_replies(&doc, page)?);
        if format == "xfdf" {
            let tx = doc.page_transform(page)?;
            spaces.push(xfdf::PageSpace::new(tx));
        }
    }

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("document.pdf");

    let (data_val, file_bytes) = match format {
        "json" => {
            let val = Value::Array(all.iter().map(|a| a.to_json()).collect());
            let bytes = serde_json::to_vec_pretty(&val)
                .map_err(|err| ToolError::Execution(err.to_string()))?;
            (val, bytes)
        }
        "fdf" => {
            let fdf = doc.to_fdf()?;
            (
                json!({ "fdf_base64": encode_base64(&fdf), "byte_len": fdf.len() }),
                fdf,
            )
        }
        "xfdf" => {
            let xml = xfdf::write(&all, &spaces, file_name);
            let bytes = xml.as_bytes().to_vec();
            (json!({ "xfdf": xml }), bytes)
        }
        "w3c" => {
            let val = w3c::write(&all, file_name, file_name);
            let bytes = serde_json::to_vec_pretty(&val)
                .map_err(|err| ToolError::Execution(err.to_string()))?;
            (val, bytes)
        }
        other => {
            return Err(ToolError::InvalidArguments(format!(
                "unsupported export format '{other}'"
            )));
        }
    };

    let output_path = if let Some(out) = args.get("output").and_then(Value::as_str) {
        let resolved = ctx.resolve_path(out)?;
        if let Some(parent) = resolved.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&resolved, &file_bytes)?;
        Some(resolved.to_string_lossy().into_owned())
    } else {
        None
    };

    Ok(json!({
        "format": format,
        "count": all.len(),
        "output": output_path,
        "data": data_val,
    }))
}

fn parse_pages_value(val: Option<&Value>) -> Result<Option<Vec<usize>>, ToolError> {
    let Some(val) = val else {
        return Ok(None);
    };
    if let Some(spec) = val.as_str() {
        return Ok(Some(parse_pages_1based_range(spec)?));
    }
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let idx = item
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| {
                    ToolError::InvalidArguments(
                        "pages array entries must be non-negative integers".to_owned(),
                    )
                })?;
            out.push(idx);
        }
        if out.is_empty() {
            return Err(ToolError::InvalidArguments(
                "pages array must not be empty".to_owned(),
            ));
        }
        return Ok(Some(out));
    }
    Err(ToolError::InvalidArguments(
        "'pages' must be a 1-based range string (e.g. \"1-3,5\") or an array of 0-based page indices"
            .to_owned(),
    ))
}

fn map_djvu_error(ctx: &ToolContext, input: &Path, err: DjvuConvertError) -> ToolError {
    match err {
        DjvuConvertError::InvalidOption(msg) => ToolError::InvalidArguments(msg),
        DjvuConvertError::PathTraversal(msg) => {
            if let Some(root) = ctx.root_dir.clone() {
                ToolError::PathDenied {
                    path: input.to_path_buf(),
                    root,
                }
            } else {
                ToolError::Execution(msg)
            }
        }
        DjvuConvertError::Io(io_err) => ToolError::Io(io_err),
        other => ToolError::Execution(other.to_string()),
    }
}

fn run_djvu_convert_tool(ctx: &ToolContext, args: &Value) -> Result<Value, ToolError> {
    let input_raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_owned()))?;
    let output_raw = args
        .get("output")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'output'".to_owned()))?;

    let input = ctx.resolve_path(input_raw)?;
    let output = ctx.resolve_path(output_raw)?;

    let format = match args.get("format").and_then(Value::as_str) {
        Some(raw) => DjvuOutputFormat::from_str(raw)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?,
        None => output
            .extension()
            .and_then(|e| e.to_str())
            .and_then(DjvuOutputFormat::from_extension)
            .unwrap_or(DjvuOutputFormat::Pdf),
    };

    let epub_layout = match args.get("epub_layout").and_then(Value::as_str) {
        Some(raw) => {
            EpubLayout::from_str(raw).map_err(|e| ToolError::InvalidArguments(e.to_string()))?
        }
        None => EpubLayout::Fixed,
    };

    let preset = match args.get("preset").and_then(Value::as_str) {
        Some(raw) => {
            DjvuPdfPreset::from_str(raw).map_err(|e| ToolError::InvalidArguments(e.to_string()))?
        }
        None => DjvuPdfPreset::Balanced,
    };

    let mask_codec = match args.get("mask_codec").and_then(Value::as_str) {
        Some(raw) => Some(parse_mask_codec(raw).map_err(ToolError::InvalidArguments)?),
        None => None,
    };

    let dpi = match args.get("dpi") {
        None => DpiTarget::Native,
        Some(val) => {
            if let Some(s) = val.as_str() {
                parse_dpi_target(s).map_err(ToolError::InvalidArguments)?
            } else if let Some(n) = val.as_u64().and_then(|v| u32::try_from(v).ok()) {
                if !(72..=600).contains(&n) {
                    return Err(ToolError::InvalidArguments(format!(
                        "dpi {n} out of range (expected 72..=600)"
                    )));
                }
                DpiTarget::Fixed(n)
            } else {
                return Err(ToolError::InvalidArguments(
                    "'dpi' must be \"native\" or an integer in 72..=600".to_owned(),
                ));
            }
        }
    };

    let jpeg_quality = match args.get("quality") {
        None => None,
        Some(val) => {
            let q = val
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .ok_or_else(|| {
                    ToolError::InvalidArguments("'quality' must be an integer in 40..=98".to_owned())
                })?;
            if !(40..=98).contains(&q) {
                return Err(ToolError::InvalidArguments(format!(
                    "quality {q} out of range (expected 40..=98)"
                )));
            }
            Some(q)
        }
    };

    let pages = parse_pages_value(args.get("pages"))?;

    let ocr_mode = match args.get("ocr").and_then(Value::as_str) {
        Some(raw) => {
            DjvuOcrMode::from_str(raw).map_err(|e| ToolError::InvalidArguments(e.to_string()))?
        }
        None => DjvuOcrMode::Off,
    };

    let ocr_languages: Vec<String> = args
        .get("languages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .flat_map(|s| s.split([',', '+']))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["eng".to_owned()]);

    let test_text = args.get("test_text").and_then(Value::as_str);
    let ocr_backend = match args.get("ocr_engine").and_then(Value::as_str) {
        Some(raw) => {
            parse_djvu_ocr_backend(raw, test_text).map_err(ToolError::InvalidArguments)?
        }
        None => DjvuOcrBackend::Auto,
    };

    let preserve_bookmarks = args
        .get("preserve_bookmarks")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let preserve_links = args
        .get("preserve_links")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let preserve_text = args
        .get("preserve_text")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let threads = match args.get("threads") {
        None => None,
        Some(val) => {
            let n = val
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| {
                    ToolError::InvalidArguments(
                        "'threads' must be an integer in 1..=16".to_owned(),
                    )
                })?;
            if !(1..=16).contains(&n) {
                return Err(ToolError::InvalidArguments(format!(
                    "threads {n} out of range (expected 1..=16)"
                )));
            }
            Some(n)
        }
    };

    let options = DjvuConvertOptions {
        format,
        epub_layout,
        preset,
        mask_codec,
        dpi,
        jpeg_quality,
        pages,
        preserve_bookmarks,
        preserve_links,
        preserve_text,
        ocr_mode,
        ocr_languages,
        ocr_backend,
        ocr_tesseract_path: None,
        threads,
        allowed_root: ctx.root_dir.clone(),
    };

    let report = convert_djvu_file(&input, &output, &options, None, None)
        .map_err(|err| map_djvu_error(ctx, &input, err))?;
    Ok(djvu_report_to_json(&report))
}

fn run_convert_to_pdf_tool(ctx: &ToolContext, args: &Value) -> Result<Value, ToolError> {
    let input_raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_owned()))?;
    let output_raw = args
        .get("output")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments("missing 'output'".to_owned()))?;

    let input = ctx.resolve_path(input_raw)?;
    let output = ctx.resolve_path(output_raw)?;

    let paper = match args.get("paper").and_then(Value::as_str) {
        Some(raw) => parse_paper_size(raw).map_err(ToolError::InvalidArguments)?,
        None => PdfPaperSize::A4,
    };
    let orientation = match args.get("orientation").and_then(Value::as_str) {
        Some(raw) => parse_orientation(raw).map_err(ToolError::InvalidArguments)?,
        None => PageOrientation::Portrait,
    };
    let margin_pt = match args.get("margin_pt").and_then(Value::as_f64) {
        Some(m) if m.is_finite() && m >= 0.0 => m as f32,
        Some(_) => {
            return Err(ToolError::InvalidArguments(
                "'margin_pt' must be a finite number >= 0".to_owned(),
            ));
        }
        None => 54.0,
    };
    let font_size_pt = match args.get("font_size_pt").and_then(Value::as_f64) {
        Some(f) if f.is_finite() && (6.0..=48.0).contains(&f) => f as f32,
        Some(_) => {
            return Err(ToolError::InvalidArguments(
                "'font_size_pt' must be a finite number in 6..=48".to_owned(),
            ));
        }
        None => 11.0,
    };
    let font_family = args
        .get("font_family")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let pages = parse_pages_value(args.get("pages"))?;

    if is_djvu_path(&input) {
        let djvu_opts = DjvuConvertOptions {
            format: DjvuOutputFormat::Pdf,
            preset: DjvuPdfPreset::Balanced,
            pages,
            allowed_root: ctx.root_dir.clone(),
            ..DjvuConvertOptions::default()
        };
        let report = convert_djvu_file(&input, &output, &djvu_opts, None, None)
            .map_err(|err| map_djvu_error(ctx, &input, err))?;
        return Ok(json!({
            "input": report.input.to_string_lossy(),
            "output": report.output.to_string_lossy(),
            "page_count": report.converted_pages,
            "input_bytes": report.input_bytes,
            "output_bytes": report.output_bytes,
            "outline_entries": 0,
        }));
    }

    let ebook_opts = EbookPdfOptions {
        paper,
        orientation,
        margins_pt: [margin_pt, margin_pt, margin_pt, margin_pt],
        font_size_pt,
        font_family,
        pages,
    };
    let report = convert_ebook_to_pdf_file(&input, &output, &ebook_opts).map_err(|err| match err {
        PdfDocError::OutOfRange(msg) => ToolError::InvalidArguments(msg),
        other => ToolError::Execution(other.to_string()),
    })?;

    Ok(json!({
        "input": input.to_string_lossy(),
        "output": output.to_string_lossy(),
        "page_count": report.page_count,
        "input_bytes": report.input_bytes,
        "output_bytes": report.output_bytes,
        "outline_entries": report.outline_entries,
    }))
}
