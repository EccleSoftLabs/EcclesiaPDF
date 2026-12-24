//! Execution of every `ecclesiapdf-cli` subcommand (plan E.1, E.2, E.3, E.4).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Instant;

use ecclesia_features::dictionary::{
    DEFAULT_SEEK_BLOCK_BYTES, DEFAULT_SEEK_ZSTD_LEVEL, DictTrainingMode, EdpInstallOptions,
    EdpPayloadTransform, EdpReader, EdpWireCodec, OfflineMeaning, install_wire_pack,
    lookup_edp_dir,
};

use ecclesia_core::ebook_pdf::{
    EbookPdfOptions, convert_ebook_to_pdf_file, is_convertible_ebook_or_markup_ext,
};
use ecclesia_core::tools::builtin::parse_page_spec_1based;
use ecclesia_core::tools::control::{
    ControlCapability, ControlClient, ControlCommand, ControlEndpoint, ControlToken,
    DocumentControlHost, FrameCodec, LoopbackControlServer, LoopbackTransport, MockAppControlHost,
};
use ecclesia_core::tools::{ScriptFailurePolicy, ToolCall, ToolContext};
use ecclesia_features::djvu_convert::{
    DjvuConvertOptions, DjvuOcrMode, DjvuOutputFormat, DjvuPdfPreset, EpubLayout,
    convert_djvu_batch, convert_djvu_file, discover_djvu_inputs,
};
use ecclesia_mupdf::Document as MuDocument;
use serde_json::{Value, json};

use crate::args::{Command, ControlAction, HELP_TEXT, ParsedCli};
use crate::build_full_tool_registry;
use crate::dict_pack::{DictInputFormat, DictPackRequest, pack_dictionary};
use crate::error::{CliError, CliExit};
use crate::mcp;
use crate::ocr_tools::{
    djvu_report_to_json, is_djvu_path, parse_djvu_ocr_backend, parse_dpi_target, parse_mask_codec,
    parse_orientation, parse_pages_1based_range, parse_paper_size,
};

/// Executes a parsed CLI command, writing formatted text or JSON to `stdout`.
///
/// # Errors
///
/// Returns [`CliError`] with an appropriate exit code on usage, I/O, processing, or verification failure.
pub fn execute<W: Write>(cli: &ParsedCli, stdout: &mut W) -> Result<(), CliError> {
    match &cli.command {
        Command::Help => {
            if cli.json {
                write_json(stdout, &json!({ "help": HELP_TEXT }))?;
            } else {
                writeln!(stdout, "{HELP_TEXT}")?;
            }
            Ok(())
        }
        Command::Version => {
            let ver = env!("CARGO_PKG_VERSION");
            if cli.json {
                write_json(
                    stdout,
                    &json!({ "name": "ecclesiapdf-cli", "version": ver }),
                )?;
            } else {
                writeln!(stdout, "ecclesiapdf-cli {ver}")?;
            }
            Ok(())
        }
        Command::Info { input } => cmd_info(input, cli.json, stdout),
        Command::Text {
            input,
            pages,
            output,
        } => cmd_text(input, pages.as_deref(), output.as_deref(), cli.json, stdout),
        Command::Search {
            input,
            query,
            case_sensitive,
            whole_word,
            max_hits,
        } => cmd_search(
            input,
            query,
            *case_sensitive,
            *whole_word,
            *max_hits,
            cli.json,
            stdout,
        ),
        Command::Merge { inputs, output } => cmd_merge(inputs, output, cli.json, stdout),
        Command::Split {
            input,
            out_dir,
            ranges,
            prefix,
        } => cmd_split(input, out_dir, ranges, prefix.as_deref(), cli.json, stdout),
        Command::Compress {
            input,
            output,
            preset,
            linearize,
        } => cmd_compress(input, output, preset, *linearize, cli.json, stdout),
        Command::Ocr { .. } => cmd_ocr(&cli.command, cli.json, stdout),
        Command::Redact { .. } => cmd_redact(&cli.command, cli.json, stdout),
        Command::Export {
            input,
            format,
            output,
        } => cmd_export(input, format, output.as_deref(), cli.json, stdout),
        Command::Render { .. } => cmd_render(&cli.command, cli.json, stdout),
        Command::DjvuConvert { .. } => cmd_djvu_convert(&cli.command, cli.json, stdout),
        Command::ConvertPdf { .. } => cmd_convert_pdf(&cli.command, cli.json, stdout),
        Command::Run {
            target,
            json_arg,
            list,
            root,
        } => cmd_run(
            target.as_deref(),
            json_arg.as_deref(),
            *list,
            root.as_deref(),
            cli.json,
            stdout,
        ),
        Command::Mcp { root } => mcp::serve_stdio(root.clone()),
        Command::Control { action } => cmd_control(action, cli.json, stdout),
        Command::DictPack { .. } => cmd_dict_pack(&cli.command, cli.json, stdout),
        Command::DictInstall { .. } => cmd_dict_install(&cli.command, cli.json, stdout),
        Command::DictLookup { pack, word } => cmd_dict_lookup(pack, word, cli.json, stdout),
    }
}

fn write_json<W: Write>(stdout: &mut W, value: &Value) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value)?;
    writeln!(stdout, "{text}")?;
    Ok(())
}

fn path_str(path: &Path) -> Result<String, CliError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| CliError::usage("path is not valid UTF-8"))
}

