//! Zero-dependency typed CLI argument parser for `ecclesiapdf-cli` (plan E.1).

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::CliError;

/// Parsed CLI invocation including global flags and subcommand payload.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCli {
    /// Emit machine-readable JSON on stdout (`--json`).
    pub json: bool,
    /// Subcommand to execute.
    pub command: Command,
}

/// All subcommands supported by `ecclesiapdf-cli`.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Show top-level usage help.
    Help,
    /// Show version information.
    Version,
    /// Inspect PDF/document metadata (`info <input>`).
    Info {
        /// Input document path.
        input: PathBuf,
    },
    /// Extract plain text (`text <input>` or `extract-text <input>`).
    Text {
        /// Input document path.
        input: PathBuf,
        /// Optional 1-based page selection (e.g. `"1-3,5"`).
        pages: Option<String>,
        /// Optional output text file path.
        output: Option<PathBuf>,
    },
    /// Search document text (`search <input> <query>`).
    Search {
        /// Input document path.
        input: PathBuf,
        /// Search query string.
        query: String,
        /// Match exact letter case.
        case_sensitive: bool,
        /// Match whole words only.
        whole_word: bool,
        /// Maximum number of hits to return.
        max_hits: Option<usize>,
    },
    /// Merge multiple documents into one PDF (`merge <inputs>... -o <output>`).
    Merge {
        /// Ordered list of input documents.
        inputs: Vec<PathBuf>,
        /// Output PDF path.
        output: PathBuf,
    },
    /// Split a document into individual or ranged PDFs (`split <input> --out-dir <dir>`).
    Split {
        /// Input document path.
        input: PathBuf,
        /// Destination directory.
        out_dir: PathBuf,
        /// Optional comma-separated 1-based page ranges (e.g. `"1-2,3-4"`).
        ranges: Vec<String>,
        /// Output filename prefix.
        prefix: Option<String>,
    },
    /// Compress and rewrite a PDF (`compress <input> -o <output>`).
    Compress {
        /// Input PDF path.
        input: PathBuf,
        /// Output PDF path.
        output: PathBuf,
        /// Quality preset (`"screen"`, `"ebook"`, `"print"`).
        preset: String,
        /// Enable web linearization.
        linearize: bool,
    },
    /// OCR scanned pages into a searchable PDF (`ocr <input> -o <output>`).
    Ocr {
        /// Input PDF path.
        input: PathBuf,
        /// Output searchable PDF path.
        output: PathBuf,
        /// Language codes (comma-separated or repeated `--lang`).
        languages: Vec<String>,
        /// Rasterization DPI.
        dpi: u32,
        /// Deskew mode (`"auto"` or `"off"`).
        deskew: String,
        /// Backend (`"auto"`, `"tesseract"`, `"windows"`, `"test"`).
        engine: String,
        /// Skip pages that already contain selectable text.
        skip_existing_text: bool,
        /// Optional deterministic text used when `--engine test`.
        test_text: Option<String>,
    },
    /// Redact text patterns or rectangles (`redact <input> -o <output>`).
    Redact {
        /// Input PDF path.
        input: PathBuf,
        /// Output redacted PDF path.
        output: PathBuf,
        /// Text patterns to redact.
        patterns: Vec<String>,
        /// Explicit page rectangles (`page:x0,y0,x1,y1`).
        rects: Vec<String>,
        /// Match exact case when searching patterns.
        case_sensitive: bool,
        /// Rasterization DPI for redacted pages.
        dpi: u32,
    },
    /// Export annotations, Markdown text, or flattened PDF (`export <input> --format <fmt>`).
    Export {
        /// Input document path.
        input: PathBuf,
        /// Export format (`"xfdf"`, `"fdf"`, `"w3c"`, `"json"`, `"markdown"`, `"flattened"`).
        format: String,
        /// Output file path (optional for text formats; required for binary/flattened).
        output: Option<PathBuf>,
    },
    /// Render a page to PNG (`render <input> --page <n> [-o <output>]`).
    Render {
        /// Input document path.
        input: PathBuf,
        /// Zero-based page index.
        page: usize,
        /// Output PNG path.
        output: Option<PathBuf>,
        /// Render DPI.
        dpi: Option<u32>,
        /// Target pixel width.
        width: Option<u32>,
        /// Use transparent background instead of white.
        transparent: bool,
    },
    /// Convert DjVu files or folders to PDF, EPUB, CBZ, TIFF, images, text, or Markdown.
    DjvuConvert {
        /// One or more input DjVu files or directories.
        inputs: Vec<PathBuf>,
        /// Single-file or image-directory output path (`-o`).
        output: Option<PathBuf>,
        /// Batch output directory (`--out-dir`).
        out_dir: Option<PathBuf>,
        /// Optional explicit output format (`pdf|epub|cbz|tiff|png|jpg|webp|txt|md`).
        format: Option<String>,
        /// EPUB 3 layout mode (`fixed|reflowable`).
        epub_layout: String,
        /// PDF compression preset (`ultra-small|balanced|high-clarity|lossless`).
        preset: String,
        /// Optional 1-bit mask codec override (`jbig2|ccitt|flate`).
        mask_codec: Option<String>,
        /// Target resolution (`native` or `72..=600`).
        dpi: String,
        /// Optional JPEG quality override (`40..=98`).
        quality: Option<u8>,
        /// Optional 1-based page range (e.g. `"1-10,15"`).
        pages: Option<String>,
        /// OCR execution mode (`off|missing|force`).
        ocr: String,
        /// OCR language codes (e.g. `["eng", "deu"]`).
        languages: Vec<String>,
        /// OCR backend (`auto|tesseract|windows|test`).
        ocr_engine: String,
        /// Optional deterministic OCR text when `--ocr-engine test`.
        test_text: Option<String>,
        /// Preserve DjVu `NAVM` bookmarks unless `--no-bookmarks` is passed.
        preserve_bookmarks: bool,
        /// Preserve DjVu `ANTz`/`ANTa` hyperlinks unless `--no-links` is passed.
        preserve_links: bool,
        /// Preserve invisible searchable text layer unless `--no-text-layer` is passed.
        preserve_text: bool,
        /// Optional worker thread count (`1..=16`).
        threads: Option<usize>,
        /// Recurse into subdirectories for folder inputs.
        recursive: bool,
    },
    /// Convert ebooks and documents (EPUB, MOBI, PRC, FB2, XPS, OXPS, CBZ, SVG, DjVu) to PDF.
    ConvertPdf {
        /// One or more input ebook/document files or directories.
        inputs: Vec<PathBuf>,
        /// Single-file PDF output path (`-o`).
        output: Option<PathBuf>,
        /// Batch output directory (`--out-dir`).
        out_dir: Option<PathBuf>,
        /// Target paper size (`a4|letter|legal|a3|a5`).
        paper: String,
        /// Page orientation (`portrait|landscape`).
        orientation: String,
        /// Uniform page margin in points (default `54.0`).
        margin: f32,
        /// Base reflow font size in points (default `11.0`).
        font_size: f32,
        /// Optional reflow body font family name.
        font_family: Option<String>,
        /// Optional 1-based page range (e.g. `"1-10,15"`).
        pages: Option<String>,
        /// Recurse into subdirectories for folder inputs.
        recursive: bool,
    },
    /// Run a registered E.2 tool (`run <tool> --json <args>` or `run <script.json>` or `run --list`).
    Run {
        /// Tool name or path to a JSON call/script file.
        target: Option<String>,
        /// Inline JSON arguments (`--json <json>`).
        json_arg: Option<String>,
        /// List available tools and schemas (`--list`).
        list: bool,
        /// Optional `--root` directory confinement.
        root: Option<PathBuf>,
    },
    /// Start the E.3 MCP JSON-RPC 2.0 stdio server (`mcp [--root <dir>]`).
    Mcp {
        /// Optional `--root` folder confinement.
        root: Option<PathBuf>,
    },
    /// Interact with or host the E.4 UI control channel (`control ...`).
    Control {
        /// Control sub-action.
        action: ControlAction,
    },
    /// Pack a dictionary corpus into an `EDP1` columnar wire archive (`dict-pack ...`).
    DictPack {
        /// Input dictionary file or directory.
        input: PathBuf,
        /// Source format (`auto|kaikki|wordnet|oewn|webster|gcide|century|moby|stardict|lexicon-tsv|study-vocab`).
        format: String,
        /// Output directory or wire file path.
        output: PathBuf,
        /// Stable pack identifier.
        id: String,
        /// Human-readable pack title.
        title: String,
        /// ISO language or bilingual pair code (default `"en"`).
        language: String,
        /// Licence attribution summary.
        license: String,
        /// Optional canonical attribution URL.
        source_url: String,
        /// Wire compression codec (`brotli|zstd|raw`, default `"brotli"`).
        wire_codec: String,
        /// Optional compression level override (Brotli `1..=11`, Zstd `1..=22`).
        level: Option<u32>,
        /// Optional prose pre-compression transform (`none|word-table`, default `"none"`).
        transform: String,
    },
    /// Install an `EDP1` wire archive into a seekable `EDPS` `.edp` pack (`dict-install ...`).
    DictInstall {
        /// Input wire archive (`.edp.br`, `.edp.zst`, or `.edp.raw`).
        wire: PathBuf,
        /// Destination seekable `.edp` file path.
        dest: PathBuf,
        /// Target raw block size in bytes (default `65536`).
        block_size: Option<usize>,
        /// Zstd compression level for seekable blocks (default `9`).
        zstd_level: Option<i32>,
        /// Dictionary training mode (`auto` or `off`).
        dict_mode: String,
    },
    /// Query a word in an installed seekable `.edp` pack or directory (`dict-lookup ...`).
    DictLookup {
        /// Path to an installed `.edp` file or directory of `.edp` files.
        pack: PathBuf,
        /// Word or inflected form to look up.
        word: String,
    },
}

