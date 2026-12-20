//! Integration tests for `ecclesiapdf-cli` subcommands, tool scripts, MCP server, and control channel.

use std::fs;
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ecclesiapdf_cli::{CliExit, build_full_tool_registry, run_cli_with_io};
use ecclesia_core::tools::McpServer;
use ecclesia_core::tools::control::{
    ControlCapability, ControlClient, ControlCommand, ControlErrorCode, ControlToken,
    DocumentControlHost, FrameCodec, LoopbackControlServer, LoopbackTransport,
};
use ecclesia_core::tools::{ToolContext, ToolError, validate_json};
use ecclesia_mupdf::Document as MuDocument;
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn temp_dir(label: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ecclesiapdf-cli-test-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn run_ok(args: &[&str]) -> String {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_cli_with_io(args, &mut out, &mut err);
    assert_eq!(
        code,
        CliExit::Success,
        "command {:?} failed: {}",
        args,
        String::from_utf8_lossy(&err)
    );
    String::from_utf8(out).expect("utf8 stdout")
}

#[test]
fn cli_subcommands_run_end_to_end_on_corpus() {
    let dir = temp_dir("subcommands");
    let base_pdf = corpus("base14-outline-annot.pdf");
    let zlib_pdf = corpus("zlib-manual.pdf");
    let vector_pdf = corpus("heavy-vector.pdf");
    let base_str = base_pdf.to_string_lossy().into_owned();
    let zlib_str = zlib_pdf.to_string_lossy().into_owned();
    let vector_str = vector_pdf.to_string_lossy().into_owned();

    // 1. info --json
    let info_out = run_ok(&["ecclesiapdf-cli", "--json", "info", &base_str]);
    let info_json: Value = serde_json::from_str(&info_out).expect("info json");
    assert_eq!(info_json["page_count"], 2);
    assert_eq!(info_json["is_pdf"], true);
    assert_eq!(info_json["outline_count"], 2);

    // 2. text --json
    let text_out = run_ok(&["ecclesiapdf-cli", "text", &base_str, "--json"]);
    let text_json: Value = serde_json::from_str(&text_out).expect("text json");
    assert!(
        !text_json["full_text"]
            .as_str()
            .unwrap_or("")
            .trim()
            .is_empty()
    );

    // 3. search --json
    let search_out = run_ok(&["ecclesiapdf-cli", "--json", "search", &zlib_str, "deflate"]);
    let search_json: Value = serde_json::from_str(&search_out).expect("search json");
    assert!(search_json["total_hits"].as_u64().is_some_and(|n| n > 0));

    // 4. merge --json
    let merged_path = dir.join("merged.pdf");
    let merged_str = merged_path.to_string_lossy().into_owned();
    let merge_out = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "merge",
        &base_str,
        &vector_str,
        "-o",
        &merged_str,
    ]);
    let merge_json: Value = serde_json::from_str(&merge_out).expect("merge json");
    assert_eq!(merge_json["pages_written"], 3);
    assert_eq!(
        MuDocument::open(&merged_path)
            .expect("open merged")
            .page_count()
            .expect("pages"),
        3
    );

    // 5. split --json
    let split_dir = dir.join("split");
    let split_dir_str = split_dir.to_string_lossy().into_owned();
    let split_out = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "split",
        &base_str,
        "--out-dir",
        &split_dir_str,
    ]);
    let split_json: Value = serde_json::from_str(&split_out).expect("split json");
    assert_eq!(split_json["files"].as_array().map(Vec::len), Some(2));

    // 6. compress --json
    let compressed_path = dir.join("compressed.pdf");
    let compressed_str = compressed_path.to_string_lossy().into_owned();
    let compress_out = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "compress",
        &zlib_str,
        "-o",
        &compressed_str,
        "--preset",
        "ebook",
    ]);
    let compress_json: Value = serde_json::from_str(&compress_out).expect("compress json");
    assert!(compress_json["bytes_after"].as_u64().is_some_and(|b| b > 0));
    assert!(MuDocument::open(&compressed_path).is_ok());

    // 7. ocr --engine test --json (adds searchable Tr 3 layer to heavy-vector.pdf)
    let ocr_path = dir.join("ocr.pdf");
    let ocr_str = ocr_path.to_string_lossy().into_owned();
    let ocr_out = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "ocr",
        &vector_str,
        "-o",
        &ocr_str,
        "--engine",
        "test",
        "--test-text",
        "VERIFIED_CLI_OCR_TEXT",
    ]);
    let ocr_json: Value = serde_json::from_str(&ocr_out).expect("ocr json");
    assert_eq!(ocr_json["pages_ocred"], 1);
    let ocr_doc = MuDocument::open(&ocr_path).expect("reopen ocr");
    let extracted = ocr_doc
        .load_page(0)
        .expect("p0")
        .text(None)
        .expect("stext")
        .text()
        .expect("text");
    assert!(extracted.contains("VERIFIED_CLI_OCR_TEXT"));

    // 8. redact --pattern ... --json (and verify zero remaining occurrences)
    let redacted_path = dir.join("redacted.pdf");
    let redacted_str = redacted_path.to_string_lossy().into_owned();
    let redact_out = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "redact",
        &ocr_str,
        "-o",
        &redacted_str,
        "--pattern",
        "VERIFIED_CLI_OCR_TEXT",
    ]);
    let redact_json: Value = serde_json::from_str(&redact_out).expect("redact json");
    assert_eq!(redact_json["verified_clean"], true);
    assert!(
        redact_json["redactions_applied"]
            .as_u64()
            .is_some_and(|n| n >= 1)
    );

    // 9. export (xfdf, w3c, markdown, flattened)
    let xfdf_path = dir.join("annots.xfdf");
    let xfdf_str = xfdf_path.to_string_lossy().into_owned();
    run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "export",
        &base_str,
        "--format",
        "xfdf",
        "-o",
        &xfdf_str,
    ]);
    let xfdf_xml = fs::read_to_string(&xfdf_path).expect("read xfdf");
    assert!(xfdf_xml.contains("<xfdf"));

    let md_path = dir.join("doc.md");
    let md_str = md_path.to_string_lossy().into_owned();
    run_ok(&[
        "ecclesiapdf-cli",
        "export",
        &base_str,
        "--format",
        "markdown",
        "-o",
        &md_str,
    ]);
    let md_text = fs::read_to_string(&md_path).expect("read md");
    assert!(md_text.contains("## Page 1"));

    let flat_path = dir.join("flat.pdf");
    let flat_str = flat_path.to_string_lossy().into_owned();
    run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "export",
        &base_str,
        "--format",
        "flattened",
        "-o",
        &flat_str,
    ]);
    assert!(MuDocument::open(&flat_path).is_ok());

    // 10. render --page 0 -o out.png
    let png_path = dir.join("page0.png");
    let png_str = png_path.to_string_lossy().into_owned();
    run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "render",
        &base_str,
        "--page",
        "0",
        "--width",
        "160",
        "-o",
        &png_str,
    ]);
    let png_bytes = fs::read(&png_path).expect("read png");
    assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

    // 11. run <tool> --json AND run <script.json>
    let inline_args = json!({ "path": base_str }).to_string();
    let run_single = run_ok(&["ecclesiapdf-cli", "run", "doc.info", "--json", &inline_args]);
    let run_single_json: Value = serde_json::from_str(&run_single).expect("run single");
    assert_eq!(run_single_json["page_count"], 2);

    let script_path = dir.join("script.json");
    let script_body = json!([
        { "tool": "doc.info", "arguments": { "path": base_str } },
        { "tool": "doc.outline", "arguments": { "path": base_str } }
    ]);
    fs::write(&script_path, script_body.to_string()).expect("write script");
    let script_out = run_ok(&["ecclesiapdf-cli", "run", &script_path.to_string_lossy()]);
    let script_json: Value = serde_json::from_str(&script_out).expect("script json");
    assert_eq!(script_json["ok"], true);
    assert_eq!(script_json["results"].as_array().map(Vec::len), Some(2));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn all_full_registry_tools_have_valid_schemas_and_examples() {
    let reg = build_full_tool_registry();
    for spec in reg.specs() {
        assert!(
            validate_json(&spec.example_input, &spec.input_schema).is_ok(),
            "schema validation failed for {}",
            spec.name
        );
    }
}