fn cmd_info<W: Write>(input: &Path, json_out: bool, stdout: &mut W) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let res = reg.execute(&ctx, "doc.info", &json!({ "path": path_str(input)? }))?;
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(stdout, "File: {}", res["path"].as_str().unwrap_or(""))?;
    writeln!(stdout, "Pages: {}", res["page_count"])?;
    writeln!(stdout, "PDF: {}", res["is_pdf"])?;
    writeln!(stdout, "Outline entries: {}", res["outline_count"])?;
    writeln!(stdout, "Attachments: {}", res["attachment_count"])?;
    Ok(())
}

fn cmd_text<W: Write>(
    input: &Path,
    pages_spec: Option<&str>,
    output: Option<&Path>,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let mut args = json!({ "path": path_str(input)? });
    if let Some(spec) = pages_spec {
        let doc = MuDocument::open(input)?;
        let indices = parse_page_spec_1based(spec, doc.page_count()?)?;
        args["pages"] = json!(indices);
    }
    let res = reg.execute(&ctx, "doc.extract_text", &args)?;
    let full_text = res["full_text"].as_str().unwrap_or("");
    if let Some(out) = output {
        if let Some(parent) = out.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, full_text.as_bytes())?;
    }
    if json_out {
        return write_json(stdout, &res);
    }
    if output.is_none() {
        writeln!(stdout, "{full_text}")?;
    } else if let Some(out) = output {
        writeln!(stdout, "Wrote extracted text to {}", out.display())?;
    }
    Ok(())
}

fn cmd_search<W: Write>(
    input: &Path,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    max_hits: Option<usize>,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let mut args = json!({
        "path": path_str(input)?,
        "query": query,
        "case_sensitive": case_sensitive,
        "whole_word": whole_word,
    });
    if let Some(max) = max_hits {
        args["max_hits"] = json!(max);
    }
    let res = reg.execute(&ctx, "doc.search", &args)?;
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(stdout, "Found {} hit(s) for {:?}", res["total_hits"], query)?;
    if let Some(hits) = res["hits"].as_array() {
        for hit in hits {
            let page = hit["page"].as_u64().unwrap_or(0) + 1;
            let snippet = hit["snippet"].as_str().unwrap_or("");
            writeln!(stdout, "  p.{page}: {snippet}")?;
        }
    }
    Ok(())
}

fn cmd_merge<W: Write>(
    inputs: &[std::path::PathBuf],
    output: &Path,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let input_strs: Vec<String> = inputs
        .iter()
        .map(|p| path_str(p))
        .collect::<Result<_, _>>()?;
    let res = reg.execute(
        &ctx,
        "doc.merge",
        &json!({
            "inputs": input_strs,
            "output": path_str(output)?,
        }),
    )?;
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(
        stdout,
        "Merged {} pages into {} ({} bytes)",
        res["pages_written"],
        output.display(),
        res["bytes"]
    )?;
    Ok(())
}

fn cmd_split<W: Write>(
    input: &Path,
    out_dir: &Path,
    ranges: &[String],
    prefix: Option<&str>,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let mut args = json!({
        "path": path_str(input)?,
        "out_dir": path_str(out_dir)?,
    });
    if !ranges.is_empty() {
        args["ranges"] = json!(ranges);
    }
    if let Some(p) = prefix {
        args["prefix"] = json!(p);
    }
    let res = reg.execute(&ctx, "doc.split", &args)?;
    if json_out {
        return write_json(stdout, &res);
    }
    let count = res["files"].as_array().map_or(0, Vec::len);
    writeln!(
        stdout,
        "Split into {count} file(s) in {}",
        out_dir.display()
    )?;
    Ok(())
}

fn cmd_compress<W: Write>(
    input: &Path,
    output: &Path,
    preset: &str,
    linearize: bool,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let res = reg.execute(
        &ctx,
        "doc.compress",
        &json!({
            "path": path_str(input)?,
            "output": path_str(output)?,
            "preset": preset,
            "linearize": linearize,
        }),
    )?;
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(
        stdout,
        "Compressed {} -> {} ({} -> {} bytes, saved {})",
        input.display(),
        output.display(),
        res["bytes_before"],
        res["bytes_after"],
        res["saved_bytes"]
    )?;
    Ok(())
}

fn cmd_ocr<W: Write>(cmd: &Command, json_out: bool, stdout: &mut W) -> Result<(), CliError> {
    let Command::Ocr {
        input,
        output,
        languages,
        dpi,
        deskew,
        engine,
        skip_existing_text,
        test_text,
    } = cmd
    else {
        return Err(CliError::usage("expected ocr command"));
    };
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let mut args = json!({
        "path": path_str(input)?,
        "output": path_str(output)?,
        "languages": languages,
        "dpi": dpi,
        "deskew": deskew,
        "engine": engine,
        "skip_existing_text": skip_existing_text,
    });
    if let Some(text) = test_text {
        args["test_text"] = json!(text);
    }
    let res = reg.execute(&ctx, "doc.ocr", &args)?;
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(
        stdout,
        "OCR'd {}/{} page(s), placed {} word(s) -> {}",
        res["pages_ocred"],
        res["page_count"],
        res["total_words"],
        output.display()
    )?;
    Ok(())
}