/// Sub-actions under `ecclesiapdf-cli control`.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlAction {
    /// Start a control server (`control serve`).
    Serve {
        /// Endpoint (`tcp://127.0.0.1:PORT` or `unix:///path`).
        endpoint: String,
        /// Path to write the generated token & endpoint JSON file.
        token_file: Option<PathBuf>,
        /// Wire framing (`"ndjson"` or `"length"`).
        codec: String,
        /// Stop after N connections (useful in tests).
        max_requests: Option<usize>,
        /// Use in-memory mock host instead of real document host.
        mock: bool,
    },
    /// Send a raw JSON command or convenience command to a running control server.
    Send {
        /// Server endpoint (`tcp://...` or `unix://...`).
        endpoint: Option<String>,
        /// Authorization token string.
        token: Option<String>,
        /// Token file written by `control serve`.
        token_file: Option<PathBuf>,
        /// Wire framing (`"ndjson"` or `"length"`).
        codec: String,
        /// JSON command payload.
        command_json: String,
    },
}

/// Parses `args` (typically `std::env::args_os()`, including `argv[0]`) into [`ParsedCli`].
///
/// # Errors
///
/// Returns [`CliError`] with [`crate::error::CliExit::Usage`] on unknown flags or missing arguments.
pub fn parse_args<I, S>(args: I) -> Result<ParsedCli, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let raw: Vec<String> = args
        .into_iter()
        .skip(1)
        .map(|s| s.into().to_string_lossy().into_owned())
        .collect();

    if raw.is_empty() {
        return Ok(ParsedCli {
            json: false,
            command: Command::Help,
        });
    }

    let mut json = false;
    let mut tokens: Vec<String> = Vec::with_capacity(raw.len());
    // Extract global `--json` only when it is NOT immediately followed by a JSON object argument for `run --json <str>`.
    let mut i = 0usize;
    while i < raw.len() {
        let tok = &raw[i];
        if tok == "--json" {
            // Check if the subcommand is `run` and the next token looks like a JSON payload (doesn't start with `-`).
            let is_run_sub = tokens.first().is_some_and(|s| s == "run");
            let next_is_payload = raw
                .get(i + 1)
                .is_some_and(|n| n.trim_start().starts_with('{'));
            if is_run_sub && next_is_payload {
                tokens.push(tok.clone());
            } else {
                json = true;
            }
        } else {
            tokens.push(tok.clone());
        }
        i += 1;
    }

    let Some(first) = tokens.first().map(String::as_str) else {
        return Ok(ParsedCli {
            json,
            command: Command::Help,
        });
    };

    let rest = &tokens[1..];
    let command = match first {
        "-h" | "--help" | "help" => Command::Help,
        "-V" | "--version" | "version" => Command::Version,
        "info" => parse_info(rest)?,
        "text" | "extract-text" => parse_text(rest)?,
        "search" => parse_search(rest)?,
        "merge" => parse_merge(rest)?,
        "split" => parse_split(rest)?,
        "compress" => parse_compress(rest)?,
        "ocr" => parse_ocr(rest)?,
        "redact" => parse_redact(rest)?,
        "export" => parse_export(rest)?,
        "render" => parse_render(rest)?,
        "djvu-convert" => parse_djvu_convert(rest)?,
        "convert-pdf" => parse_convert_pdf(rest)?,
        "run" => parse_run(rest)?,
        "mcp" => parse_mcp(rest)?,
        "control" => parse_control(rest)?,
        "dict-pack" => parse_dict_pack(rest)?,
        "dict-install" => parse_dict_install(rest)?,
        "dict-lookup" => parse_dict_lookup(rest)?,
        other => {
            return Err(CliError::usage(format!(
                "unknown subcommand '{other}' (run with --help for usage)"
            )));
        }
    };

    Ok(ParsedCli { json, command })
}

