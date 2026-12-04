# Third-party code

Everything here is vendored directly from upstream open-source projects and compiled by `crates/ecclesia-mupdf-sys`. Do not edit `mupdf/` ad hoc: every change to `mupdf/` is tracked as one of the 7 clean patches in `mupdf-patches/`.

| Folder | What | Source |
| --- | --- | --- |
| `mupdf/` | Upstream **Artifex MuPDF 1.28.7** (`7f219ad862f17bb33eb1f4f716a8c03c1b588d9e`), plus EcclesiaPDF's 7 clean patches | `ArtifexSoftware/mupdf` tag `1.28.7` |
| `mupdf-patches/` | 7 clean, non-overlapping EcclesiaPDF patches (`0001`–`0007`) applied directly onto upstream MuPDF `1.28.7` | EcclesiaPDF (see `mupdf-patches/README.md`) |
| `amalgamations/` | Standard upstream C/C++ libraries needed by MuPDF (`a-brotli`, `a-extract`, `a-freetype`, `a-gumbo`, `a-harfbuzz`, `a-jbig2dec`, `a-lcms2`, `a-libwebp`, `a-mujs`, `a-openjpeg`, `a-zlib`, `libjpeg-turbo`, `cmark-gfm`, `tesseract`, `leptonica`, `zxing-cpp`, `zint`, `a-libarchive`, `a-bzip2`, `liblzma`) in fast single-TU amalgamation form | Artifex MuPDF `thirdparty/` & official upstream repos (`versions.txt`) |

Note: EcclesiaPDF's own MuPDF extensions (built-in font callback bridge, HarfBuzz allocator, pure-Rust `jxl-oxide` JPEG-XL bridge, native GB/T 33190 OFD handler, and POSIX libarchive stubs) live under `crates/ecclesia-mupdf-sys/csrc/ecclesia/` and `crates/ecclesia-mupdf/src/`. No `third_party/sumatra/` or `jxldec/` code remains.

## Updating Upstream MuPDF

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-mupdf.ps1 -Tag <new-tag>
```

## Licences

Each library keeps its upstream licence file (`LICENSE`, `COPYING`, or source headers). MuPDF is AGPL-3.0 (commercial licensing available from Artifex). The dependency libraries are permissively licensed (FreeType, HarfBuzz, zlib, libjpeg-turbo, libwebp, brotli, openjpeg, lcms2, cmark-gfm, Tesseract/zxing-cpp Apache-2.0, Leptonica/libarchive BSD-2-Clause, zint BSD-3-Clause, liblzma 0BSD, `jxl-oxide` MIT/Apache-2.0).