fn cmd_redact<W: Write>(cmd: &Command, json_out: bool, stdout: &mut W) -> Result<(), CliError> {
    let Command::Redact {
        input,
        output,
        patterns,
        rects,
        case_sensitive,
        dpi,
    } = cmd
    else {
        return Err(CliError::usage("expected redact command"));
    };
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let parsed_rects: Vec<Value> = rects
        .iter()
        .map(|spec| parse_rect_spec(spec))
        .collect::<Result<_, _>>()?;
    let mut args = json!({
        "path": path_str(input)?,
        "output": path_str(output)?,
        "case_sensitive": case_sensitive,
        "dpi": dpi,
    });
    if !patterns.is_empty() {
        args["patterns"] = json!(patterns);
    }
    if !parsed_rects.is_empty() {
        args["rects"] = json!(parsed_rects);
    }
    let res = reg.execute(&ctx, "doc.redact", &args)?;
    if res["verified_clean"].as_bool() != Some(true) {
        return Err(CliError::new(
            CliExit::VerificationOrAuth,
            "redaction verification failed: target text still detectable",
        ));
    }
    if json_out {
        return write_json(stdout, &res);
    }
    writeln!(
        stdout,
        "Applied {} redaction(s) -> {} (verified clean)",
        res["redactions_applied"],
        output.display()
    )?;
    Ok(())
}

fn parse_rect_spec(spec: &str) -> Result<Value, CliError> {
    let (page_str, coords_str) = spec.split_once(':').ok_or_else(|| {
        CliError::usage(format!(
            "invalid --rect '{spec}' (expected page:x0,y0,x1,y1)"
        ))
    })?;
    let page: usize = page_str
        .trim()
        .parse()
        .map_err(|_| CliError::usage(format!("invalid page in --rect '{spec}'")))?;
    let nums: Vec<f64> = coords_str
        .split(',')
        .map(|s| {
            s.trim()
                .parse::<f64>()
                .map_err(|_| CliError::usage(format!("invalid coordinate in --rect '{spec}'")))
        })
        .collect::<Result<_, _>>()?;
    if nums.len() != 4 {
        return Err(CliError::usage(format!(
            "--rect '{spec}' must have 4 coordinates"
        )));
    }
    Ok(json!({ "page": page, "rect": nums }))
}

fn cmd_export<W: Write>(
    input: &Path,
    format: &str,
    output: Option<&Path>,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    match format {
        "xfdf" | "fdf" | "w3c" | "json" => {
            let mut args = json!({
                "path": path_str(input)?,
                "format": format,
            });
            if let Some(out) = output {
                args["output"] = json!(path_str(out)?);
            }
            let res = reg.execute(&ctx, "annot.export", &args)?;
            if json_out {
                return write_json(stdout, &res);
            }
            if let Some(out) = output {
                writeln!(
                    stdout,
                    "Exported {} annotation(s) ({format}) -> {}",
                    res["count"],
                    out.display()
                )?;
            } else if format == "xfdf" {
                writeln!(stdout, "{}", res["data"]["xfdf"].as_str().unwrap_or(""))?;
            } else {
                write_json(stdout, &res["data"])?;
            }
            Ok(())
        }
        "markdown" => {
            let doc = MuDocument::open(input)?;
            let count = doc.page_count()?;
            let mut md = String::new();
            let title = input
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Document");
            let _ = writeln!(md, "# {title}\n");
            for page_idx in 0..count {
                let text = doc.load_page(page_idx)?.text(None)?.text()?;
                let _ = writeln!(md, "## Page {}\n\n{}\n", page_idx + 1, text.trim());
            }
            if let Some(out) = output {
                if let Some(parent) = out.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                fs::write(out, md.as_bytes())?;
            }
            if json_out {
                return write_json(
                    stdout,
                    &json!({
                        "format": "markdown",
                        "page_count": count,
                        "output": output.map(|p| p.to_string_lossy().into_owned()),
                        "markdown": md,
                    }),
                );
            }
            if let Some(out) = output {
                writeln!(
                    stdout,
                    "Exported Markdown ({count} pages) -> {}",
                    out.display()
                )?;
            } else {
                write!(stdout, "{md}")?;
            }
            Ok(())
        }
        "flattened" => {
            let out = output.ok_or_else(|| {
                CliError::usage("export --format flattened requires -o <output.pdf>")
            })?;
            let res = reg.execute(
                &ctx,
                "doc.save",
                &json!({
                    "path": path_str(input)?,
                    "output": path_str(out)?,
                    "flatten": true,
                }),
            )?;
            if json_out {
                return write_json(stdout, &res);
            }
            writeln!(stdout, "Saved flattened PDF -> {}", out.display())?;
            Ok(())
        }
        other => Err(CliError::usage(format!(
            "unsupported export format '{other}' (expected xfdf, fdf, w3c, json, markdown, or flattened)"
        ))),
    }
}

fn cmd_render<W: Write>(cmd: &Command, json_out: bool, stdout: &mut W) -> Result<(), CliError> {
    let Command::Render {
        input,
        page,
        output,
        dpi,
        width,
        transparent,
    } = cmd
    else {
        return Err(CliError::usage("expected render command"));
    };
    let reg = build_full_tool_registry();
    let ctx = ToolContext::default();
    let mut args = json!({
        "path": path_str(input)?,
        "page": page,
        "transparent": transparent,
    });
    if let Some(d) = dpi {
        args["dpi"] = json!(d);
    }
    if let Some(w) = width {
        args["width"] = json!(w);
    }
    if let Some(out) = output {
        args["output"] = json!(path_str(out)?);
    }
    let res = reg.execute(&ctx, "page.render", &args)?;
    if json_out {
        return write_json(stdout, &res);
    }
    if let Some(out) = output {
        writeln!(
            stdout,
            "Rendered page {} ({}x{}, {} bytes) -> {}",
            page,
            res["width"],
            res["height"],
            res["bytes"],
            out.display()
        )?;
    } else {
        writeln!(
            stdout,
            "Rendered page {} ({}x{}, {} bytes base64 PNG)",
            page, res["width"], res["height"], res["bytes"]
        )?;
    }
    Ok(())
}