fn next_val<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, CliError> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| CliError::usage(format!("flag '{flag}' requires a value")))
}

fn parse_u32(val: &str, flag: &str) -> Result<u32, CliError> {
    val.parse::<u32>()
        .map_err(|_| CliError::usage(format!("invalid integer for {flag}: '{val}'")))
}

fn parse_usize(val: &str, flag: &str) -> Result<usize, CliError> {
    val.parse::<usize>()
        .map_err(|_| CliError::usage(format!("invalid integer for {flag}: '{val}'")))
}

fn parse_u8(val: &str, flag: &str) -> Result<u8, CliError> {
    val.parse::<u8>()
        .map_err(|_| CliError::usage(format!("invalid integer for {flag}: '{val}'")))
}

fn parse_f32(val: &str, flag: &str) -> Result<f32, CliError> {
    let parsed = val
        .parse::<f32>()
        .map_err(|_| CliError::usage(format!("invalid number for {flag}: '{val}'")))?;
    if !parsed.is_finite() {
        return Err(CliError::usage(format!(
            "non-finite number for {flag}: '{val}'"
        )));
    }
    Ok(parsed)
}

fn reject_flag(tok: &str) -> Result<(), CliError> {
    if tok.starts_with('-') {
        Err(CliError::usage(format!("unknown flag '{tok}'")))
    } else {
        Ok(())
    }
}

fn parse_info(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    for tok in args {
        reject_flag(tok)?;
        if input.is_none() {
            input = Some(PathBuf::from(tok));
        } else {
            return Err(CliError::usage(format!("unexpected argument '{tok}'")));
        }
    }
    let input = input.ok_or_else(|| CliError::usage("info requires <input>"))?;
    Ok(Command::Info { input })
}

fn parse_text(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut pages = None;
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pages" | "-p" => pages = Some(next_val(args, &mut i, "--pages")?.to_owned()),
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    let input = input.ok_or_else(|| CliError::usage("text requires <input>"))?;
    Ok(Command::Text {
        input,
        pages,
        output,
    })
}

fn parse_search(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut query = None;
    let mut case_sensitive = false;
    let mut whole_word = false;
    let mut max_hits = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--case-sensitive" | "-c" => case_sensitive = true,
            "--whole-word" | "-w" => whole_word = true,
            "--max-hits" => {
                let v = next_val(args, &mut i, "--max-hits")?;
                max_hits = Some(parse_usize(v, "--max-hits")?);
            }
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else if query.is_none() {
                    query = Some(tok.to_owned());
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    Ok(Command::Search {
        input: input.ok_or_else(|| CliError::usage("search requires <input> <query>"))?,
        query: query.ok_or_else(|| CliError::usage("search requires <query>"))?,
        case_sensitive,
        whole_word,
        max_hits,
    })
}

fn parse_merge(args: &[String]) -> Result<Command, CliError> {
    let mut inputs = Vec::new();
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            tok => {
                reject_flag(tok)?;
                inputs.push(PathBuf::from(tok));
            }
        }
        i += 1;
    }
    if inputs.is_empty() {
        return Err(CliError::usage("merge requires at least one <input>"));
    }
    let output = output.ok_or_else(|| CliError::usage("merge requires -o <output>"))?;
    Ok(Command::Merge { inputs, output })
}

fn parse_split(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut out_dir = None;
    let mut ranges = Vec::new();
    let mut prefix = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" | "-d" => {
                out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?));
            }
            "--pages" | "-p" | "--range" => {
                ranges.push(next_val(args, &mut i, "--pages")?.to_owned());
            }
            "--prefix" => prefix = Some(next_val(args, &mut i, "--prefix")?.to_owned()),
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    Ok(Command::Split {
        input: input.ok_or_else(|| CliError::usage("split requires <input>"))?,
        out_dir: out_dir.ok_or_else(|| CliError::usage("split requires --out-dir <dir>"))?,
        ranges,
        prefix,
    })
}

fn parse_compress(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut output = None;
    let mut preset = String::from("ebook");
    let mut linearize = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--preset" => preset = next_val(args, &mut i, "--preset")?.to_owned(),
            "--linearize" => linearize = true,
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    if !matches!(preset.as_str(), "screen" | "ebook" | "print") {
        return Err(CliError::usage(format!(
            "invalid --preset '{preset}' (expected screen, ebook, or print)"
        )));
    }
    Ok(Command::Compress {
        input: input.ok_or_else(|| CliError::usage("compress requires <input>"))?,
        output: output.ok_or_else(|| CliError::usage("compress requires -o <output>"))?,
        preset,
        linearize,
    })
}