#[test]
fn binary_process_mcp_and_exit_codes_work() {
    let bin = env!("CARGO_BIN_EXE_ecclesiapdf-cli");
    let corpus_dir = fs::canonicalize(corpus("base14-outline-annot.pdf"))
        .expect("corpus")
        .parent()
        .expect("parent")
        .to_path_buf();

    // Invalid CLI args -> exit code 2.
    let bad = Command::new(bin)
        .arg("nonexistent-cmd")
        .output()
        .expect("run binary");
    assert_eq!(bad.status.code(), Some(2));

    // Real MCP subprocess over stdin/stdout with --root confinement.
    let mut child = Command::new(bin)
        .args(["mcp", "--root", &corpus_dir.to_string_lossy()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");

    let reqs = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "doc.info", "arguments": { "path": "base14-outline-annot.pdf" } } }).to_string(),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "doc.info", "arguments": { "path": "../../Cargo.toml" } } }).to_string(),
    ]
    .join("\n");

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(reqs.as_bytes()).expect("write stdin");
        stdin.write_all(b"\n").expect("newline");
    }
    let out = child.wait_with_output().expect("wait mcp");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["result"]["isError"], false);
    assert_eq!(lines[1]["result"]["structuredContent"]["page_count"], 2);
    assert_eq!(lines[2]["result"]["isError"], true);
}