fn cmd_djvu_convert<W: Write>(
    cmd: &Command,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let Command::DjvuConvert {
        inputs,
        output,
        out_dir,
        format,
        epub_layout,
        preset,
        mask_codec,
        dpi,
        quality,
        pages,
        ocr,
        languages,
        ocr_engine,
        test_text,
        preserve_bookmarks,
        preserve_links,
        preserve_text,
        threads,
        recursive,
    } = cmd
    else {
        return Err(CliError::usage("expected djvu-convert command"));
    };

    let parsed_epub_layout =
        EpubLayout::from_str(epub_layout).map_err(|e| CliError::usage(e.to_string()))?;
    let parsed_preset =
        DjvuPdfPreset::from_str(preset).map_err(|e| CliError::usage(e.to_string()))?;
    let parsed_mask_codec = match mask_codec.as_deref() {
        Some(raw) => Some(parse_mask_codec(raw).map_err(CliError::usage)?),
        None => None,
    };
    let parsed_dpi = parse_dpi_target(dpi).map_err(CliError::usage)?;
    let parsed_pages = match pages.as_deref() {
        Some(spec) => Some(parse_pages_1based_range(spec)?),
        None => None,
    };
    let parsed_ocr_mode = DjvuOcrMode::from_str(ocr).map_err(|e| CliError::usage(e.to_string()))?;
    let parsed_ocr_backend =
        parse_djvu_ocr_backend(ocr_engine, test_text.as_deref()).map_err(CliError::usage)?;

    if let Some(out_path) = output {
        if inputs.len() > 1 {
            return Err(CliError::usage(
                "djvu-convert with multiple inputs requires --out-dir <dir> instead of -o <output>",
            ));
        }
        let input = inputs
            .first()
            .ok_or_else(|| CliError::usage("djvu-convert requires at least one <input>"))?;
        if input.is_dir() {
            return Err(CliError::usage(
                "djvu-convert with a directory input requires --out-dir <dir> instead of -o <output>",
            ));
        }

        let resolved_format = match format.as_deref() {
            Some(raw) => {
                DjvuOutputFormat::from_str(raw).map_err(|e| CliError::usage(e.to_string()))?
            }
            None => out_path
                .extension()
                .and_then(|e| e.to_str())
                .and_then(DjvuOutputFormat::from_extension)
                .unwrap_or(DjvuOutputFormat::Pdf),
        };

        let opts = DjvuConvertOptions {
            format: resolved_format,
            epub_layout: parsed_epub_layout,
            preset: parsed_preset,
            mask_codec: parsed_mask_codec,
            dpi: parsed_dpi,
            jpeg_quality: *quality,
            pages: parsed_pages,
            preserve_bookmarks: *preserve_bookmarks,
            preserve_links: *preserve_links,
            preserve_text: *preserve_text,
            ocr_mode: parsed_ocr_mode,
            ocr_languages: languages.clone(),
            ocr_backend: parsed_ocr_backend,
            ocr_tesseract_path: None,
            threads: *threads,
            allowed_root: None,
        };

        let report = convert_djvu_file(input, out_path, &opts, None, None)?;
        if json_out {
            return write_json(stdout, &djvu_report_to_json(&report));
        }
        if report.pages_ocred > 0 {
            writeln!(
                stdout,
                "Converted {} -> {} ({}, {}/{} page(s), {} OCR'd, {} bytes, {} ms)",
                report.input.display(),
                report.output.display(),
                report.format.label(),
                report.converted_pages,
                report.total_pages,
                report.pages_ocred,
                report.output_bytes,
                report.elapsed_ms,
            )?;
        } else {
            writeln!(
                stdout,
                "Converted {} -> {} ({}, {}/{} page(s), {} bytes, {} ms)",
                report.input.display(),
                report.output.display(),
                report.format.label(),
                report.converted_pages,
                report.total_pages,
                report.output_bytes,
                report.elapsed_ms,
            )?;
        }
        return Ok(());
    }

    let dir = out_dir
        .as_deref()
        .ok_or_else(|| CliError::usage("djvu-convert requires -o <output> or --out-dir <dir>"))?;
    let resolved_format = match format.as_deref() {
        Some(raw) => DjvuOutputFormat::from_str(raw).map_err(|e| CliError::usage(e.to_string()))?,
        None => DjvuOutputFormat::Pdf,
    };
    let opts = DjvuConvertOptions {
        format: resolved_format,
        epub_layout: parsed_epub_layout,
        preset: parsed_preset,
        mask_codec: parsed_mask_codec,
        dpi: parsed_dpi,
        jpeg_quality: *quality,
        pages: parsed_pages,
        preserve_bookmarks: *preserve_bookmarks,
        preserve_links: *preserve_links,
        preserve_text: *preserve_text,
        ocr_mode: parsed_ocr_mode,
        ocr_languages: languages.clone(),
        ocr_backend: parsed_ocr_backend,
        ocr_tesseract_path: None,
        threads: *threads,
        allowed_root: None,
    };

    let batch = convert_djvu_batch(inputs, dir, *recursive, &opts, None, None)?;
    if json_out {
        let outcomes: Vec<Value> = batch
            .outcomes
            .iter()
            .map(|o| {
                json!({
                    "input": o.input.to_string_lossy(),
                    "output": o.output.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "report": o.report.as_ref().map(djvu_report_to_json),
                    "error": o.error,
                })
            })
            .collect();
        write_json(
            stdout,
            &json!({
                "ok": batch.failed == 0,
                "out_dir": dir.to_string_lossy(),
                "format": resolved_format.extension(),
                "succeeded": batch.succeeded,
                "failed": batch.failed,
                "outcomes": outcomes,
            }),
        )?;
    } else {
        writeln!(
            stdout,
            "Converted {} DjVu file(s) ({} failed) -> {}",
            batch.succeeded,
            batch.failed,
            dir.display()
        )?;
        for outcome in &batch.outcomes {
            if let Some(err) = &outcome.error {
                writeln!(stdout, "  FAILED {}: {err}", outcome.input.display())?;
            }
        }
    }

    if batch.failed > 0 {
        return Err(CliError::processing(format!(
            "{} of {} DjVu file(s) failed to convert",
            batch.failed,
            batch.outcomes.len()
        )));
    }
    Ok(())
}