fn parse_ocr(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut output = None;
    let mut languages = Vec::new();
    let mut dpi = 300u32;
    let mut deskew = String::from("auto");
    let mut engine = String::from("auto");
    let mut skip_existing_text = false;
    let mut test_text = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--lang" | "-l" => {
                let raw = next_val(args, &mut i, "--lang")?;
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    languages.push(part.to_owned());
                }
            }
            "--dpi" => dpi = parse_u32(next_val(args, &mut i, "--dpi")?, "--dpi")?,
            "--deskew" => deskew = next_val(args, &mut i, "--deskew")?.to_owned(),
            "--engine" => engine = next_val(args, &mut i, "--engine")?.to_owned(),
            "--skip-text" => skip_existing_text = true,
            "--test-text" => test_text = Some(next_val(args, &mut i, "--test-text")?.to_owned()),
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    if languages.is_empty() {
        languages.push("eng".to_owned());
    }
    Ok(Command::Ocr {
        input: input.ok_or_else(|| CliError::usage("ocr requires <input>"))?,
        output: output.ok_or_else(|| CliError::usage("ocr requires -o <output>"))?,
        languages,
        dpi,
        deskew,
        engine,
        skip_existing_text,
        test_text,
    })
}

fn parse_redact(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut output = None;
    let mut patterns = Vec::new();
    let mut rects = Vec::new();
    let mut case_sensitive = false;
    let mut dpi = 150u32;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--pattern" | "-p" => patterns.push(next_val(args, &mut i, "--pattern")?.to_owned()),
            "--rect" => rects.push(next_val(args, &mut i, "--rect")?.to_owned()),
            "--case-sensitive" => case_sensitive = true,
            "--dpi" => dpi = parse_u32(next_val(args, &mut i, "--dpi")?, "--dpi")?,
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    if patterns.is_empty() && rects.is_empty() {
        return Err(CliError::usage(
            "redact requires at least one --pattern or --rect",
        ));
    }
    Ok(Command::Redact {
        input: input.ok_or_else(|| CliError::usage("redact requires <input>"))?,
        output: output.ok_or_else(|| CliError::usage("redact requires -o <output>"))?,
        patterns,
        rects,
        case_sensitive,
        dpi,
    })
}

fn parse_export(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut format = None;
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" | "-f" => format = Some(next_val(args, &mut i, "--format")?.to_owned()),
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    let format = format.unwrap_or_else(|| "json".to_owned());
    Ok(Command::Export {
        input: input.ok_or_else(|| CliError::usage("export requires <input>"))?,
        format,
        output,
    })
}

fn parse_render(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut page = 0usize;
    let mut output = None;
    let mut dpi = None;
    let mut width = None;
    let mut transparent = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--page" | "-p" => page = parse_usize(next_val(args, &mut i, "--page")?, "--page")?,
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--dpi" => dpi = Some(parse_u32(next_val(args, &mut i, "--dpi")?, "--dpi")?),
            "--width" | "-w" => {
                width = Some(parse_u32(next_val(args, &mut i, "--width")?, "--width")?);
            }
            "--transparent" => transparent = true,
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    Ok(Command::Render {
        input: input.ok_or_else(|| CliError::usage("render requires <input>"))?,
        page,
        output,
        dpi,
        width,
        transparent,
    })
}