#[test]
fn document_control_host_and_mcp_work_together() {
    let reg = build_full_tool_registry();
    let corpus_dir = fs::canonicalize(corpus("base14-outline-annot.pdf"))
        .expect("corpus")
        .parent()
        .expect("parent")
        .to_path_buf();

    // Also verify McpServer directly with the full registry.
    let mut server = McpServer::new(&reg, Some(&corpus_dir)).expect("mcp");
    let mut out = Vec::new();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "annot.export",
            "arguments": { "path": "base14-outline-annot.pdf", "format": "xfdf" }
        }
    })
    .to_string();
    server
        .serve(Cursor::new(req.as_bytes()), &mut out)
        .expect("serve");
    let resp: Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(resp["result"]["isError"], false);
    assert_eq!(resp["result"]["structuredContent"]["format"], "xfdf");

    // Verify DocumentControlHost over real loopback server.
    let token = ControlToken::generate(ControlCapability::all());
    let server = LoopbackControlServer::bind(
        "127.0.0.1:0".parse().expect("addr"),
        vec![token.clone()],
        FrameCodec::Ndjson,
    )
    .expect("bind");
    let addr = server.addr();
    let handle = std::thread::spawn(move || {
        let mut host = DocumentControlHost::new(reg, ToolContext::default());
        server.serve(&mut host, Some(4)).expect("serve 4");
    });

    let mut client = ControlClient::new(
        LoopbackTransport::new(addr, FrameCodec::Ndjson),
        token.as_str(),
    );
    let open = client
        .send(ControlCommand::OpenDocument {
            path: corpus("base14-outline-annot.pdf")
                .to_string_lossy()
                .into_owned(),
        })
        .expect("open");
    assert!(open.ok);
    assert_eq!(open.result["page_count"], 2);

    let jump = client
        .send(ControlCommand::JumpToPage { page: 1 })
        .expect("jump");
    assert!(jump.ok);
    assert_eq!(jump.result["current_page"], 1);

    let shot = client
        .send(ControlCommand::Screenshot {
            output: None,
            page: None,
            dpi: Some(72),
        })
        .expect("screenshot");
    assert!(shot.ok);
    assert!(
        shot.result["png_base64"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    let mut bad_client = ControlClient::new(
        LoopbackTransport::new(addr, FrameCodec::Ndjson),
        "bad-token",
    );
    let denied = bad_client
        .send(ControlCommand::InspectState)
        .expect("denied");
    assert!(!denied.ok);
    assert_eq!(
        denied.error.as_ref().map(|e| e.code),
        Some(ControlErrorCode::Unauthorized)
    );

    handle.join().expect("join");
}

/// Minimal valid 279-byte bi-level DjVu (`192x256 @ 300 DPI`).
const SAMPLE_BILEVEL_DJVU: &[u8] = &[
    0x41, 0x54, 0x26, 0x54, 0x46, 0x4f, 0x52, 0x4d, 0x00, 0x00, 0x01, 0x0b, 0x44, 0x4a, 0x56, 0x55,
    0x49, 0x4e, 0x46, 0x4f, 0x00, 0x00, 0x00, 0x0a, 0x00, 0xc0, 0x01, 0x00, 0x18, 0x00, 0x2c, 0x01,
    0x16, 0x01, 0x53, 0x6a, 0x62, 0x7a, 0x00, 0x00, 0x00, 0xed, 0x80, 0xbe, 0xd4, 0x52, 0x02, 0x66,
    0xe0, 0xa6, 0xfc, 0xbb, 0x1a, 0xf4, 0x41, 0x63, 0x9a, 0x98, 0x32, 0xcb, 0xc0, 0xf0, 0x64, 0xc8,
    0x58, 0x79, 0x6b, 0x24, 0x30, 0x08, 0x79, 0x99, 0x4b, 0x25, 0x59, 0xda, 0x08, 0xcc, 0x97, 0x66,
    0x1d, 0x81, 0xd9, 0x61, 0xa4, 0x27, 0xf9, 0x2b, 0xec, 0x93, 0x09, 0xa5, 0x94, 0x9d, 0xa3, 0x4d,
    0xad, 0xb4, 0x8f, 0xdc, 0xee, 0x8a, 0x0a, 0xb0, 0x6a, 0xb5, 0xd7, 0xbe, 0x26, 0xdd, 0x30, 0x25,
    0xc1, 0x66, 0x55, 0xaf, 0xaf, 0xc2, 0x6a, 0x28, 0xae, 0xbd, 0xc4, 0x19, 0x92, 0xbe, 0x12, 0x86,
    0x7c, 0x54, 0xd1, 0xaa, 0xf8, 0x73, 0x3c, 0x16, 0x44, 0x63, 0x75, 0x98, 0x08, 0xeb, 0xed, 0x4a,
    0xde, 0xf9, 0x4b, 0x15, 0xbd, 0x65, 0x39, 0x6c, 0x22, 0xda, 0xe6, 0xc8, 0x7d, 0x94, 0xab, 0x6a,
    0xa7, 0x1c, 0x16, 0xe9, 0xea, 0xa8, 0x0c, 0x37, 0x65, 0xb8, 0xf3, 0x41, 0xc9, 0xfa, 0xa9, 0xcd,
    0x5c, 0xe3, 0xd9, 0xb0, 0xbf, 0x18, 0x45, 0x00, 0xe5, 0x9c, 0x9b, 0x70, 0x68, 0x47, 0x0a, 0xb1,
    0xb9, 0x85, 0x4d, 0xef, 0x57, 0xfe, 0x99, 0xbc, 0xcd, 0xda, 0x1c, 0x8a, 0xbe, 0x21, 0x7b, 0xb4,
    0x65, 0xfc, 0xed, 0x62, 0x56, 0x93, 0x2c, 0xa5, 0x82, 0x07, 0x99, 0xd9, 0x88, 0x6b, 0x81, 0x37,
    0xa5, 0x9c, 0x71, 0x12, 0xbc, 0xb4, 0xe2, 0xa8, 0x82, 0x8b, 0x15, 0x7d, 0x96, 0x42, 0x46, 0x1d,
    0x57, 0xc9, 0x09, 0x6b, 0x64, 0xa8, 0x17, 0x0a, 0x39, 0x01, 0xa2, 0x62, 0x6d, 0x6a, 0x7d, 0x7b,
    0x91, 0xa9, 0xc7, 0x13, 0xaf, 0x6e, 0x59, 0xb9, 0xb9, 0xdb, 0x73, 0xac, 0x2f, 0x7d, 0xce, 0x0d,
    0x29, 0x93, 0x5c, 0x31, 0x07, 0x8d, 0xdf,
];

fn build_minimal_epub() -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("mimetype", stored).expect("mimetype");
        zip.write_all(b"application/epub+zip").expect("write mime");

        zip.start_file("META-INF/container.xml", deflated)
            .expect("container");
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        )
        .expect("write container");

        zip.start_file("OEBPS/content.opf", deflated).expect("opf");
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:ecclesiapdf-cli-epub</dc:identifier>
    <dc:title>CLI Ebook Fixture</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#,
        )
        .expect("write opf");

        zip.start_file("OEBPS/ch1.xhtml", deflated).expect("ch1");
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <head><title>Chapter One</title></head>
  <body>
    <h1>Chapter One</h1>
    <p>CLI EPUB conversion fixture text.</p>
  </body>