struct ConvertedPdfMetrics {
    page_count: usize,
    input_bytes: u64,
    output_bytes: u64,
    outline_entries: usize,
}

fn convert_single_to_pdf(
    input: &Path,
    output: &Path,
    ebook_opts: &EbookPdfOptions,
) -> Result<ConvertedPdfMetrics, CliError> {
    if is_djvu_path(input) {
        let djvu_opts = DjvuConvertOptions {
            format: DjvuOutputFormat::Pdf,
            preset: DjvuPdfPreset::Balanced,
            pages: ebook_opts.pages.clone(),
            ..DjvuConvertOptions::default()
        };
        let report = convert_djvu_file(input, output, &djvu_opts, None, None)?;
        Ok(ConvertedPdfMetrics {
            page_count: report.converted_pages,
            input_bytes: report.input_bytes,
            output_bytes: report.output_bytes,
            outline_entries: 0,
        })
    } else {
        let report = convert_ebook_to_pdf_file(input, output, ebook_opts)?;
        Ok(ConvertedPdfMetrics {
            page_count: report.page_count,
            input_bytes: report.input_bytes,
            output_bytes: report.output_bytes,
            outline_entries: report.outline_entries,
        })
    }
}

fn collect_ebook_files_in_dir(
    dir: &Path,
    recursive: bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), CliError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if recursive {
                collect_ebook_files_in_dir(&path, true, out)?;
            }
        } else if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(is_convertible_ebook_or_markup_ext)
        {
            out.push(path);
        }
    }
    Ok(())
}

fn discover_convert_pdf_inputs(
    inputs: &[PathBuf],
    recursive: bool,
) -> Result<Vec<PathBuf>, CliError> {
    let mut candidates = Vec::new();
    let mut dir_inputs = Vec::new();
    let mut djvu_file_inputs = Vec::new();

    for input in inputs {
        let meta = fs::metadata(input)?;
        if meta.is_dir() {
            collect_ebook_files_in_dir(input, recursive, &mut candidates)?;
            dir_inputs.push(input.clone());
        } else if meta.is_file() {
            if is_djvu_path(input) {
                djvu_file_inputs.push(input.clone());
            } else {
                candidates.push(input.clone());
            }
        }
    }

    if !dir_inputs.is_empty() || !djvu_file_inputs.is_empty() {
        let mut djvu_roots = dir_inputs;
        djvu_roots.extend(djvu_file_inputs);
        let djvu_discovered = discover_djvu_inputs(&djvu_roots, recursive)?;
        candidates.extend(djvu_discovered);
    }

    candidates.sort();
    let mut seen = HashSet::new();
    let mut unique = Vec::with_capacity(candidates.len());
    for path in candidates {
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen.insert(key) {
            unique.push(path);
        }
    }
    Ok(unique)
}

fn allocate_pdf_output_path(
    out_dir: &Path,
    input: &Path,
    used_names: &mut HashSet<String>,
) -> PathBuf {
    let base_stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let mut suffix = 1usize;
    loop {
        let candidate = if suffix == 1 {
            format!("{base_stem}.pdf")
        } else {
            format!("{base_stem}-{suffix}.pdf")
        };
        if used_names.insert(candidate.to_ascii_lowercase()) {
            return out_dir.join(candidate);
        }
        suffix += 1;
    }
}

