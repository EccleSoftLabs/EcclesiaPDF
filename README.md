# EcclesiaPDF

A fast, native, offline-first PDF, document, ink, and study workspace written in Rust.

## Highlights

- **Native rendering engine:** Built directly on MuPDF 1.28.7 with native support for PDF, EPUB, DjVu, XPS/OXPS, CBZ/CBR, MOBI/FB2, Markdown (with KaTeX-style vector math), SVG, and images.
- **Zero-lag digital ink & annotations:** Hardware-accelerated Direct2D / CoreGraphics / GTK / Android / iOS page canvas with fountain, ballpoint, pencil, highlighter, and laser pointer instruments, geometric shape recognition, full PDF annotation editing, callouts, layers, and XFDF round-tripping.
- **Built for deep study:** Instant offline multi-pack dictionary lookups, clickable word trails, bookmarkable study lists, built-in spaced-repetition vocabulary decks, margin notebooks, and reference hover popovers.
- **Multi-pane reader shell:** Split panes, stacked tab workspaces, customizable visual themes, adaptive night mode, live interface zoom, and a single-binary desktop footprint under 20 MB.
- **Privacy & offline-first:** Runs completely offline by default; optional online metadata lookups or user-configured AI endpoints require explicit opt-in.

## Repository Layout

```text
EcclesiaPDF/
├── .cargo/                 # Workspace cargo aliases (`cargo xtask`)
├── app/                    # NSH app manifest, themes, and locales
├── crates/                 # Flat single-purpose Rust workspace crates
│   ├── ai/                 # Optional RAG indexing and BYOK provider client
│   ├── app/                # Desktop shell, UI components, icons, and settings
│   ├── canvas/             # Platform-neutral page layout, viewport, input, and overlays
│   ├── canvas-android/     # Android JNI canvas backend
│   ├── canvas-gtk/         # Linux GTK/Cairo canvas backend
│   ├── canvas-ios/         # iOS UIKit/CoreGraphics canvas backend
│   ├── canvas-mac/         # macOS AppKit/CoreGraphics canvas backend
│   ├── canvas-win/         # Windows Direct2D/DirectComposition canvas backend
│   ├── cli/                # Headless document inspection and conversion CLI
│   ├── core/               # Document model, annotations, forms, signing, page ops
│   ├── features/           # Dictionary, vocabulary, search, OCR, sync, study workflows
│   ├── ink/                # Pressure/tilt ink strokes, shapes, and prediction
│   ├── mupdf/              # Safe Rust wrapper around MuPDF
│   ├── mupdf-sys/          # Low-level FFI and C/C++ build integration
│   ├── packs/              # Signed offline pack manifest and archive installer
│   ├── platform/           # OS file associations, printing, icons, and dialogs
│   ├── store/              # SQLite + FTS5 library and workspace persistence
│   ├── text/               # Unicode text extraction, BiDi, and selection geometry
│   └── xtask/              # Workspace verification, packaging, and vendoring CLI
├── platforms/              # Platform packaging, icons, installers, and Android Kotlin bridge
│   ├── android/
│   ├── linux/
│   ├── macos/
│   └── windows/
├── tests/                  # Corpus, fuzz targets, golden fixtures, interop, and budgets
└── vendor/                 # Vendored upstream libraries, MuPDF patches, and update scripts
```

## Building & Testing

### Prerequisites

- Rust toolchain pinned in `rust-toolchain.toml` (edition 2024)
- C/C++ compiler toolchain (MSVC on Windows, Clang/GCC on macOS/Linux)
- Windows 10/11 SDK for the Windows Direct2D canvas and MSI packaging

### Common Commands

```powershell
# Run workspace lints and unit tests
cargo xtask verify

# Build the release desktop executable
cargo build --release -p ecclesia-app

# Build a Windows MSI installer
cargo xtask dist --release 1

# Validate an MSI installer (schema, dialogs, size budget, unpack SHA-256)
cargo xtask test-msi
```

## License & Third-Party Software

EcclesiaPDF is licensed under the GNU Affero General Public License v3.0 ([LICENSE](LICENSE)), matching vendored Artifex MuPDF. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [vendor/README.md](vendor/README.md) for upstream libraries, patch series details, and license notices.