</html>"#,
        )
        .expect("write ch1");

        zip.finish().expect("finish epub");
    }
    cursor.into_inner()
}

fn build_minimal_svg() -> Vec<u8> {
    br##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="300" height="150" viewBox="0 0 300 150">
  <rect x="0" y="0" width="300" height="150" fill="#ffffff"/>
  <text x="24" y="80" font-size="20" fill="#111111">CLI SVG Fixture</text>
</svg>"##
        .to_vec()
}

struct TestZpEncoder {
    a: u32,
    low: u32,
    bits: Vec<u8>,
}

impl TestZpEncoder {
    fn new() -> Self {
        Self {
            a: 0,
            low: 0,
            bits: Vec::new(),
        }
    }

    fn add_low(&mut self, delta: u32) {
        self.low += delta;
        if self.low >= 0x10000 {
            self.low -= 0x10000;
            let mut i = self.bits.len();
            while i > 0 {
                i -= 1;
                if self.bits[i] == 0 {
                    self.bits[i] = 1;
                    return;
                }
                self.bits[i] = 0;
            }
        }
    }

    fn shift_out(&mut self, count: u32) {
        for _ in 0..count {
            let bit = ((self.low >> 15) & 1) as u8;
            self.bits.push(bit);
            self.low = (self.low << 1) & 0xffff;
        }
    }

    fn count_leading_ones_u16(mut x: u16) -> u32 {
        let mut n = 0u32;
        while (x & 0x8000) != 0 {
            n += 1;
            x <<= 1;
        }
        n
    }

    fn encode_passthrough(&mut self, bit: bool) {
        let z = 0x8000u32 + (self.a >> 1);
        if bit {
            let a_tmp = (self.a + (0x10000 - z)) as u16;
            let shift = Self::count_leading_ones_u16(a_tmp);
            self.shift_out(shift);
            self.a = ((u32::from(a_tmp)) << shift) & 0xffff;
        } else {
            self.add_low(z - self.a);
            self.shift_out(1);
            self.a = (z << 1) & 0xffff;
        }
    }