fn cmd_convert_pdf<W: Write>(
    cmd: &Command,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let Command::ConvertPdf {
        inputs,
        output,
        out_dir,
        paper,
        orientation,
        margin,
        font_size,
        font_family,
        pages,
        recursive,
    } = cmd
    else {
        return Err(CliError::usage("expected convert-pdf command"));
    };

    let parsed_paper = parse_paper_size(paper).map_err(CliError::usage)?;
    let parsed_orientation = parse_orientation(orientation).map_err(CliError::usage)?;
    let parsed_pages = match pages.as_deref() {
        Some(spec) => Some(parse_pages_1based_range(spec)?),
        None => None,
    };

    let ebook_opts = EbookPdfOptions {
        paper: parsed_paper,
        orientation: parsed_orientation,
        margins_pt: [*margin, *margin, *margin, *margin],
        font_size_pt: *font_size,
        font_family: font_family.clone(),
        pages: parsed_pages,
    };

    if let Some(out_path) = output {
        if inputs.len() > 1 {
            return Err(CliError::usage(
                "convert-pdf with multiple inputs requires --out-dir <dir> instead of -o <output>",
            ));
        }
        let input = inputs
            .first()
            .ok_or_else(|| CliError::usage("convert-pdf requires at least one <input>"))?;
        if input.is_dir() {
            return Err(CliError::usage(
                "convert-pdf with a directory input requires --out-dir <dir> instead of -o <output>",
            ));
        }
        let metrics = convert_single_to_pdf(input, out_path, &ebook_opts)?;
        if json_out {
            return write_json(
                stdout,
                &json!({
                    "input": input.to_string_lossy(),
                    "output": out_path.to_string_lossy(),
                    "page_count": metrics.page_count,
                    "input_bytes": metrics.input_bytes,
                    "output_bytes": metrics.output_bytes,
                    "outline_entries": metrics.outline_entries,
                }),
            );
        }
        writeln!(
            stdout,
            "Converted {} -> {} ({} page(s), {} bytes, {} outline entries)",
            input.display(),
            out_path.display(),
            metrics.page_count,
            metrics.output_bytes,
            metrics.outline_entries,
        )?;
        return Ok(());
    }

    let dir = out_dir
        .as_deref()
        .ok_or_else(|| CliError::usage("convert-pdf requires -o <output> or --out-dir <dir>"))?;
    let discovered = discover_convert_pdf_inputs(inputs, *recursive)?;
    fs::create_dir_all(dir)?;

    let mut used_names = HashSet::new();
    let mut outcomes = Vec::with_capacity(discovered.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;

    for input_path in discovered {
        let out_path = allocate_pdf_output_path(dir, &input_path, &mut used_names);
        match convert_single_to_pdf(&input_path, &out_path, &ebook_opts) {
            Ok(metrics) => {
                succeeded += 1;
                outcomes.push(json!({
                    "input": input_path.to_string_lossy(),
                    "output": out_path.to_string_lossy(),
                    "page_count": metrics.page_count,
                    "input_bytes": metrics.input_bytes,
                    "output_bytes": metrics.output_bytes,
                    "outline_entries": metrics.outline_entries,
                    "error": Value::Null,
                }));
            }
            Err(err) => {
                failed += 1;
                outcomes.push(json!({
                    "input": input_path.to_string_lossy(),
                    "output": Value::Null,
                    "page_count": Value::Null,
                    "input_bytes": Value::Null,
                    "output_bytes": Value::Null,
                    "outline_entries": Value::Null,
                    "error": err.message,
                }));
            }
        }
    }

    if json_out {
        write_json(
            stdout,
            &json!({
                "ok": failed == 0,
                "out_dir": dir.to_string_lossy(),
                "succeeded": succeeded,
                "failed": failed,
                "outcomes": outcomes,
            }),
        )?;
    } else {
        writeln!(
            stdout,
            "Converted {} file(s) ({} failed) -> {}",
            succeeded,
            failed,
            dir.display()
        )?;
        for outcome in &outcomes {
            if let Some(err) = outcome["error"].as_str() {
                writeln!(
                    stdout,
                    "  FAILED {}: {err}",
                    outcome["input"].as_str().unwrap_or("")
                )?;
            }
        }
    }

    if failed > 0 {
        return Err(CliError::processing(format!(
            "{failed} of {} file(s) failed to convert",
            outcomes.len()
        )));
    }
    Ok(())
}

fn cmd_run<W: Write>(
    target: Option<&str>,
    json_arg: Option<&str>,
    list: bool,
    root: Option<&Path>,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let reg = build_full_tool_registry();
    if list {
        let specs: Vec<Value> = reg
            .specs()
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "input_schema": s.input_schema,
                    "output_schema": s.output_schema,
                    "example_input": s.example_input,
                })
            })
            .collect();
        if json_out {
            return write_json(stdout, &json!({ "tools": specs }));
        }
        for spec in reg.specs() {
            writeln!(stdout, "{:<18} {}", spec.name, spec.description)?;
        }
        return Ok(());
    }

    let ctx = match root {
        Some(r) => ToolContext::with_root(r)?,
        None => ToolContext::new(),
    };

    let target = target.ok_or_else(|| CliError::usage("run requires a tool name or JSON file"))?;
    let target_path = Path::new(target);
    if target_path.exists() && json_arg.is_none() {
        let raw = fs::read_to_string(target_path)?;
        let val: Value = serde_json::from_str(&raw)?;
        if let Some(arr) = val.as_array() {
            let calls: Vec<ToolCall> = arr
                .iter()
                .map(ToolCall::from_value)
                .collect::<Result<_, _>>()?;
            let results = reg.execute_script(&ctx, &calls, ScriptFailurePolicy::StopOnError);
            let all_ok = results.iter().all(|r| r.ok);
            let payload = json!({
                "ok": all_ok,
                "results": results.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
            });
            write_json(stdout, &payload)?;
            if !all_ok {
                return Err(CliError::processing("one or more script steps failed"));
            }
            return Ok(());
        }
        let call = ToolCall::from_value(&val)?;
        let out = reg.execute(&ctx, &call.tool, &call.arguments)?;
        return write_json(stdout, &out);
    }

    let args: Value = match json_arg {
        Some(raw) => serde_json::from_str(raw)?,
        None => json!({}),
    };
    let out = reg.execute(&ctx, target, &args)?;
    write_json(stdout, &out)
}

fn parse_codec(raw: &str) -> Result<FrameCodec, CliError> {
    match raw {
        "ndjson" => Ok(FrameCodec::Ndjson),
        "length" | "length-prefixed" => Ok(FrameCodec::LengthPrefixed),
        other => Err(CliError::usage(format!(
            "invalid --codec '{other}' (expected ndjson or length)"
        ))),
    }
}

