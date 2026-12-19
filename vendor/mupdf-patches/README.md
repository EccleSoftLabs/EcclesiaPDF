# EcclesiaPDF MuPDF Patch Series

`vendor/mupdf` is **vanilla upstream Artifex MuPDF `1.28.7`** (`7f219ad862f17bb33eb1f4f716a8c03c1b588d9e`) plus the **7 clean, non-overlapping EcclesiaPDF patches** in this directory.

Every external extension (built-in font loader, HarfBuzz teardown-safe allocator, pure-Rust `jxl-oxide` JPEG-XL bridge, native GB/T 33190 OFD reader, and POSIX libarchive stubs) lives in [crates/mupdf-sys/csrc/ecclesia/](../../crates/mupdf-sys/csrc/ecclesia/) and [crates/mupdf/src/](../../crates/mupdf/src/).

## Patch Series (Base: Artifex MuPDF `1.28.7`)

Each patch touches a disjoint set of files so rebasing onto future upstream MuPDF releases (`1.28.8`, `1.29.0`, ...) is fast and mechanical via [vendor/scripts/update-mupdf.ps1](../scripts/update-mupdf.ps1) (or `cargo xtask update-mupdf --tag <tag>`).

| Patch | Purpose |
| --- | --- |
| `0001-ecclesia-core-performance-and-thread-safety.patch` | Thread-local HarfBuzz/OpenJPEG contexts, vectorizable 1-component grayscale pixmap subsampling, fast LTR BiDi skip, adaptive Type-1 shading grid refinement (up to 16x faster gradients), FreeType zlib+brotli WOFF2 decoding, bold system-font cache separation, XML mismatched-close-tag recovery, and `fz_run_display_list_image` / `fz_unwrap_display_list_image` vector replay |
| `0002-ecclesia-image-codecs-webp-jxl-jxr.patch` | WebP (`HAVE_WEBP` + RIFF ICCP), pure-Rust `jxl-oxide` JPEG-XL hook (`ecclesia/jxl_decode.h`), and Windows WIC JPEG-XR (`load-jxr-win.c`) |
| `0003-ecclesia-text-extraction-rtl-and-encodings.patch` | RTL/BiDi cluster preservation (`stext-device.c`), tight glyph-ink selection bounds for tall math fonts, coded glyph-name / CP-1251 ToUnicode recovery, and CP-1250 (`LATIN2`) form fallback |
| `0004-ecclesia-pdf-annotations-and-integrity.patch` | `/BM /Multiply` blend mode for highlighter ink and block highlights, rounded highlight corners, round-cap dotted borders, refined note/arrowhead/rich-text appearances, incremental-xref recovery snapshots, `pdf_add_embedded_file` undo balance, `/ParentTree` rearrange safety, stream preservation on `garbage=3`, `compress=flate/brotli`, OCG usage visibility, and JS render-thread error containment |
| `0005-ecclesia-html-epub-layout-and-windows-paths.patch` | Word-width shaping cache, off-page link skipping, user-stylesheet `!important` precedence, CSS `background-image` and `transform` + inline `position:absolute`, fixed-layout EPUB viewport sizing, EPUB 3 footnotes (`noteref`) and media links, table `<th>`/`<td>` baseline fixes, CJK generic font & justification, `pre-wrap`, `table margin:auto`, Knuth-Plass optimal justification, and Windows `\` path line-breaking (`UCDN_LINEBREAK_CLASS_SY`) |
| `0006-ecclesia-typst-hyphenation.patch` | Typst-parity Liang-Knuth hyphenation rules in `source/fitz/hyphen.c` |
| `0007-ecclesia-svg-typography-and-math.patch` | Named system font resolution in SVG `<text>` (`Cambria Math`, `STIX Two Math`, `Georgia`, etc.), full Unicode Mathematical Italic/Bold-Italic mapping (Latin, Greek, `\partial`, `\nabla`, `\imath`, `\jmath`), SVG `.class` CSS rules, `rgba()` alpha, `@font-face` base64 fonts, `<textPath>`, and data-URI media parameters |

## Upgrading Upstream MuPDF

```powershell
cargo xtask update-mupdf --tag 1.28.8
# or directly:
powershell -NoProfile -ExecutionPolicy Bypass -File vendor/scripts/update-mupdf.ps1 -Tag 1.28.8
```

Note: `vendor/mupdf` and `vendor/mupdf-patches/*.patch` use LF line endings throughout.