    fn encode_bit(&mut self, bit: bool, ctx: &mut u8) {
        use djvu_rs::zp::tables::{DN, M, P, UP};
        let st = usize::from(*ctx);
        let mps = (st & 1) != 0;
        let z = self.a + u32::from(P[st]);
        let boundary = 0x6000 + ((self.a + z) >> 2);
        let z_clamped = z.min(boundary);

        if bit == mps {
            if z <= 0x7fff {
                self.add_low(z - self.a);
                self.a = z;
            } else {
                if self.a >= u32::from(M[st]) {
                    *ctx = UP[st];
                }
                self.add_low(z_clamped - self.a);
                self.shift_out(1);
                self.a = (z_clamped << 1) & 0xffff;
            }
        } else {
            let a_tmp = (self.a + (0x10000 - z_clamped)) as u16;
            *ctx = DN[st];
            let shift = Self::count_leading_ones_u16(a_tmp);
            self.shift_out(shift);
            self.a = ((u32::from(a_tmp)) << shift) & 0xffff;
        }
    }

    fn encode_raw_bits(&mut self, val: u32, bit_count: u32) {
        for shift in (0..bit_count).rev() {
            self.encode_passthrough(((val >> shift) & 1) != 0);
        }
    }

    fn encode_context_bits(&mut self, ctx: &mut [u8], ctx_base: usize, val: u32, bit_count: u32) {
        let subtree_offset = ctx_base - 1;
        let mut n = 1usize;
        for shift in (0..bit_count).rev() {
            let bit = ((val >> shift) & 1) != 0;
            self.encode_bit(bit, &mut ctx[subtree_offset + n]);
            n = (n << 1) | usize::from(bit);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let half = (0x10000 - self.a) >> 1;
        self.add_low(half.max(1));
        self.shift_out(16);
        while !self.bits.len().is_multiple_of(8) {
            self.bits.push(0);
        }
        let mut out = Vec::with_capacity(self.bits.len() / 8 + 2);
        for chunk in self.bits.as_chunks::<8>().0 {
            let mut byte = 0u8;
            for &b in chunk {
                byte = (byte << 1) | b;
            }
            out.push(byte);
        }
        out.extend_from_slice(&[0x00, 0x00]);
        out
    }
}

fn test_bzz_encode(input: &[u8]) -> Vec<u8> {
    let mut zp = TestZpEncoder::new();
    let mut ctx = [0u8; 300];
    if !input.is_empty() {
        let n = input.len() + 1;
        let mut rotations: Vec<usize> = (0..n).collect();
        let sym_at = |idx: usize| -> i16 {
            if idx == input.len() {
                -1
            } else {
                i16::from(input[idx])
            }
        };
        rotations.sort_by(|&a, &b| {
            for off in 0..n {
                let sa = sym_at((a + off) % n);
                let sb = sym_at((b + off) % n);
                if sa != sb {
                    return sa.cmp(&sb);
                }
            }
            std::cmp::Ordering::Equal
        });
        let mut bwt_syms = Vec::with_capacity(n);
        for &start in &rotations {
            let prev = if start == 0 { n - 1 } else { start - 1 };
            bwt_syms.push(sym_at(prev));
        }

        zp.encode_raw_bits(n as u32, 24);
        zp.encode_passthrough(false);

        let mut mtf_order: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut freq_counts = [0u32; 4];
        let mut freq_add: u32 = 4;
        let mut last_mtf_pos: u32 = 3;

        for sym in bwt_syms {
            let mtf_pos: u32 = if sym < 0 {
                256
            } else {
                let b = sym as u8;
                mtf_order
                    .iter()
                    .position(|&x| x == b)
                    .expect("byte in mtf") as u32
            };
            let ctx_id = last_mtf_pos.min(2) as usize;
            let mut ctx_offset = 0usize;
            if mtf_pos == 0 {
                zp.encode_bit(true, &mut ctx[ctx_offset + ctx_id]);
            } else {
                zp.encode_bit(false, &mut ctx[ctx_offset + ctx_id]);
                ctx_offset += 3;
                if mtf_pos == 1 {
                    zp.encode_bit(true, &mut ctx[ctx_offset + ctx_id]);
                } else {
                    zp.encode_bit(false, &mut ctx[ctx_offset + ctx_id]);
                    ctx_offset += 3;
                    let levels: [(u32, u32, u32, usize); 7] = [
                        (2, 3, 1, 2),
                        (4, 7, 2, 4),
                        (8, 15, 3, 8),
                        (16, 31, 4, 16),
                        (32, 63, 5, 32),
                        (64, 127, 6, 64),
                        (128, 255, 7, 128),
                    ];
                    for (lo, hi, bits, step) in levels {
                        if mtf_pos >= lo && mtf_pos <= hi {
                            zp.encode_bit(true, &mut ctx[ctx_offset]);
                            zp.encode_context_bits(&mut ctx, ctx_offset + 1, mtf_pos - lo, bits);
                            break;
                        }
                        zp.encode_bit(false, &mut ctx[ctx_offset]);
                        ctx_offset += step;
                    }
                }
            }
            last_mtf_pos = mtf_pos;
            if sym >= 0 {
                let b = sym as u8;
                freq_add = freq_add.wrapping_add(freq_add);
                if freq_add > 0x1000_0000 {
                    freq_add >>= 24;
                    for f in &mut freq_counts {
                        *f >>= 24;
                    }
                }
                let mut combined = freq_add;
                if (mtf_pos as usize) < 4 {
                    combined = combined.saturating_add(freq_counts[mtf_pos as usize]);
                }
                let mut insert_at = mtf_pos as usize;
                while insert_at >= 4 {
                    mtf_order[insert_at] = mtf_order[insert_at - 1];
                    insert_at -= 1;
                }
                while insert_at > 0 && combined >= freq_counts[insert_at - 1] {
                    mtf_order[insert_at] = mtf_order[insert_at - 1];
                    freq_counts[insert_at] = freq_counts[insert_at - 1];
                    insert_at -= 1;
                }
                mtf_order[insert_at] = b;
                if insert_at < 4 {
                    freq_counts[insert_at] = combined;
                }
            }
        }
    }
    zp.encode_raw_bits(0, 24);
    zp.finish()
}

fn build_indirect_djvm(component_names: &[&str]) -> Vec<u8> {
    let n = component_names.len();
    let mut meta = Vec::new();
    for _ in 0..n {
        meta.extend_from_slice(&[0u8, 0u8, 0u8]);
    }
    meta.extend(std::iter::repeat_n(1u8, n));
    for name in component_names {
        meta.extend_from_slice(name.as_bytes());
        meta.push(0);
    }
    let bzz_meta = test_bzz_encode(&meta);

    let mut dirm = Vec::new();
    dirm.push(0x00); // indirect
    dirm.extend_from_slice(&(n as u16).to_be_bytes());
    dirm.extend_from_slice(&bzz_meta);

    let mut form_body = Vec::new();
    form_body.extend_from_slice(b"DJVM");
    form_body.extend_from_slice(b"DIRM");
    form_body.extend_from_slice(&(dirm.len() as u32).to_be_bytes());
    form_body.extend_from_slice(&dirm);
    if !dirm.len().is_multiple_of(2) {
        form_body.push(0);
    }

    let mut file = Vec::new();
    file.extend_from_slice(b"AT&TFORM");
    file.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
    file.extend_from_slice(&form_body);
    file
}

#[test]
fn djvu_convert_and_convert_pdf_cli_end_to_end() {
    let dir = temp_dir("converters-cli");
    let djvu_path = dir.join("scan.djvu");
    let epub_path = dir.join("book.epub");
    let svg_path = dir.join("diagram.svg");
    fs::write(&djvu_path, SAMPLE_BILEVEL_DJVU).expect("write djvu");
    fs::write(&epub_path, build_minimal_epub()).expect("write epub");
    fs::write(&svg_path, build_minimal_svg()).expect("write svg");

    let djvu_str = djvu_path.to_string_lossy().into_owned();
    let epub_str = epub_path.to_string_lossy().into_owned();
    let svg_str = svg_path.to_string_lossy().into_owned();

    // 1. djvu-convert --json -> PDF with forced deterministic OCR
    let djvu_pdf = dir.join("scan_ocr.pdf");
    let djvu_pdf_str = djvu_pdf.to_string_lossy().into_owned();
    let pdf_out = run_ok(&[
        "ecclesiapdf-cli",
        "djvu-convert",
        &djvu_str,
        "-o",
        &djvu_pdf_str,
        "--ocr",
        "force",
        "--ocr-engine",
        "test",
        "--test-text",
        "CLI OCR",
        "--json",
    ]);
    let pdf_json: Value = serde_json::from_str(&pdf_out).expect("djvu pdf json");
    assert_eq!(pdf_json["format"], "pdf");
    assert_eq!(pdf_json["converted_pages"], 1);
    assert_eq!(pdf_json["pages_ocred"], 1);

    let mupdf = MuDocument::open(&djvu_pdf).expect("open djvu pdf");
    let extracted = mupdf
        .load_page(0)
        .expect("p0")
        .text(None)
        .expect("stext")
        .text()
        .expect("text");
    assert!(
        extracted.contains("CLI") && extracted.contains("OCR"),
        "expected OCR text in converted PDF, got: {extracted:?}"
    );

    // 2. djvu-convert --json -> Reflowable EPUB (format inferred from .epub extension)
    let djvu_epub = dir.join("scan_reflow.epub");
    let djvu_epub_str = djvu_epub.to_string_lossy().into_owned();
    let reflow_out = run_ok(&[
        "ecclesiapdf-cli",
        "djvu-convert",
        &djvu_str,
        "-o",
        &djvu_epub_str,
        "--epub-layout",
        "reflowable",
        "--ocr",
        "force",
        "--ocr-engine",
        "test",
        "--test-text",
        "CLI OCR",
        "--json",
    ]);
    let reflow_json: Value = serde_json::from_str(&reflow_out).expect("djvu epub json");
    assert_eq!(reflow_json["format"], "epub");
    assert_eq!(reflow_json["pages_ocred"], 1);
    {
        let bytes = fs::read(&djvu_epub).expect("read reflow epub");
        let mut zip = ZipArchive::new(Cursor::new(bytes)).expect("open epub zip");
        let mut opf = String::new();
        zip.by_name("OEBPS/content.opf")
            .expect("opf")
            .read_to_string(&mut opf)
            .expect("read opf");
        assert!(opf.contains("reflowable"));
        let mut ch1 = String::new();
        zip.by_name("OEBPS/chapter-0001.xhtml")
            .expect("ch1")
            .read_to_string(&mut ch1)
            .expect("read ch1");
        assert!(ch1.contains("CLI OCR"));
    }

    // 3. djvu-convert batch with 1 valid + 1 corrupt file -> emits JSON summary AND non-zero exit
    let batch_in = dir.join("batch_in");
    fs::create_dir_all(&batch_in).expect("create batch_in");
    fs::write(batch_in.join("good.djvu"), SAMPLE_BILEVEL_DJVU).expect("write good");
    fs::write(batch_in.join("broken.djvu"), b"NOT_DJVU").expect("write broken");
    let batch_out = dir.join("batch_out");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_cli_with_io(
        [
            "ecclesiapdf-cli",
            "--json",
            "djvu-convert",
            &batch_in.to_string_lossy(),
            "--out-dir",
            &batch_out.to_string_lossy(),
        ],
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, CliExit::Processing);
    let batch_json: Value = serde_json::from_slice(&stdout).expect("valid batch json");
    assert_eq!(batch_json["ok"], false);
    assert_eq!(batch_json["succeeded"], 1);
    assert_eq!(batch_json["failed"], 1);

    // 4. Directory input with -o returns CliExit::Usage
    let mut out_dir_err = Vec::new();
    let mut err_dir_err = Vec::new();
    let dir_code = run_cli_with_io(
        [
            "ecclesiapdf-cli",
            "djvu-convert",
            &batch_in.to_string_lossy(),
            "-o",
            &dir.join("invalid.pdf").to_string_lossy(),
        ],
        &mut out_dir_err,
        &mut err_dir_err,
    );
    assert_eq!(dir_code, CliExit::Usage);

    // 5. convert-pdf --json on EPUB, SVG, and DjVu delegation
    let epub_pdf = dir.join("book.pdf");
    let epub_pdf_str = epub_pdf.to_string_lossy().into_owned();
    let epub_res = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "convert-pdf",
        &epub_str,
        "-o",
        &epub_pdf_str,
        "--paper",
        "letter",
        "--orientation",
        "portrait",
        "--margin",
        "36",
        "--font-size",
        "12",
    ]);
    let epub_json: Value = serde_json::from_str(&epub_res).expect("epub pdf json");
    assert!(epub_json["page_count"].as_u64().is_some_and(|n| n >= 1));
    assert!(MuDocument::open(&epub_pdf).is_ok());

    let svg_pdf = dir.join("diagram.pdf");
    let svg_pdf_str = svg_pdf.to_string_lossy().into_owned();
    let svg_res = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "convert-pdf",
        &svg_str,
        "-o",
        &svg_pdf_str,
    ]);
    let svg_json: Value = serde_json::from_str(&svg_res).expect("svg pdf json");
    assert_eq!(svg_json["page_count"], 1);
    let svg_doc = MuDocument::open(&svg_pdf).expect("open svg pdf");
    let svg_text = svg_doc
        .load_page(0)
        .expect("p0")
        .text(None)
        .expect("stext")
        .text()
        .expect("text");
    assert!(svg_text.contains("CLI SVG Fixture"));

    let djvu_via_convert_pdf = dir.join("djvu_delegated.pdf");
    let djvu_del_str = djvu_via_convert_pdf.to_string_lossy().into_owned();
    let djvu_del_res = run_ok(&[
        "ecclesiapdf-cli",
        "--json",
        "convert-pdf",
        &djvu_str,
        "-o",
        &djvu_del_str,
    ]);
    let djvu_del_json: Value = serde_json::from_str(&djvu_del_res).expect("djvu delegated json");
    assert_eq!(djvu_del_json["page_count"], 1);
    assert!(MuDocument::open(&djvu_via_convert_pdf).is_ok());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn agent_tools_djvu_convert_and_convert_to_pdf_enforce_root_confinement() {
    let dir = temp_dir("tools-confinement");
    let root = dir.join("sandbox");
    fs::create_dir_all(&root).expect("create sandbox");

    let secret_djvu = dir.join("secret.djvu");
    fs::write(&secret_djvu, SAMPLE_BILEVEL_DJVU).expect("write secret.djvu");
    let secret_svg = dir.join("secret.svg");
    fs::write(&secret_svg, build_minimal_svg()).expect("write secret.svg");

    let good_djvu = root.join("good.djvu");
    fs::write(&good_djvu, SAMPLE_BILEVEL_DJVU).expect("write good.djvu");
    let good_epub = root.join("good.epub");
    fs::write(&good_epub, build_minimal_epub()).expect("write good.epub");
    let evil_indirect = root.join("evil_indirect.djvu");
    fs::write(&evil_indirect, build_indirect_djvm(&["../secret.djvu"]))
        .expect("write evil_indirect.djvu");

    let reg = build_full_tool_registry();
    let ctx = ToolContext::with_root(&root).expect("with_root");

    // 1. doc.djvu_convert succeeds inside root
    let djvu_res = reg
        .execute(
            &ctx,
            "doc.djvu_convert",
            &json!({
                "path": "good.djvu",
                "output": "out/good.pdf",
                "preset": "balanced",
                "ocr": "force",
                "ocr_engine": "test",
                "test_text": "TOOL OCR"
            }),
        )
        .expect("doc.djvu_convert inside root");
    assert_eq!(djvu_res["converted_pages"], 1);
    assert_eq!(djvu_res["pages_ocred"], 1);
    assert!(root.join("out/good.pdf").exists());

    // 2. doc.convert_to_pdf succeeds inside root
    let ebook_res = reg
        .execute(
            &ctx,
            "doc.convert_to_pdf",
            &json!({
                "path": "good.epub",
                "output": "out/book.pdf",
                "paper": "a5",
                "orientation": "portrait",
                "margin_pt": 36.0,
                "font_size_pt": 11.0
            }),
        )
        .expect("doc.convert_to_pdf inside root");
    assert!(ebook_res["page_count"].as_u64().is_some_and(|n| n >= 1));
    assert!(root.join("out/book.pdf").exists());

    // 3. Direct `..` path escape rejected for doc.djvu_convert
    let djvu_escape = reg
        .execute(
            &ctx,
            "doc.djvu_convert",
            &json!({
                "path": "../secret.djvu",
                "output": "out/escaped.pdf"
            }),
        )
        .expect_err("direct .. escape must fail for doc.djvu_convert");
    assert!(
        matches!(djvu_escape, ToolError::PathDenied { .. }),
        "expected PathDenied, got {djvu_escape:?}"
    );

    // 4. Direct `..` path escape rejected for doc.convert_to_pdf
    let ebook_escape = reg
        .execute(
            &ctx,
            "doc.convert_to_pdf",
            &json!({
                "path": "../secret.svg",
                "output": "out/escaped_svg.pdf"
            }),
        )
        .expect_err("direct .. escape must fail for doc.convert_to_pdf");
    assert!(
        matches!(ebook_escape, ToolError::PathDenied { .. }),
        "expected PathDenied, got {ebook_escape:?}"
    );

    // 5. Indirect DjVu DIRM `../secret.djvu` escape rejected by allowed_root confinement
    let indirect_escape = reg
        .execute(
            &ctx,
            "doc.djvu_convert",
            &json!({
                "path": "evil_indirect.djvu",
                "output": "out/indirect_escaped.pdf"
            }),
        )
        .expect_err("indirect DIRM ../secret.djvu escape must fail");
    assert!(
        matches!(indirect_escape, ToolError::PathDenied { .. }),
        "expected PathDenied for indirect DIRM escape, got {indirect_escape:?}"
    );
    assert!(!root.join("out/indirect_escaped.pdf").exists());

    // 6. Indirect DjVu DIRM escape ALSO rejected when routed through doc.convert_to_pdf
    let indirect_pdf_escape = reg
        .execute(
            &ctx,
            "doc.convert_to_pdf",
            &json!({
                "path": "evil_indirect.djvu",
                "output": "out/indirect_pdf_escaped.pdf"
            }),
        )
        .expect_err("indirect DIRM escape via doc.convert_to_pdf must fail");
    assert!(
        matches!(indirect_pdf_escape, ToolError::PathDenied { .. }),
        "expected PathDenied for indirect DIRM escape via doc.convert_to_pdf, got {indirect_pdf_escape:?}"
    );
    assert!(!root.join("out/indirect_pdf_escaped.pdf").exists());

    let _ = fs::remove_dir_all(&dir);
}