fn parse_djvu_convert(args: &[String]) -> Result<Command, CliError> {
    let mut inputs = Vec::new();
    let mut output = None;
    let mut out_dir = None;
    let mut format = None;
    let mut epub_layout = String::from("fixed");
    let mut preset = String::from("balanced");
    let mut mask_codec = None;
    let mut dpi = String::from("native");
    let mut quality = None;
    let mut pages = None;
    let mut ocr = String::from("off");
    let mut languages = Vec::new();
    let mut ocr_engine = String::from("auto");
    let mut test_text = None;
    let mut preserve_bookmarks = true;
    let mut preserve_links = true;
    let mut preserve_text = true;
    let mut threads = None;
    let mut recursive = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--out-dir" | "-d" => {
                out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?));
            }
            "--format" | "-f" => {
                format = Some(
                    next_val(args, &mut i, "--format")?
                        .trim()
                        .to_ascii_lowercase(),
                );
            }
            "--epub-layout" => {
                epub_layout = next_val(args, &mut i, "--epub-layout")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--preset" => {
                preset = next_val(args, &mut i, "--preset")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--mask-codec" => {
                mask_codec = Some(
                    next_val(args, &mut i, "--mask-codec")?
                        .trim()
                        .to_ascii_lowercase(),
                );
            }
            "--dpi" => {
                dpi = next_val(args, &mut i, "--dpi")?.trim().to_ascii_lowercase();
            }
            "--quality" => {
                let q = parse_u8(next_val(args, &mut i, "--quality")?, "--quality")?;
                if !(40..=98).contains(&q) {
                    return Err(CliError::usage(format!(
                        "invalid --quality '{q}' (expected 40..=98)"
                    )));
                }
                quality = Some(q);
            }
            "--pages" | "-p" => {
                pages = Some(next_val(args, &mut i, "--pages")?.to_owned());
            }
            "--ocr" => {
                ocr = next_val(args, &mut i, "--ocr")?.trim().to_ascii_lowercase();
            }
            "--lang" | "-l" => {
                let raw = next_val(args, &mut i, "--lang")?;
                for part in raw
                    .split([',', '+'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    languages.push(part.to_owned());
                }
            }
            "--ocr-engine" => {
                ocr_engine = next_val(args, &mut i, "--ocr-engine")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--test-text" => {
                test_text = Some(next_val(args, &mut i, "--test-text")?.to_owned());
            }
            "--no-bookmarks" => preserve_bookmarks = false,
            "--no-links" => preserve_links = false,
            "--no-text-layer" => preserve_text = false,
            "--threads" => {
                let n = parse_usize(next_val(args, &mut i, "--threads")?, "--threads")?;
                if !(1..=16).contains(&n) {
                    return Err(CliError::usage(format!(
                        "invalid --threads '{n}' (expected 1..=16)"
                    )));
                }
                threads = Some(n);
            }
            "--recursive" | "-r" => recursive = true,
            tok => {
                reject_flag(tok)?;
                inputs.push(PathBuf::from(tok));
            }
        }
        i += 1;
    }

    if inputs.is_empty() {
        return Err(CliError::usage(
            "djvu-convert requires at least one <input>",
        ));
    }
    match (&output, &out_dir) {
        (None, None) => {
            return Err(CliError::usage(
                "djvu-convert requires either -o <output> or --out-dir <dir>",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(CliError::usage(
                "djvu-convert accepts either -o <output> or --out-dir <dir>, not both",
            ));
        }
        (Some(_), None) if inputs.len() > 1 => {
            return Err(CliError::usage(
                "djvu-convert with multiple inputs requires --out-dir <dir> instead of -o <output>",
            ));
        }
        _ => {}
    }

    if let Some(fmt) = format.as_deref()
        && !matches!(
            fmt,
            "pdf"
                | "epub"
                | "cbz"
                | "tiff"
                | "tif"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "txt"
                | "text"
                | "md"
                | "markdown"
        )
    {
        return Err(CliError::usage(format!(
            "invalid --format '{fmt}' (expected pdf, epub, cbz, tiff, png, jpg, webp, txt, or md)"
        )));
    }
    if !matches!(epub_layout.as_str(), "fixed" | "reflowable") {
        return Err(CliError::usage(format!(
            "invalid --epub-layout '{epub_layout}' (expected fixed or reflowable)"
        )));
    }
    if !matches!(
        preset.as_str(),
        "ultra-small" | "balanced" | "high-clarity" | "lossless"
    ) {
        return Err(CliError::usage(format!(
            "invalid --preset '{preset}' (expected ultra-small, balanced, high-clarity, or lossless)"
        )));
    }
    if let Some(codec) = mask_codec.as_deref()
        && !matches!(codec, "jbig2" | "ccitt" | "ccitt-g4" | "ccitt_g4" | "flate")
    {
        return Err(CliError::usage(format!(
            "invalid --mask-codec '{codec}' (expected jbig2, ccitt, or flate)"
        )));
    }
    if dpi != "native" {
        let parsed_dpi = parse_u32(&dpi, "--dpi")?;
        if !(72..=600).contains(&parsed_dpi) {
            return Err(CliError::usage(format!(
                "invalid --dpi '{dpi}' (expected native or 72..=600)"
            )));
        }
    }
    if !matches!(ocr.as_str(), "off" | "missing" | "force") {
        return Err(CliError::usage(format!(
            "invalid --ocr '{ocr}' (expected off, missing, or force)"
        )));
    }
    if !matches!(
        ocr_engine.as_str(),
        "auto" | "tesseract" | "windows" | "test"
    ) {
        return Err(CliError::usage(format!(
            "invalid --ocr-engine '{ocr_engine}' (expected auto, tesseract, windows, or test)"
        )));
    }
    if languages.is_empty() {
        languages.push("eng".to_owned());
    }

    Ok(Command::DjvuConvert {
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
    })
}

fn parse_convert_pdf(args: &[String]) -> Result<Command, CliError> {
    let mut inputs = Vec::new();
    let mut output = None;
    let mut out_dir = None;
    let mut paper = String::from("a4");
    let mut orientation = String::from("portrait");
    let mut margin = 54.0f32;
    let mut font_size = 11.0f32;
    let mut font_family = None;
    let mut pages = None;
    let mut recursive = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--out-dir" | "-d" => {
                out_dir = Some(PathBuf::from(next_val(args, &mut i, "--out-dir")?));
            }
            "--paper" => {
                paper = next_val(args, &mut i, "--paper")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--orientation" => {
                orientation = next_val(args, &mut i, "--orientation")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--margin" => {
                margin = parse_f32(next_val(args, &mut i, "--margin")?, "--margin")?;
                if margin < 0.0 {
                    return Err(CliError::usage(format!(
                        "invalid --margin '{margin}' (must be >= 0)"
                    )));
                }
            }
            "--font-size" => {
                font_size = parse_f32(next_val(args, &mut i, "--font-size")?, "--font-size")?;
                if !(6.0..=48.0).contains(&font_size) {
                    return Err(CliError::usage(format!(
                        "invalid --font-size '{font_size}' (expected 6..=48)"
                    )));
                }
            }
            "--font-family" => {
                font_family = Some(next_val(args, &mut i, "--font-family")?.to_owned());
            }
            "--pages" | "-p" => {
                pages = Some(next_val(args, &mut i, "--pages")?.to_owned());
            }
            "--recursive" | "-r" => recursive = true,
            tok => {
                reject_flag(tok)?;
                inputs.push(PathBuf::from(tok));
            }
        }
        i += 1;
    }

    if inputs.is_empty() {
        return Err(CliError::usage("convert-pdf requires at least one <input>"));
    }
    match (&output, &out_dir) {
        (None, None) => {
            return Err(CliError::usage(
                "convert-pdf requires either -o <output> or --out-dir <dir>",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(CliError::usage(
                "convert-pdf accepts either -o <output> or --out-dir <dir>, not both",
            ));
        }
        (Some(_), None) if inputs.len() > 1 => {
            return Err(CliError::usage(
                "convert-pdf with multiple inputs requires --out-dir <dir> instead of -o <output>",
            ));
        }
        _ => {}
    }

    if !matches!(paper.as_str(), "a4" | "letter" | "legal" | "a3" | "a5") {
        return Err(CliError::usage(format!(
            "invalid --paper '{paper}' (expected a4, letter, legal, a3, or a5)"
        )));
    }
    if !matches!(orientation.as_str(), "portrait" | "landscape") {
        return Err(CliError::usage(format!(
            "invalid --orientation '{orientation}' (expected portrait or landscape)"
        )));
    }

    Ok(Command::ConvertPdf {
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
    })
}

fn parse_run(args: &[String]) -> Result<Command, CliError> {
    let mut target = None;
    let mut json_arg = None;
    let mut list = false;
    let mut root = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" | "-j" => json_arg = Some(next_val(args, &mut i, "--json")?.to_owned()),
            "--list" | "-l" => list = true,
            "--root" => root = Some(PathBuf::from(next_val(args, &mut i, "--root")?)),
            tok => {
                reject_flag(tok)?;
                if target.is_none() {
                    target = Some(tok.to_owned());
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }
    if !list && target.is_none() {
        return Err(CliError::usage(
            "run requires <tool-or-script.json> or --list",
        ));
    }
    Ok(Command::Run {
        target,
        json_arg,
        list,
        root,
    })
}

fn parse_mcp(args: &[String]) -> Result<Command, CliError> {
    let mut root = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => root = Some(PathBuf::from(next_val(args, &mut i, "--root")?)),
            tok => return Err(CliError::usage(format!("unknown mcp argument '{tok}'"))),
        }
        i += 1;
    }
    Ok(Command::Mcp { root })
}