fn cmd_control<W: Write>(
    action: &ControlAction,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    match action {
        ControlAction::Serve {
            endpoint,
            token_file,
            codec,
            max_requests,
            mock,
        } => {
            let codec = parse_codec(codec)?;
            let ControlEndpoint::Tcp(addr) = ControlEndpoint::parse(endpoint)? else {
                return Err(CliError::usage(
                    "control serve currently supports tcp://127.0.0.1:<port> loopback endpoints",
                ));
            };
            let token = ControlToken::generate(ControlCapability::all());
            let server = LoopbackControlServer::bind(addr, vec![token.clone()], codec)?;
            let bound = server.addr();
            let ep_str = format!("tcp://{bound}");
            if let Some(tf) = token_file {
                token.write_token_file(tf, &ep_str)?;
            }
            if json_out {
                write_json(
                    stdout,
                    &json!({
                        "listening": ep_str,
                        "token_file": token_file.as_ref().map(|p| p.to_string_lossy().into_owned()),
                        "token": if token_file.is_none() { Some(token.as_str()) } else { None },
                    }),
                )?;
            } else {
                writeln!(stdout, "Control server listening on {ep_str}")?;
            }
            stdout.flush()?;

            if *mock {
                let mut host = MockAppControlHost::default();
                server.serve(&mut host, *max_requests)?;
            } else {
                let reg = build_full_tool_registry();
                let ctx = ToolContext::default();
                let mut host = DocumentControlHost::new(reg, ctx);
                server.serve(&mut host, *max_requests)?;
            }
            Ok(())
        }
        ControlAction::Send {
            endpoint,
            token,
            token_file,
            codec,
            command_json,
        } => {
            let codec = parse_codec(codec)?;
            let (ep_str, tok_str) = match (endpoint, token, token_file) {
                (Some(e), Some(t), _) => (e.clone(), t.clone()),
                (_, _, Some(tf)) => ControlToken::read_token_file(tf)?,
                _ => {
                    return Err(CliError::usage(
                        "provide --token-file <path> or both --endpoint and --token",
                    ));
                }
            };
            let cmd_val: Value = serde_json::from_str(command_json)?;
            let cmd =
                ControlCommand::from_json(&cmd_val).map_err(|e| CliError::usage(e.to_string()))?;
            let ControlEndpoint::Tcp(addr) = ControlEndpoint::parse(&ep_str)? else {
                return Err(CliError::usage(
                    "control send currently supports tcp://127.0.0.1:<port> loopback endpoints",
                ));
            };
            let mut client = ControlClient::new(LoopbackTransport::new(addr, codec), tok_str);
            let resp = client.send(cmd)?;
            if !resp.ok {
                let exit = match resp.error.as_ref().map(|e| e.code) {
                    Some(
                        ecclesia_core::tools::control::ControlErrorCode::Unauthorized
                        | ecclesia_core::tools::control::ControlErrorCode::Forbidden,
                    ) => CliExit::VerificationOrAuth,
                    _ => CliExit::Processing,
                };
                return Err(CliError::new(
                    exit,
                    resp.error
                        .map_or_else(|| "control command failed".to_owned(), |e| e.to_string()),
                ));
            }
            if json_out {
                write_json(stdout, &resp.to_json())?;
            } else {
                write_json(stdout, &resp.result)?;
            }
            Ok(())
        }
    }
}

fn cmd_dict_pack<W: Write>(cmd: &Command, json_out: bool, stdout: &mut W) -> Result<(), CliError> {
    let Command::DictPack {
        input,
        format,
        output,
        id,
        title,
        language,
        license,
        source_url,
        wire_codec,
        level,
        transform,
    } = cmd
    else {
        return Err(CliError::usage("expected dict-pack command"));
    };

    let parsed_format = DictInputFormat::from_str(format)?;
    let codec = match wire_codec.as_str() {
        "brotli" => EdpWireCodec::Brotli,
        "zstd" => EdpWireCodec::Zstd,
        "raw" => EdpWireCodec::Uncompressed,
        other => {
            return Err(CliError::usage(format!(
                "invalid --wire-codec '{other}' (expected brotli, zstd, or raw)"
            )));
        }
    };
    let parsed_transform = match transform.as_str() {
        "none" => EdpPayloadTransform::None,
        "word-table" => EdpPayloadTransform::EnglishWordTable,
        other => {
            return Err(CliError::usage(format!(
                "invalid --transform '{other}' (expected none or word-table)"
            )));
        }
    };

    let started = Instant::now();
    let report = pack_dictionary(&DictPackRequest {
        input: input.clone(),
        format: parsed_format,
        output: output.clone(),
        id: id.clone(),
        title: title.clone(),
        language: language.clone(),
        license: license.clone(),
        source_url: source_url.clone(),
        wire_codec: codec,
        compression_level: *level,
        transform: parsed_transform,
    })?;
    let elapsed_ms = started.elapsed().as_millis();

    if json_out {
        return write_json(
            stdout,
            &json!({
                "id": id,
                "title": title,
                "language": language,
                "license": license,
                "source_url": source_url,
                "format": report.format_name,
                "wire_codec": report.wire_codec,
                "wire_path": report.wire_path.to_string_lossy(),
                "wire_bytes": report.stats.wire_bytes,
                "uncompressed_bytes": report.stats.uncompressed_bytes,
                "shard_count": report.stats.shard_count,
                "entry_count": report.stats.entry_count,
                "headword_count": report.stats.headword_count,
                "sha256_uncompressed": report.stats.sha256_uncompressed,
                "sha256_wire": report.stats.sha256_wire,
                "elapsed_ms": elapsed_ms,
            }),
        );
    }

    writeln!(
        stdout,
        "Packed {} ({}) -> {} ({} entries, {} headwords, {} -> {} bytes, {} ms)",
        id,
        report.format_name,
        report.wire_path.display(),
        report.stats.entry_count,
        report.stats.headword_count,
        report.stats.uncompressed_bytes,
        report.stats.wire_bytes,
        elapsed_ms
    )?;
    Ok(())
}

