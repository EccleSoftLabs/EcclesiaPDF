//! Batch tools, JSON-Schema tool runner, MCP stdio server, and UI control client/host
//! on top of `ecclesia-core`, `ecclesia-mupdf`, `ecclesia-features`, and `ecclesia-store`
//! (plan E.1, E.2, E.3, E.4).

pub mod args;
pub mod commands;
pub mod dict_pack;
pub mod error;
pub mod mcp;
pub mod ocr_tools;

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use ecclesia_core::tools::ToolRegistry;

pub use error::{CliError, CliExit};

/// Builds a [`ToolRegistry`] containing all core tools plus `ecclesia-features` OCR (`doc.ocr`),
/// XFDF/W3C annotation export (`annot.export`), DjVu conversion (`doc.djvu_convert`), and
/// ebook/document-to-PDF conversion (`doc.convert_to_pdf`).
#[must_use]
pub fn build_full_tool_registry() -> ToolRegistry {
    let mut reg = ToolRegistry::with_defaults();
    ocr_tools::register_feature_tools(&mut reg);
    reg
}

/// Runs the CLI with process arguments, printing to stdout/stderr and returning an [`ExitCode`].
pub fn run_cli<I, S>(args: I) -> ExitCode
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_cli_with_io(args, &mut stdout, &mut stderr).code()
}

struct TrackingWriter<'a, W> {
    inner: &'a mut W,
    bytes_written: usize,
}

impl<W: Write> Write for TrackingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes_written = self.bytes_written.saturating_add(n);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Runs the CLI writing all output to `stdout` and errors to `stderr`.
#[must_use]
pub fn run_cli_with_io<I, S, W1, W2>(args: I, stdout: &mut W1, stderr: &mut W2) -> CliExit
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
    W1: Write,
    W2: Write,
{
    let parsed = match args::parse_args(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            let _ = writeln!(stderr, "error: {err}");
            return err.exit;
        }
    };
    let mut tracked = TrackingWriter {
        inner: stdout,
        bytes_written: 0,
    };
    if let Err(err) = commands::execute(&parsed, &mut tracked) {
        let wrote_stdout = tracked.bytes_written > 0;
        if parsed.json && !wrote_stdout {
            let payload = serde_json::json!({
                "ok": false,
                "exit_code": err.exit as u8,
                "error": err.message,
            });
            let _ = writeln!(stdout, "{payload}");
        } else {
            let _ = writeln!(stderr, "error: {err}");
        }
        return err.exit;
    }
    CliExit::Success
}