fn parse_control(args: &[String]) -> Result<Command, CliError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliError::usage(
            "control requires a subcommand: serve, send, ping, state, open, goto, action",
        ));
    };
    let rest = &args[1..];
    match sub {
        "serve" => {
            let mut endpoint = String::from("127.0.0.1:0");
            let mut token_file = None;
            let mut codec = String::from("ndjson");
            let mut max_requests = None;
            let mut mock = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--endpoint" => {
                        endpoint = next_val(rest, &mut i, "--endpoint")?.to_owned();
                    }
                    "--token-file" => {
                        token_file = Some(PathBuf::from(next_val(rest, &mut i, "--token-file")?));
                    }
                    "--codec" => codec = next_val(rest, &mut i, "--codec")?.to_owned(),
                    "--max-requests" => {
                        max_requests = Some(parse_usize(
                            next_val(rest, &mut i, "--max-requests")?,
                            "--max-requests",
                        )?);
                    }
                    "--mock" => mock = true,
                    tok => {
                        return Err(CliError::usage(format!(
                            "unknown control serve arg '{tok}'"
                        )));
                    }
                }
                i += 1;
            }
            Ok(Command::Control {
                action: ControlAction::Serve {
                    endpoint,
                    token_file,
                    codec,
                    max_requests,
                    mock,
                },
            })
        }
        "send" | "ping" | "state" | "open" | "goto" | "action" => {
            let mut endpoint = None;
            let mut token = None;
            let mut token_file = None;
            let mut codec = String::from("ndjson");
            let mut command_json = None;
            let mut positional = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--endpoint" => {
                        endpoint = Some(next_val(rest, &mut i, "--endpoint")?.to_owned());
                    }
                    "--token" => token = Some(next_val(rest, &mut i, "--token")?.to_owned()),
                    "--token-file" => {
                        token_file = Some(PathBuf::from(next_val(rest, &mut i, "--token-file")?));
                    }
                    "--codec" => codec = next_val(rest, &mut i, "--codec")?.to_owned(),
                    "--command" => {
                        command_json = Some(next_val(rest, &mut i, "--command")?.to_owned());
                    }
                    tok => {
                        reject_flag(tok)?;
                        positional.push(tok.to_owned());
                    }
                }
                i += 1;
            }
            let command_json = match sub {
                "send" => command_json
                    .ok_or_else(|| CliError::usage("control send requires --command '<json>'"))?,
                "ping" => serde_json::json!({ "cmd": "ping" }).to_string(),
                "state" => serde_json::json!({ "cmd": "inspect_state" }).to_string(),
                "open" => {
                    let path = positional
                        .first()
                        .ok_or_else(|| CliError::usage("control open requires <path>"))?;
                    serde_json::json!({ "cmd": "open_document", "path": path }).to_string()
                }
                "goto" => {
                    let page_str = positional
                        .first()
                        .ok_or_else(|| CliError::usage("control goto requires <page>"))?;
                    let page = parse_usize(page_str, "<page>")?;
                    serde_json::json!({ "cmd": "jump_to_page", "page": page }).to_string()
                }
                "action" => {
                    let act = positional
                        .first()
                        .ok_or_else(|| CliError::usage("control action requires <action>"))?;
                    serde_json::json!({ "cmd": "run_action", "action": act }).to_string()
                }
                _ => unreachable!(),
            };
            Ok(Command::Control {
                action: ControlAction::Send {
                    endpoint,
                    token,
                    token_file,
                    codec,
                    command_json,
                },
            })
        }
        other => Err(CliError::usage(format!(
            "unknown control subcommand '{other}'"
        ))),
    }
}

fn parse_dict_pack(args: &[String]) -> Result<Command, CliError> {
    let mut input = None;
    let mut format = String::from("auto");
    let mut output = None;
    let mut id = None;
    let mut title = None;
    let mut language = String::from("en");
    let mut license = None;
    let mut source_url = String::new();
    let mut wire_codec = String::from("brotli");
    let mut level = None;
    let mut transform = String::from("none");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" | "-i" => {
                input = Some(PathBuf::from(next_val(args, &mut i, "--input")?));
            }
            "--format" | "-f" => {
                format = next_val(args, &mut i, "--format")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--output" | "-o" => {
                output = Some(PathBuf::from(next_val(args, &mut i, "--output")?));
            }
            "--id" => id = Some(next_val(args, &mut i, "--id")?.to_owned()),
            "--title" => title = Some(next_val(args, &mut i, "--title")?.to_owned()),
            "--language" | "--lang" => {
                language = next_val(args, &mut i, "--language")?.to_owned();
            }
            "--license" => license = Some(next_val(args, &mut i, "--license")?.to_owned()),
            "--source-url" => source_url = next_val(args, &mut i, "--source-url")?.to_owned(),
            "--wire-codec" | "--codec" => {
                wire_codec = next_val(args, &mut i, "--wire-codec")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--level" => {
                level = Some(parse_u32(next_val(args, &mut i, "--level")?, "--level")?);
            }
            "--transform" => {
                transform = next_val(args, &mut i, "--transform")?
                    .trim()
                    .to_ascii_lowercase();
            }
            tok => {
                reject_flag(tok)?;
                if input.is_none() {
                    input = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }

    if !matches!(wire_codec.as_str(), "brotli" | "zstd" | "raw") {
        return Err(CliError::usage(format!(
            "invalid --wire-codec '{wire_codec}' (expected brotli, zstd, or raw)"
        )));
    }
    if !matches!(transform.as_str(), "none" | "word-table") {
        return Err(CliError::usage(format!(
            "invalid --transform '{transform}' (expected none or word-table)"
        )));
    }

    Ok(Command::DictPack {
        input: input.ok_or_else(|| CliError::usage("dict-pack requires --input <path>"))?,
        format,
        output: output.ok_or_else(|| CliError::usage("dict-pack requires --output <dir|file>"))?,
        id: id.ok_or_else(|| CliError::usage("dict-pack requires --id <id>"))?,
        title: title.ok_or_else(|| CliError::usage("dict-pack requires --title <title>"))?,
        language,
        license: license
            .ok_or_else(|| CliError::usage("dict-pack requires --license <license>"))?,
        source_url,
        wire_codec,
        level,
        transform,
    })
}