fn cmd_dict_install<W: Write>(
    cmd: &Command,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let Command::DictInstall {
        wire,
        dest,
        block_size,
        zstd_level,
        dict_mode,
    } = cmd
    else {
        return Err(CliError::usage("expected dict-install command"));
    };

    let options = EdpInstallOptions {
        block_target_bytes: block_size.unwrap_or(DEFAULT_SEEK_BLOCK_BYTES),
        zstd_level: zstd_level.unwrap_or(DEFAULT_SEEK_ZSTD_LEVEL),
        dict_training: if dict_mode == "off" {
            DictTrainingMode::Disabled
        } else {
            DictTrainingMode::default()
        },
    };

    let started = Instant::now();
    let stats = install_wire_pack(wire, dest, &options)?;
    let elapsed_ms = started.elapsed().as_millis();

    if json_out {
        return write_json(
            stdout,
            &json!({
                "wire": wire.to_string_lossy(),
                "dest": dest.to_string_lossy(),
                "wire_bytes": stats.wire_bytes,
                "installed_bytes": stats.installed_bytes,
                "entry_count": stats.entry_count,
                "headword_count": stats.headword_count,
                "block_count": stats.block_count,
                "index_count": stats.index_count,
                "dict_bytes": stats.dict_bytes,
                "sha256_uncompressed": stats.sha256_uncompressed,
                "elapsed_ms": elapsed_ms,
            }),
        );
    }

    writeln!(
        stdout,
        "Installed {} -> {} ({} entries, {} blocks, {} index keys, dict {} B, {} -> {} bytes, {} ms)",
        wire.display(),
        dest.display(),
        stats.entry_count,
        stats.block_count,
        stats.index_count,
        stats.dict_bytes,
        stats.wire_bytes,
        stats.installed_bytes,
        elapsed_ms
    )?;
    Ok(())
}

fn cmd_dict_lookup<W: Write>(
    pack: &Path,
    word: &str,
    json_out: bool,
    stdout: &mut W,
) -> Result<(), CliError> {
    let (meanings, open_us, lookup_us): (Vec<OfflineMeaning>, u128, u128) = if pack.is_dir() {
        let t0 = Instant::now();
        let hits = lookup_edp_dir(pack, word).map_err(|e| CliError::processing(e.to_string()))?;
        (hits, 0, t0.elapsed().as_micros())
    } else {
        let t_open = Instant::now();
        let mut reader = EdpReader::open(pack)?;
        let open_us = t_open.elapsed().as_micros();
        let t_lookup = Instant::now();
        let hits = reader.lookup(word)?;
        let lookup_us = t_lookup.elapsed().as_micros();
        (hits, open_us, lookup_us)
    };

    if json_out {
        let items: Vec<Value> = meanings
            .iter()
            .map(|m| {
                json!({
                    "headword": m.headword,
                    "part_of_speech": m.part_of_speech,
                    "definition": m.definition,
                    "etymology": m.etymology,
                    "example": m.example,
                    "synonyms": m.synonyms,
                    "antonyms": m.antonyms,
                    "phonetic": m.phonetic,
                    "phonetic_uk": m.phonetic_uk,
                    "dictionary_id": m.dictionary_id,
                    "dictionary": m.dictionary,
                    "tags": m.tags,
                    "license": m.license,
                })
            })
            .collect();
        return write_json(
            stdout,
            &json!({
                "word": word,
                "pack": pack.to_string_lossy(),
                "hit_count": meanings.len(),
                "open_us": open_us,
                "lookup_us": lookup_us,
                "meanings": items,
            }),
        );
    }

    writeln!(
        stdout,
        "Lookup {:?} in {}: {} hit(s) (open {} us, lookup {} us)",
        word,
        pack.display(),
        meanings.len(),
        open_us,
        lookup_us
    )?;
    for (idx, m) in meanings.iter().enumerate() {
        let pos = if m.part_of_speech.is_empty() {
            String::new()
        } else {
            format!(" [{}]", m.part_of_speech)
        };
        let ipa = if m.phonetic.is_empty() {
            String::new()
        } else {
            format!(" {}", m.phonetic)
        };
        writeln!(stdout, "  {}. {}{pos}{ipa}", idx + 1, m.headword)?;
        if !m.definition.is_empty() {
            writeln!(stdout, "     {}", m.definition)?;
        }
        if !m.etymology.is_empty() {
            writeln!(stdout, "     Etymology: {}", m.etymology)?;
        }
        if !m.example.is_empty() {
            let first_ex = m.example.lines().next().unwrap_or("");
            writeln!(stdout, "     Example: {first_ex}")?;
        }
        if !m.synonyms.is_empty() {
            let syns: Vec<&str> = m.synonyms.lines().take(8).collect();
            writeln!(stdout, "     Synonyms: {}", syns.join(", "))?;
        }
        if !m.tags.is_empty() {
            writeln!(stdout, "     Tags: {}", m.tags.join(", "))?;
        }
    }
    Ok(())
}
