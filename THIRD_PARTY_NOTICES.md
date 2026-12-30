# Third-Party Notices

EcclesiaPDF incorporates and links against open-source software components. Each vendored dependency under `vendor/` retains its upstream license file (`LICENSE`, `COPYING`, or source file headers).

## Core Vendored Components

| Component | Location | License | Notes |
| --- | --- | --- | --- |
| **Artifex MuPDF 1.28.7** | `vendor/mupdf/` | AGPL-3.0 (commercial licensing available from Artifex Software, Inc.) | Upstream release 1.28.7 plus EcclesiaPDF's clean patch series in `vendor/mupdf-patches/`. |
| **djvu-rs** | `vendor/djvu-rs/` | MIT / Apache-2.0 | Pure-Rust DjVu decoder integrated into document conversion. |
| **nsh-platform-windows** | `vendor/nsh-platform-windows/` | MIT / Apache-2.0 | Patched NSH Windows platform backend for soft-hyphen rendering and live UI scaling. |

## Vendored C/C++ Amalgamations (`vendor/amalgamations/`)

The following upstream libraries are compiled in single-translation-unit amalgamation form for MuPDF and document codecs (exact versions recorded in `vendor/amalgamations/versions.txt`):

- **FreeType**: FreeType License (FTL) / GPLv2
- **HarfBuzz**: Old MIT License
- **zlib**: zlib License
- **libjpeg-turbo**: IJG / Modified 3-clause BSD / zlib
- **libwebp**: 3-clause BSD License
- **Brotli**: MIT License
- **OpenJPEG**: 2-clause BSD License
- **Little CMS (lcms2)**: MIT License
- **Gumbo**: Apache-2.0 License
- **MuJS**: ISC License
- **jbig2dec**: AGPL-3.0 (Artifex Software, Inc.)
- **cmark-gfm**: 2-clause BSD License
- **Tesseract OCR**: Apache-2.0 License
- **Leptonica**: 2-clause BSD License
- **zxing-cpp**: Apache-2.0 License
- **Zint**: 3-clause BSD License
- **libarchive**: 2-clause BSD License
- **bzip2**: bzip2 License
- **liblzma (XZ Utils)**: 0BSD / Public Domain

## Rust Crate Dependencies

Direct and transitive Rust crates are locked in `Cargo.lock` and audited via `deny.toml` (including `nsh-*`, `nsh-ui` (Apache-2.0), `kubai-icons` and `kubai-icons-nsh` (MIT, [Kubai Icons](https://icons.kubai.design/)), `jxl-oxide`, `rusqlite` with bundled SQLite, `quick-xml`, `ed25519-dalek`, `sha2`, `ureq`, `zip`, `image`, `png`, `toml`, `serde_json`, `windows`, and `objc2`).

## Optional User-Installed Offline Packs

Offline dictionary and OCR packs installed by the user at runtime (such as FreeDict, Kaikki Wiktionary extracts, Open English WordNet, Princeton WordNet, GCIDE, Moby Thesaurus II, and Tesseract traineddata) remain governed by their respective upstream licenses and are not bundled inside the core EcclesiaPDF binary.