fn parse_dict_install(args: &[String]) -> Result<Command, CliError> {
    let mut wire = None;
    let mut dest = None;
    let mut block_size = None;
    let mut zstd_level = None;
    let mut dict_mode = String::from("auto");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wire" | "-i" => {
                wire = Some(PathBuf::from(next_val(args, &mut i, "--wire")?));
            }
            "--dest" | "-o" => {
                dest = Some(PathBuf::from(next_val(args, &mut i, "--dest")?));
            }
            "--block-size" => {
                block_size = Some(parse_usize(
                    next_val(args, &mut i, "--block-size")?,
                    "--block-size",
                )?);
            }
            "--zstd-level" => {
                let raw = next_val(args, &mut i, "--zstd-level")?;
                let parsed = raw.parse::<i32>().map_err(|_| {
                    CliError::usage(format!("invalid integer for --zstd-level: '{raw}'"))
                })?;
                if !(1..=22).contains(&parsed) {
                    return Err(CliError::usage(format!(
                        "invalid --zstd-level '{parsed}' (expected 1..=22)"
                    )));
                }
                zstd_level = Some(parsed);
            }
            "--dict-mode" => {
                dict_mode = next_val(args, &mut i, "--dict-mode")?
                    .trim()
                    .to_ascii_lowercase();
            }
            "--no-dict" => dict_mode = String::from("off"),
            tok => {
                reject_flag(tok)?;
                if wire.is_none() {
                    wire = Some(PathBuf::from(tok));
                } else if dest.is_none() {
                    dest = Some(PathBuf::from(tok));
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }

    if !matches!(dict_mode.as_str(), "auto" | "off") {
        return Err(CliError::usage(format!(
            "invalid --dict-mode '{dict_mode}' (expected auto or off)"
        )));
    }

    Ok(Command::DictInstall {
        wire: wire.ok_or_else(|| CliError::usage("dict-install requires --wire <file>"))?,
        dest: dest.ok_or_else(|| CliError::usage("dict-install requires --dest <file.edp>"))?,
        block_size,
        zstd_level,
        dict_mode,
    })
}

fn parse_dict_lookup(args: &[String]) -> Result<Command, CliError> {
    let mut pack = None;
    let mut word = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pack" | "-p" => {
                pack = Some(PathBuf::from(next_val(args, &mut i, "--pack")?));
            }
            "--word" | "-w" => {
                word = Some(next_val(args, &mut i, "--word")?.to_owned());
            }
            tok => {
                reject_flag(tok)?;
                if pack.is_none() {
                    pack = Some(PathBuf::from(tok));
                } else if word.is_none() {
                    word = Some(tok.to_owned());
                } else {
                    return Err(CliError::usage(format!("unexpected argument '{tok}'")));
                }
            }
        }
        i += 1;
    }

    Ok(Command::DictLookup {
        pack: pack.ok_or_else(|| CliError::usage("dict-lookup requires --pack <file.edp>"))?,
        word: word.ok_or_else(|| CliError::usage("dict-lookup requires --word <word>"))?,
    })
}

/// Help text printed by `ecclesiapdf-cli --help`.
pub const HELP_TEXT: &str = "\
ecclesiapdf-cli - Batch PDF tools, Agent Tool runner, MCP server, and UI control client

USAGE:
  ecclesiapdf-cli [--json] <SUBCOMMAND> [OPTIONS]

SUBCOMMANDS:
  info <input>                              Inspect document metadata and page dimensions
  text <input> [--pages 1-3] [-o out.txt]   Extract plain text (alias: extract-text)
  search <input> <query> [FLAGS]            Search text across pages
  merge <in1> <in2>... -o <out.pdf>         Merge documents into a single PDF
  split <input> --out-dir <dir> [--pages]   Split document into page or range PDFs
  compress <input> -o <out.pdf> [--preset]  Compress PDF (screen|ebook|print)
  ocr <input> -o <out.pdf> [FLAGS]          Run OCR and embed invisible Tr 3 text layer
  redact <input> -o <out.pdf> --pattern ... Redact text/regions and verify zero matches
  export <input> --format <fmt> [-o out]    Export xfdf|fdf|w3c|json|markdown|flattened
  render <input> --page <n> -o <out.png>    Render page to PNG
  djvu-convert <in>... (-o out|--out-dir d) Convert DjVu to pdf|epub|cbz|tiff|png|jpg|webp|txt|md
  convert-pdf <in>... (-o out|--out-dir d)  Convert EPUB/MOBI/PRC/FB2/XPS/CBZ/SVG/DjVu to PDF
  run <tool|script.json> [--json '<args>']  Execute E.2 JSON-Schema tool(s) (--list)
  mcp [--root <dir>]                        Serve E.3 MCP JSON-RPC 2.0 over stdio
  control <serve|send|ping|state|open|...>  Host or drive E.4 UI control channel
  dict-pack --input <p> --output <d> ...    Pack dictionary corpus to .edp.br / .edp.zst
  dict-install --wire <f> --dest <out.edp>  Install wire pack to seekable .edp runtime
  dict-lookup --pack <f.edp> --word <w>     Look up a word in an installed .edp pack
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_flag_before_or_after_subcommand() {
        let a = parse_args(["ecclesiapdf-cli", "--json", "info", "doc.pdf"]).expect("parse a");
        assert!(a.json);
        assert_eq!(
            a.command,
            Command::Info {
                input: PathBuf::from("doc.pdf")
            }
        );

        let b = parse_args(["ecclesiapdf-cli", "info", "doc.pdf", "--json"]).expect("parse b");
        assert!(b.json);
        assert_eq!(a.command, b.command);
    }

    #[test]
    fn parses_run_tool_with_inline_json_without_swallowing_payload() {
        let parsed = parse_args([
            "ecclesiapdf-cli",
            "run",
            "doc.info",
            "--json",
            r#"{"path":"a.pdf"}"#,
        ])
        .expect("parse run");
        assert!(!parsed.json);
        assert_eq!(
            parsed.command,
            Command::Run {
                target: Some("doc.info".into()),
                json_arg: Some(r#"{"path":"a.pdf"}"#.into()),
                list: false,
                root: None,
            }
        );
    }

    #[test]
    fn parses_djvu_convert_with_all_flags() {
        let parsed = parse_args([
            "ecclesiapdf-cli",
            "djvu-convert",
            "books",
            "--out-dir",
            "out",
            "--format",
            "epub",
            "--epub-layout",
            "reflowable",
            "--preset",
            "ultra-small",
            "--mask-codec",
            "ccitt",
            "--dpi",
            "300",
            "--quality",
            "80",
            "--pages",
            "1-5,8",
            "--ocr",
            "force",
            "--lang",
            "eng+deu",
            "--ocr-engine",
            "test",
            "--test-text",
            "Sample OCR",
            "--no-bookmarks",
            "--no-links",
            "--no-text-layer",
            "--threads",
            "4",
            "--recursive",
            "--json",
        ])
        .expect("parse djvu-convert");
        assert!(parsed.json);
        assert_eq!(
            parsed.command,
            Command::DjvuConvert {
                inputs: vec![PathBuf::from("books")],
                output: None,
                out_dir: Some(PathBuf::from("out")),
                format: Some("epub".into()),
                epub_layout: "reflowable".into(),
                preset: "ultra-small".into(),
                mask_codec: Some("ccitt".into()),
                dpi: "300".into(),
                quality: Some(80),
                pages: Some("1-5,8".into()),
                ocr: "force".into(),
                languages: vec!["eng".into(), "deu".into()],
                ocr_engine: "test".into(),
                test_text: Some("Sample OCR".into()),
                preserve_bookmarks: false,
                preserve_links: false,
                preserve_text: false,
                threads: Some(4),
                recursive: true,
            }
        );
    }

    #[test]
    fn parses_convert_pdf_with_all_flags() {
        let parsed = parse_args([
            "ecclesiapdf-cli",
            "--json",
            "convert-pdf",
            "novel.epub",
            "-o",
            "novel.pdf",
            "--paper",
            "letter",
            "--orientation",
            "landscape",
            "--margin",
            "36",
            "--font-size",
            "12",
            "--font-family",
            "Georgia",
            "--pages",
            "1-3,5",
            "--recursive",
        ])
        .expect("parse convert-pdf");
        assert!(parsed.json);
        assert_eq!(
            parsed.command,
            Command::ConvertPdf {
                inputs: vec![PathBuf::from("novel.epub")],
                output: Some(PathBuf::from("novel.pdf")),
                out_dir: None,
                paper: "letter".into(),
                orientation: "landscape".into(),
                margin: 36.0,
                font_size: 12.0,
                font_family: Some("Georgia".into()),
                pages: Some("1-3,5".into()),
                recursive: true,
            }
        );
    }

    #[test]
    fn rejects_multi_input_with_single_output_for_both_converters() {
        let djvu_err = parse_args([
            "ecclesiapdf-cli",
            "djvu-convert",
            "a.djvu",
            "b.djvu",
            "-o",
            "out.pdf",
        ])
        .expect_err("djvu-convert must reject multiple inputs with -o");
        assert_eq!(djvu_err.exit, crate::error::CliExit::Usage);
        assert!(djvu_err.message.contains("--out-dir"));

        let ebook_err = parse_args([
            "ecclesiapdf-cli",
            "convert-pdf",
            "a.epub",
            "b.epub",
            "-o",
            "out.pdf",
        ])
        .expect_err("convert-pdf must reject multiple inputs with -o");
        assert_eq!(ebook_err.exit, crate::error::CliExit::Usage);
        assert!(ebook_err.message.contains("--out-dir"));

        let neither_djvu = parse_args(["ecclesiapdf-cli", "djvu-convert", "a.djvu"])
            .expect_err("djvu-convert requires -o or --out-dir");
        assert_eq!(neither_djvu.exit, crate::error::CliExit::Usage);

        let both_ebook = parse_args([
            "ecclesiapdf-cli",
            "convert-pdf",
            "a.epub",
            "-o",
            "a.pdf",
            "--out-dir",
            "out",
        ])
        .expect_err("convert-pdf rejects both -o and --out-dir");
        assert_eq!(both_ebook.exit, crate::error::CliExit::Usage);
    }

    #[test]
    fn parses_dict_pack_install_and_lookup_subcommands() {
        let pack = parse_args([
            "ecclesiapdf-cli",
            "--json",
            "dict-pack",
            "--input",
            "wordnet-3.0",
            "--format",
            "wordnet",
            "--output",
            "out",
            "--id",
            "wordnet-3.0",
            "--title",
            "WordNet 3.0",
            "--license",
            "WordNet License",
            "--wire-codec",
            "brotli",
            "--level",
            "11",
            "--transform",
            "word-table",
        ])
        .expect("parse dict-pack");
        assert!(pack.json);
        assert_eq!(
            pack.command,
            Command::DictPack {
                input: PathBuf::from("wordnet-3.0"),
                format: "wordnet".into(),
                output: PathBuf::from("out"),
                id: "wordnet-3.0".into(),
                title: "WordNet 3.0".into(),
                language: "en".into(),
                license: "WordNet License".into(),
                source_url: String::new(),
                wire_codec: "brotli".into(),
                level: Some(11),
                transform: "word-table".into(),
            }
        );

        let install = parse_args([
            "ecclesiapdf-cli",
            "dict-install",
            "--wire",
            "wordnet-3.0.edp.br",
            "--dest",
            "wordnet-3.0.edp",
            "--zstd-level",
            "9",
        ])
        .expect("parse dict-install");
        assert_eq!(
            install.command,
            Command::DictInstall {
                wire: PathBuf::from("wordnet-3.0.edp.br"),
                dest: PathBuf::from("wordnet-3.0.edp"),
                block_size: None,
                zstd_level: Some(9),
                dict_mode: "auto".into(),
            }
        );

        let lookup = parse_args([
            "ecclesiapdf-cli",
            "dict-lookup",
            "--pack",
            "wordnet-3.0.edp",
            "--word",
            "epistemology",
        ])
        .expect("parse dict-lookup");
        assert_eq!(
            lookup.command,
            Command::DictLookup {
                pack: PathBuf::from("wordnet-3.0.edp"),
                word: "epistemology".into(),
            }
        );
    }
}
