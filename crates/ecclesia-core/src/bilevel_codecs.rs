//! Pure-Rust, 100% lossless bilevel image codecs and multi-page TIFF writer.
//!
//! Provides:
//! - [`BilevelBitmap`]: 1-bit MSB-first packed bitmap (`1` = foreground ink / black, `0` = white).
//! - [`encode_ccitt_g4`]: ITU-T T.6 (CCITT Group 4 / MMR) lossless encoder.
//! - [`encode_jbig2_page`] and [`encode_jbig2_batch`]: ITU-T T.88 (JBIG2) PDF-fragment lossless
//!   encoder with MQ arithmetic coding, Template 0 + TPGDON generic regions, and bit-for-bit
//!   exact-match symbol dictionaries with optional shared `/JBIG2Globals`.
//! - [`write_multipage_tiff`]: Little-Endian Classic TIFF (`II\x2A\x00`) writer supporting
//!   multi-page bilevel (CCITT Group 4), 8-bit grayscale (Deflate), and 8-bit RGB (Deflate).
//!
//! # PDF `/Decode` and `/DecodeParms` Polarity
//!
//! Verified bit-for-bit against MuPDF (`ecclesia_mupdf::Document`):
//! - **`/CCITTFaxDecode`** with `/DecodeParms << /K -1 /Columns W /Rows H >>` (default
//!   `/BlackIs1 false`, `/EndOfBlock true`):
//!   - `/ColorSpace /DeviceGray /BitsPerComponent 1`: use `/Decode [0 1]` (or omit `/Decode`).
//!   - `/ImageMask true /BitsPerComponent 1`: use `/Decode [0 1]` (or omit `/Decode`) so ink pixels
//!     paint with the active fill color and white pixels remain transparent.
//! - **`/JBIG2Decode`** (with optional `/DecodeParms << /JBIG2Globals N 0 R >>`):
//!   - `/ColorSpace /DeviceGray /BitsPerComponent 1`: use [`JBIG2_GRAY_DECODE`].
//!   - `/ImageMask true /BitsPerComponent 1`: use [`JBIG2_MASK_DECODE`].

use std::collections::HashMap;
use std::fmt;
use std::io::Write as _;

use flate2::Compression;
use flate2::write::ZlibEncoder;

/// PDF `/Decode` array for a 1-bit `/DeviceGray` image XObject encoded with [`encode_ccitt_g4`]
/// using default `/BlackIs1 false`.
pub const CCITT_G4_GRAY_DECODE: [f32; 2] = [0.0, 1.0];

/// PDF `/Decode` array for a 1-bit `/ImageMask true` XObject encoded with [`encode_ccitt_g4`]
/// using default `/BlackIs1 false` (paints ink pixels with current fill color).
pub const CCITT_G4_MASK_DECODE: [f32; 2] = [0.0, 1.0];

/// PDF `/Decode` array for a 1-bit `/DeviceGray` image XObject encoded with [`encode_jbig2_page`]
/// or [`encode_jbig2_batch`].
pub const JBIG2_GRAY_DECODE: [f32; 2] = [0.0, 1.0];

/// PDF `/Decode` array for a 1-bit `/ImageMask true` XObject encoded with [`encode_jbig2_page`]
/// or [`encode_jbig2_batch`] (paints ink pixels with current fill color).
pub const JBIG2_MASK_DECODE: [f32; 2] = [0.0, 1.0];

/// Maximum width or height (in pixels) for a connected component to be eligible for the JBIG2
/// exact-match symbol dictionary. Larger components are routed to a lossless residual generic
/// region.
const MAX_GLYPH_DIM: u32 = 64;

/// Error returned by bilevel bitmap construction, CCITT G4 / JBIG2 encoding, or TIFF writing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum BilevelCodecError {
    /// Image dimensions, page count, or coordinates are zero or overflow addressable limits.
    InvalidDimensions(String),
    /// Provided pixel buffer length does not match the expected byte size for the dimensions.
    BufferLengthMismatch {
        /// Required byte length.
        expected: usize,
        /// Actual byte length provided by the caller.
        actual: usize,
    },
    /// Compression or container serialization failed.
    EncodingFailed(String),
}

impl fmt::Display for BilevelCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions(msg) => write!(f, "invalid image dimensions: {msg}"),
            Self::BufferLengthMismatch { expected, actual } => {
                write!(
                    f,
                    "pixel buffer length mismatch: expected {expected} bytes, got {actual}"
                )
            }
            Self::EncodingFailed(msg) => write!(f, "bilevel codec encoding failed: {msg}"),
        }
    }
}

impl std::error::Error for BilevelCodecError {}

/// A 1-bit packed bilevel image with MSB-first bit ordering.
///
/// Bit `1` represents foreground ink (black) and bit `0` represents background (white).
/// Each row is byte-aligned with stride `(width as usize).div_ceil(8)` and unused trailing bits
/// in the last byte of every row are always cleared to `0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BilevelBitmap {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl BilevelBitmap {
    /// Creates a [`BilevelBitmap`] from row-aligned 1-bit MSB-first packed bytes.
    ///
    /// Unused trailing padding bits on each row (when `width % 8 != 0`) are masked to `0`.
    ///
    /// # Errors
    ///
    /// Returns [`BilevelCodecError::InvalidDimensions`] if `width == 0`, `height == 0`, or the
    /// required buffer size overflows `usize`. Returns [`BilevelCodecError::BufferLengthMismatch`]
    /// if `data.len()` does not equal `(width as usize).div_ceil(8) * (height as usize)`.
    pub fn try_new(width: u32, height: u32, mut data: Vec<u8>) -> Result<Self, BilevelCodecError> {
        let (row_stride, expected) = checked_bilevel_layout(width, height)?;
        if data.len() != expected {
            return Err(BilevelCodecError::BufferLengthMismatch {
                expected,
                actual: data.len(),
            });
        }
        let rem = width % 8;
        if rem != 0 {
            let mask = 0xFFu8 << (8 - rem);
            for row in data.chunks_exact_mut(row_stride) {
                if let Some(last) = row.last_mut() {
                    *last &= mask;
                }
            }
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Creates an all-white (`0`) [`BilevelBitmap`] of size `width` by `height`.
    ///
    /// # Errors
    ///
    /// Returns [`BilevelCodecError::InvalidDimensions`] if `width == 0`, `height == 0`, or the
    /// required buffer size overflows `usize`.
    pub fn new_white(width: u32, height: u32) -> Result<Self, BilevelCodecError> {
        let (_row_stride, expected) = checked_bilevel_layout(width, height)?;
        Ok(Self {
            width,
            height,
            data: vec![0u8; expected],
        })
    }

    /// Creates a [`BilevelBitmap`] by thresholding an 8-bit grayscale buffer (`0` = black,
    /// `255` = white).
    ///
    /// Pixels strictly darker than `threshold` (`pixel < threshold`) become ink (`1`), and all
    /// other pixels become white (`0`).
    ///
    /// # Errors
    ///
    /// Returns [`BilevelCodecError::InvalidDimensions`] if `width == 0`, `height == 0`, or the
    /// pixel count overflows `usize`. Returns [`BilevelCodecError::BufferLengthMismatch`] if
    /// `gray.len() != width * height`.
    pub fn from_gray_threshold(
        width: u32,
        height: u32,
        gray: &[u8],
        threshold: u8,
    ) -> Result<Self, BilevelCodecError> {
        let (row_stride, expected_bytes) = checked_bilevel_layout(width, height)?;
        let expected_pixels = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| {
                BilevelCodecError::InvalidDimensions("bitmap dimensions overflow usize".into())
            })?;
        if gray.len() != expected_pixels {
            return Err(BilevelCodecError::BufferLengthMismatch {
                expected: expected_pixels,
                actual: gray.len(),
            });
        }

        let mut data = vec![0u8; expected_bytes];
        let w = width as usize;
        for (y, gray_row) in gray.chunks_exact(w).enumerate() {
            let dst_row = &mut data[y * row_stride..(y + 1) * row_stride];
            for (x, &lum) in gray_row.iter().enumerate() {
                if lum < threshold {
                    dst_row[x >> 3] |= 0x80u8 >> (x & 7);
                }
            }
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Image width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Number of packed bytes per row: `(width as usize).div_ceil(8)`.
    #[must_use]
    pub fn row_stride(&self) -> usize {
        (self.width as usize).div_ceil(8)
    }

    /// Packed 1-bit MSB-first row data (`1` = ink, `0` = white).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// Returns `true` if the pixel at `(x, y)` is ink (`1`), or `false` if white (`0`) or out of
    /// bounds.
    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let stride = self.row_stride();
        let byte_idx = (y as usize) * stride + ((x as usize) >> 3);
        let mask = 0x80u8 >> (x & 7);
        (self.data[byte_idx] & mask) != 0
    }

    /// Sets the pixel at `(x, y)` to ink (`true`) or white (`false`). Out-of-bounds coordinates
    /// are ignored.
    pub fn set_pixel(&mut self, x: u32, y: u32, ink: bool) {
        if x >= self.width || y >= self.height {
            return;
        }
        let stride = self.row_stride();
        let byte_idx = (y as usize) * stride + ((x as usize) >> 3);
        let mask = 0x80u8 >> (x & 7);
        if ink {
            self.data[byte_idx] |= mask;
        } else {
            self.data[byte_idx] &= !mask;
        }
    }

    /// Returns `true` if every pixel in the bitmap is white (`0`).
    #[must_use]
    pub fn is_empty_ink(&self) -> bool {
        self.data.iter().all(|&b| b == 0)
    }
}

fn checked_bilevel_layout(width: u32, height: u32) -> Result<(usize, usize), BilevelCodecError> {
    if width == 0 || height == 0 {
        return Err(BilevelCodecError::InvalidDimensions(format!(
            "width ({width}) and height ({height}) must both be positive"
        )));
    }
    let row_stride = (width as usize).div_ceil(8);
    let total_bytes = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| BilevelCodecError::InvalidDimensions("bitmap size overflows usize".into()))?;
    Ok((row_stride, total_bytes))
}

/// Preferred compression codec for 1-bit foreground masks in MRC / scanned PDF output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MaskCodec {
    /// ITU-T T.88 JBIG2 lossless encoding (highest compression).
    #[default]
    Jbig2,
    /// ITU-T T.6 CCITT Group 4 lossless encoding (widely supported legacy standard).
    CcittG4,
    /// Raw 1-bit packed stream compressed with FlateDecode.
    Flate,
}

/// Encoding strategy for the lossless JBIG2 encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Jbig2Mode {
    /// Single Immediate Generic Region using Template 0 + TPGDON typical prediction.
    LosslessGeneric,
    /// Connected-component extraction with bit-for-bit exact-match symbol deduplication into a
    /// Symbol Dictionary (optionally shared via `/JBIG2Globals`), plus Text Region and residual
    /// Generic Region; automatically falls back to generic coding when smaller.
    #[default]
    ExactSymbolDictionary,
}

/// Result of encoding a batch of bilevel pages as PDF JBIG2 fragment streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jbig2EncodedBatch {
    /// Optional shared `/JBIG2Globals` stream containing segment `0` (page association `0`).
    pub globals: Option<Vec<u8>>,
    /// Per-page JBIG2 fragment streams (each with page association `1`).
    pub pages: Vec<Vec<u8>>,
}

/// Pixel payload for a single page passed to [`write_multipage_tiff`].
#[derive(Debug, Clone, Copy)]
pub enum TiffPageData<'a> {
    /// 1-bit bilevel page encoded with CCITT Group 4 (`Compression = 4`, `WhiteIsZero`).
    Bilevel(&'a BilevelBitmap),
    /// 8-bit grayscale page encoded with Adobe Deflate (`Compression = 8`, `BlackIsZero`).
    Gray8 {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Row-major 8-bit luminance samples (`width * height` bytes).
        pixels: &'a [u8],
    },
    /// 8-bit RGB page encoded with Adobe Deflate (`Compression = 8`, `RGB`).
    Rgb8 {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Row-major interleaved RGB samples (`width * height * 3` bytes).
        pixels: &'a [u8],
    },
}

/// Page specification (pixels plus DPI resolution) for [`write_multipage_tiff`].
#[derive(Debug, Clone, Copy)]
pub struct TiffPageInput<'a> {
    /// Image pixels and color format for this page.
    pub data: TiffPageData<'a>,
    /// Horizontal resolution in dots per inch (defaults to 72 if 0).
    pub dpi_x: u32,
    /// Vertical resolution in dots per inch (defaults to 72 if 0).
    pub dpi_y: u32,
}

// ============================================================================
// CCITT Group 4 (ITU-T T.6) Encoder
// ============================================================================

/// A single Modified Huffman codeword `(bits_value, bit_length)`.
#[derive(Clone, Copy)]
struct HuffCode {
    bits: u16,
    len: u8,
}

const fn hc(bits: u16, len: u8) -> HuffCode {
    HuffCode { bits, len }
}

/// ITU-T T.4 Table 1: White terminating codes for run lengths 0..=63.
const WHITE_TERM: [HuffCode; 64] = [
    hc(0b00110101, 8), // 0
    hc(0b000111, 6),   // 1
    hc(0b0111, 4),      // 2
    hc(0b1000, 4),      // 3
    hc(0b1011, 4),      // 4
    hc(0b1100, 4),      // 5
    hc(0b1110, 4),      // 6
    hc(0b1111, 4),      // 7
    hc(0b10011, 5),    // 8
    hc(0b10100, 5),    // 9
    hc(0b00111, 5),    // 10
    hc(0b01000, 5),    // 11
    hc(0b001000, 6),   // 12
    hc(0b000011, 6),   // 13
    hc(0b110100, 6),   // 14
    hc(0b110101, 6),   // 15
    hc(0b101010, 6),   // 16
    hc(0b101011, 6),   // 17
    hc(0b0100111, 7),  // 18
    hc(0b0001100, 7),  // 19
    hc(0b0001000, 7),  // 20
    hc(0b0010111, 7),  // 21
    hc(0b0000011, 7),  // 22
    hc(0b0000100, 7),  // 23
    hc(0b0101000, 7),  // 24
    hc(0b0101011, 7),  // 25
    hc(0b0010011, 7),  // 26
    hc(0b0100100, 7),  // 27
    hc(0b0011000, 7),  // 28
    hc(0b00000010, 8), // 29
    hc(0b00000011, 8), // 30
    hc(0b00011010, 8), // 31
    hc(0b00011011, 8), // 32
    hc(0b00010010, 8), // 33
    hc(0b00010011, 8), // 34
    hc(0b00010100, 8), // 35
    hc(0b00010101, 8), // 36
    hc(0b00010110, 8), // 37
    hc(0b00010111, 8), // 38
    hc(0b00101000, 8), // 39
    hc(0b00101001, 8), // 40
    hc(0b00101010, 8), // 41
    hc(0b00101011, 8), // 42
    hc(0b00101100, 8), // 43
    hc(0b00101101, 8), // 44
    hc(0b00000100, 8), // 45
    hc(0b00000101, 8), // 46
    hc(0b00001010, 8), // 47
    hc(0b00001011, 8), // 48
    hc(0b01010010, 8), // 49
    hc(0b01010011, 8), // 50
    hc(0b01010100, 8), // 51
    hc(0b01010101, 8), // 52
    hc(0b00100100, 8), // 53
    hc(0b00100101, 8), // 54
    hc(0b01011000, 8), // 55
    hc(0b01011001, 8), // 56
    hc(0b01011010, 8), // 57
    hc(0b01011011, 8), // 58
    hc(0b01001010, 8), // 59
    hc(0b01001011, 8), // 60
    hc(0b00110010, 8), // 61
    hc(0b00110011, 8), // 62
    hc(0b00110100, 8), // 63
];

/// ITU-T T.4 Table 2: White make-up codes for multiples of 64 (64..=1728).
const WHITE_MAKEUP: [HuffCode; 27] = [
    hc(0b11011, 5),      // 64
    hc(0b10010, 5),      // 128
    hc(0b010111, 6),     // 192
    hc(0b0110111, 7),    // 256
    hc(0b00110110, 8),   // 320
    hc(0b00110111, 8),   // 384
    hc(0b01100100, 8),   // 448
    hc(0b01100101, 8),   // 512
    hc(0b01101000, 8),   // 576
    hc(0b01100111, 8),   // 640
    hc(0b011001100, 9), // 704
    hc(0b011001101, 9), // 768
    hc(0b011010010, 9), // 832
    hc(0b011010011, 9), // 896
    hc(0b011010100, 9), // 960
    hc(0b011010101, 9), // 1024
    hc(0b011010110, 9), // 1088
    hc(0b011010111, 9), // 1152
    hc(0b011011000, 9), // 1216
    hc(0b011011001, 9), // 1280
    hc(0b011011010, 9), // 1344
    hc(0b011011011, 9), // 1408
    hc(0b010011000, 9), // 1472
    hc(0b010011001, 9), // 1536
    hc(0b010011010, 9), // 1600
    hc(0b011000, 6),     // 1664
    hc(0b010011011, 9), // 1728
];

/// ITU-T T.4 Table 1: Black terminating codes for run lengths 0..=63.
const BLACK_TERM: [HuffCode; 64] = [
    hc(0b0000110111, 10),   // 0
    hc(0b010, 3),             // 1
    hc(0b11, 2),              // 2
    hc(0b10, 2),              // 3
    hc(0b011, 3),             // 4
    hc(0b0011, 4),            // 5
    hc(0b0010, 4),            // 6
    hc(0b00011, 5),          // 7
    hc(0b000101, 6),         // 8
    hc(0b000100, 6),         // 9
    hc(0b0000100, 7),        // 10
    hc(0b0000101, 7),        // 11
    hc(0b0000111, 7),        // 12
    hc(0b00000100, 8),       // 13
    hc(0b00000111, 8),       // 14
    hc(0b000011000, 9),     // 15
    hc(0b0000010111, 10),   // 16
    hc(0b0000011000, 10),   // 17
    hc(0b0000001000, 10),   // 18
    hc(0b00001100111, 11),  // 19
    hc(0b00001101000, 11),  // 20
    hc(0b00001101100, 11),  // 21
    hc(0b00000110111, 11),  // 22
    hc(0b00000101000, 11),  // 23
    hc(0b00000010111, 11),  // 24
    hc(0b00000011000, 11),  // 25
    hc(0b000011001010, 12), // 26
    hc(0b000011001011, 12), // 27
    hc(0b000011001100, 12), // 28
    hc(0b000011001101, 12), // 29
    hc(0b000001101000, 12), // 30
    hc(0b000001101001, 12), // 31
    hc(0b000001101010, 12), // 32
    hc(0b000001101011, 12), // 33
    hc(0b000011010010, 12), // 34
    hc(0b000011010011, 12), // 35
    hc(0b000011010100, 12), // 36
    hc(0b000011010101, 12), // 37
    hc(0b000011010110, 12), // 38
    hc(0b000011010111, 12), // 39
    hc(0b000001101100, 12), // 40
    hc(0b000001101101, 12), // 41
    hc(0b000011011010, 12), // 42
    hc(0b000011011011, 12), // 43
    hc(0b000001010100, 12), // 44
    hc(0b000001010101, 12), // 45
    hc(0b000001010110, 12), // 46
    hc(0b000001010111, 12), // 47
    hc(0b000001100100, 12), // 48
    hc(0b000001100101, 12), // 49
    hc(0b000001010010, 12), // 50
    hc(0b000001010011, 12), // 51
    hc(0b000000100100, 12), // 52
    hc(0b000000110111, 12), // 53
    hc(0b000000111000, 12), // 54
    hc(0b000000100111, 12), // 55
    hc(0b000000101000, 12), // 56
    hc(0b000001011000, 12), // 57
    hc(0b000001011001, 12), // 58
    hc(0b000000101011, 12), // 59
    hc(0b000000101100, 12), // 60
    hc(0b000001011010, 12), // 61
    hc(0b000001100110, 12), // 62
    hc(0b000001100111, 12), // 63
];

/// ITU-T T.4 Table 2: Black make-up codes for multiples of 64 (64..=1728).
const BLACK_MAKEUP: [HuffCode; 27] = [
    hc(0b0000001111, 10),    // 64
    hc(0b000011001000, 12),  // 128
    hc(0b000011001001, 12),  // 192
    hc(0b000001011011, 12),  // 256
    hc(0b000000110011, 12),  // 320
    hc(0b000000110100, 12),  // 384
    hc(0b000000110101, 12),  // 448
    hc(0b0000001101100, 13), // 512
    hc(0b0000001101101, 13), // 576
    hc(0b0000001001010, 13), // 640
    hc(0b0000001001011, 13), // 704
    hc(0b0000001001100, 13), // 768
    hc(0b0000001001101, 13), // 832
    hc(0b0000001110010, 13), // 896
    hc(0b0000001110011, 13), // 960
    hc(0b0000001110100, 13), // 1024
    hc(0b0000001110101, 13), // 1088
    hc(0b0000001110110, 13), // 1152
    hc(0b0000001110111, 13), // 1216
    hc(0b0000001010010, 13), // 1280
    hc(0b0000001010011, 13), // 1344
    hc(0b0000001010100, 13), // 1408
    hc(0b0000001010101, 13), // 1472
    hc(0b0000001011010, 13), // 1536
    hc(0b0000001011011, 13), // 1600
    hc(0b0000001100100, 13), // 1664
    hc(0b0000001100101, 13), // 1728
];

/// ITU-T T.4 Table 2 (extended): Shared make-up codes for 1792..=2560 (step 64).
const EXTENDED_MAKEUP: [HuffCode; 13] = [
    hc(0b00000001000, 11),  // 1792
    hc(0b00000001100, 11),  // 1856
    hc(0b00000001101, 11),  // 1920
    hc(0b000000010010, 12), // 1984
    hc(0b000000010011, 12), // 2048
    hc(0b000000010100, 12), // 2112
    hc(0b000000010101, 12), // 2176
    hc(0b000000010110, 12), // 2240
    hc(0b000000010111, 12), // 2304
    hc(0b000000011100, 12), // 2368
    hc(0b000000011101, 12), // 2432
    hc(0b000000011110, 12), // 2496
    hc(0b000000011111, 12), // 2560
];

struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    bits_in_acc: u8,
}

impl BitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            acc: 0,
            bits_in_acc: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, value: u32, len: u8) {
        self.acc = (self.acc << len) | (value & ((1u32 << len) - 1));
        self.bits_in_acc += len;
        while self.bits_in_acc >= 8 {
            self.bits_in_acc -= 8;
            self.out.push((self.acc >> self.bits_in_acc) as u8);
        }
    }

    #[inline]
    fn write_huff(&mut self, code: HuffCode) {
        self.write_bits(u32::from(code.bits), code.len);
    }

    fn write_run(&mut self, mut run: usize, is_black: bool) {
        let makeup = if is_black {
            &BLACK_MAKEUP
        } else {
            &WHITE_MAKEUP
        };
        let term = if is_black { &BLACK_TERM } else { &WHITE_TERM };

        while run >= 2560 {
            self.write_huff(EXTENDED_MAKEUP[12]);
            run -= 2560;
        }
        if run >= 64 {
            let mult = run / 64;
            if mult <= 27 {
                self.write_huff(makeup[mult - 1]);
            } else {
                self.write_huff(EXTENDED_MAKEUP[mult - 28]);
            }
            run %= 64;
        }
        self.write_huff(term[run]);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits_in_acc > 0 {
            let pad = 8 - self.bits_in_acc;
            self.out.push((self.acc << pad) as u8);
        }
        self.out
    }
}

/// Returns the ink bit (`true` = black/1, `false` = white/0) at column `x` in a packed row.
#[inline]
fn row_pixel(row: &[u8], x: usize) -> bool {
    (row[x >> 3] & (0x80u8 >> (x & 7))) != 0
}

/// Finds the first column `x >= start` (and `< width`) in `row` whose pixel equals `target`, or
/// returns `width` if none exists.
fn find_color(row: &[u8], width: usize, start: usize, target: bool) -> usize {
    if start >= width {
        return width;
    }
    let mut x = start;
    let skip_byte = if target { 0x00u8 } else { 0xFFu8 };

    // Handle leading unaligned bits in the starting byte.
    let bit_off = x & 7;
    if bit_off != 0 {
        let byte_end = (x + (8 - bit_off)).min(width);
        let b = row[x >> 3];
        if b == skip_byte {
            x = byte_end;
        } else {
            while x < byte_end {
                if row_pixel(row, x) == target {
                    return x;
                }
                x += 1;
            }
        }
    }

    // Fast byte-at-a-time scan.
    while x + 8 <= width && row[x >> 3] == skip_byte {
        x += 8;
    }

    // Finish within the matching or trailing byte.
    while x < width {
        if row_pixel(row, x) == target {
            return x;
        }
        x += 1;
    }
    width
}

/// Encodes `bitmap` using lossless ITU-T T.6 (CCITT Group 4 / MMR), terminated with an EOFB
/// marker (`000000000001 000000000001`).
///
/// The resulting stream is directly usable in both PDF `/CCITTFaxDecode` (with `/K -1 /Columns W
/// /Rows H`) and TIFF (`Compression = 4`, `PhotometricInterpretation = 0`).
///
/// # Errors
///
/// Currently infallible for any valid [`BilevelBitmap`]; returns [`BilevelCodecError`] if an
/// internal invariant cannot be satisfied.
pub fn encode_ccitt_g4(bitmap: &BilevelBitmap) -> Result<Vec<u8>, BilevelCodecError> {
    let width = bitmap.width() as usize;
    let height = bitmap.height() as usize;
    let stride = bitmap.row_stride();
    let bytes = bitmap.as_bytes();
    let white_ref = vec![0u8; stride];
    let mut writer = BitWriter::with_capacity((bytes.len() / 4).max(16));

    for y in 0..height {
        let cur = &bytes[y * stride..(y + 1) * stride];
        let prev = if y == 0 {
            &white_ref[..]
        } else {
            &bytes[(y - 1) * stride..y * stride]
        };

        let mut a0: isize = -1;
        let mut color = false; // false = white (0), true = black (1)

        while a0 < width as isize {
            let search_start = (a0 + 1) as usize;
            let a1 = find_color(cur, width, search_start, !color);
            let a2 = if a1 < width {
                find_color(cur, width, a1 + 1, color)
            } else {
                width
            };

            // Find b1: first changing element strictly to the right of a0 on the reference line
            // with color opposite to a0's color (!color).
            let b1 = if a0 < 0 {
                // Imaginary white pixel at column -1 on reference line.
                find_color(prev, width, 0, !color)
            } else {
                let mut pos = search_start;
                if pos < width && row_pixel(prev, pos - 1) != color {
                    // Reference line at a0 already has color !color, so skip past it to reach
                    // color first; only then can a transition into !color occur.
                    pos = find_color(prev, width, pos, color);
                }
                if pos < width {
                    find_color(prev, width, pos, !color)
                } else {
                    width
                }
            };

            let b2 = if b1 < width {
                find_color(prev, width, b1 + 1, color)
            } else {
                width
            };

            if b2 < a1 {
                // Pass mode: 0001
                writer.write_bits(0b0001, 4);
                a0 = b2 as isize;
                // Color of a0 remains unchanged.
            } else {
                let diff = a1 as isize - b1 as isize;
                if (-3..=3).contains(&diff) {
                    // Vertical mode
                    match diff {
                        0 => writer.write_bits(0b1, 1),
                        1 => writer.write_bits(0b011, 3),
                        2 => writer.write_bits(0b000011, 6),
                        3 => writer.write_bits(0b0000011, 7),
                        -1 => writer.write_bits(0b010, 3),
                        -2 => writer.write_bits(0b000010, 6),
                        -3 => writer.write_bits(0b0000010, 7),
                        _ => unreachable!(),
                    }
                    a0 = a1 as isize;
                    color = !color;
                } else {
                    // Horizontal mode: 001 + M(a0a1) + M(a1a2)
                    writer.write_bits(0b001, 3);
                    let a0_pos = if a0 < 0 { 0 } else { a0 as usize };
                    let run1 = a1 - a0_pos;
                    let run2 = a2 - a1;
                    writer.write_run(run1, color);
                    writer.write_run(run2, !color);
                    a0 = a2 as isize;
                    // Color of a0 remains unchanged after two runs.
                }
            }
        }
    }

    // End-of-Facsimile-Block (EOFB): two consecutive 12-bit EOL codes (0x001, 0x001).
    writer.write_bits(0x001, 12);
    writer.write_bits(0x001, 12);
    Ok(writer.finish())
}

// ============================================================================
// JBIG2 (ITU-T T.88, PDF Fragment Format) Encoder
// ============================================================================

/// ITU-T T.88 Annex E Table E.1 MQ probability estimation state.
#[derive(Clone, Copy)]
struct QeState {
    qe: u16,
    nmps: u8,
    nlps: u8,
    switch: bool,
}

const fn qe(qe: u16, nmps: u8, nlps: u8, switch: bool) -> QeState {
    QeState {
        qe,
        nmps,
        nlps,
        switch,
    }
}

const QE_TABLE: [QeState; 47] = [
    qe(0x5601, 1, 1, true),
    qe(0x3401, 2, 6, false),
    qe(0x1801, 3, 9, false),
    qe(0x0AC1, 4, 12, false),
    qe(0x0521, 5, 29, false),
    qe(0x0221, 38, 33, false),
    qe(0x5601, 7, 6, true),
    qe(0x5401, 8, 14, false),
    qe(0x4801, 9, 14, false),
    qe(0x3801, 10, 14, false),
    qe(0x3001, 11, 17, false),
    qe(0x2401, 12, 18, false),
    qe(0x1C01, 13, 20, false),
    qe(0x1601, 29, 21, false),
    qe(0x5601, 15, 14, true),
    qe(0x5401, 16, 14, false),
    qe(0x5101, 17, 15, false),
    qe(0x4801, 18, 16, false),
    qe(0x3801, 19, 17, false),
    qe(0x3401, 20, 18, false),
    qe(0x3001, 21, 19, false),
    qe(0x2801, 22, 19, false),
    qe(0x2401, 23, 20, false),
    qe(0x2201, 24, 21, false),
    qe(0x1C01, 25, 22, false),
    qe(0x1801, 26, 23, false),
    qe(0x1601, 27, 24, false),
    qe(0x1401, 28, 25, false),
    qe(0x1201, 29, 26, false),
    qe(0x1101, 30, 27, false),
    qe(0x0AC1, 31, 28, false),
    qe(0x09C1, 32, 29, false),
    qe(0x08A1, 33, 30, false),
    qe(0x0521, 34, 31, false),
    qe(0x0441, 35, 32, false),
    qe(0x02A1, 36, 33, false),
    qe(0x0221, 37, 34, false),
    qe(0x0141, 38, 35, false),
    qe(0x0111, 39, 36, false),
    qe(0x0085, 40, 37, false),
    qe(0x0049, 41, 38, false),
    qe(0x0025, 42, 39, false),
    qe(0x0015, 43, 40, false),
    qe(0x0009, 44, 41, false),
    qe(0x0005, 45, 42, false),
    qe(0x0001, 45, 43, false),
    qe(0x5601, 46, 46, false),
];

/// ITU-T T.88 Annex E MQ arithmetic encoder.
struct MqEncoder {
    a: u32,
    c: u32,
    ct: u32,
    byte_buf: u8,
    has_byte: bool,
    out: Vec<u8>,
}

impl MqEncoder {
    fn new() -> Self {
        Self {
            a: 0x8000,
            c: 0,
            ct: 12,
            byte_buf: 0,
            has_byte: false,
            out: Vec::with_capacity(256),
        }
    }

    #[inline]
    fn encode(&mut self, ctx: &mut u8, bit: bool) {
        let state = (*ctx & 0x7F) as usize;
        let mps = (*ctx & 0x80) != 0;
        let entry = QE_TABLE[state];
        let qe = u32::from(entry.qe);
        self.a -= qe;
        if bit == mps {
            if (self.a & 0x8000) == 0 {
                if self.a < qe {
                    self.a = qe;
                } else {
                    self.c += qe;
                }
                *ctx = (if mps { 0x80 } else { 0 }) | entry.nmps;
                self.renorme();
            } else {
                self.c += qe;
            }
        } else {
            if self.a < qe {
                self.c += qe;
            } else {
                self.a = qe;
            }
            let new_mps = if entry.switch { !mps } else { mps };
            *ctx = (if new_mps { 0x80 } else { 0 }) | entry.nlps;
            self.renorme();
        }
    }

    #[inline]
    fn renorme(&mut self) {
        loop {
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.ct == 0 {
                self.byte_out();
            }
            if (self.a & 0x8000) != 0 {
                break;
            }
        }
    }

    fn byte_out(&mut self) {
        if self.has_byte {
            if self.byte_buf == 0xFF {
                self.out.push(self.byte_buf);
                self.byte_buf = ((self.c >> 20) & 0xFF) as u8;
                self.c &= 0x000F_FFFF;
                self.ct = 7;
                return;
            }
            if (self.c & 0x0800_0000) != 0 {
                self.byte_buf = self.byte_buf.wrapping_add(1);
                if self.byte_buf == 0xFF {
                    self.c &= 0x07FF_FFFF;
                    self.out.push(self.byte_buf);
                    self.byte_buf = ((self.c >> 20) & 0xFF) as u8;
                    self.c &= 0x000F_FFFF;
                    self.ct = 7;
                    return;
                }
            }
            self.out.push(self.byte_buf);
        } else {
            self.has_byte = true;
        }
        self.byte_buf = ((self.c >> 19) & 0xFF) as u8;
        self.c &= 0x0007_FFFF;
        self.ct = 8;
    }

    fn set_bits(&mut self) {
        let temp_c = self.c + self.a;
        self.c |= 0xFFFF;
        if self.c >= temp_c {
            self.c -= 0x8000;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.set_bits();
        self.c <<= self.ct;
        self.byte_out();
        self.c <<= self.ct;
        self.byte_out();
        if self.has_byte && self.byte_buf != 0xFF {
            self.out.push(self.byte_buf);
        }
        // Standard JBIG2 arithmetic termination marker (Annex E.2.9).
        self.out.push(0xFF);
        self.out.push(0xAC);
        self.out
    }

    /// Encodes a signed integer or OOB (`None`) using ITU-T T.88 Annex A.2.
    fn encode_int(&mut self, ctx: &mut [u8; 512], value: Option<i32>) {
        let mut prev = 1usize;
        let mut code_bit = |mq: &mut Self, bit: bool| {
            mq.encode(&mut ctx[prev], bit);
            let b = usize::from(bit);
            if prev < 256 {
                prev = (prev << 1) | b;
            } else {
                prev = (((prev << 1) | b) & 511) | 256;
            }
        };

        let Some(v) = value else {
            // OOB: S = 1, prefix 0, 2-bit magnitude = 00
            code_bit(self, true);
            code_bit(self, false);
            code_bit(self, false);
            code_bit(self, false);
            return;
        };

        let neg = v < 0;
        let mag = v.unsigned_abs();
        code_bit(self, neg);

        let (prefix_ones, extra_bits, offset): (u8, u8, u32) = if mag < 4 {
            (0, 2, 0)
        } else if mag < 20 {
            (1, 4, 4)
        } else if mag < 84 {
            (2, 6, 20)
        } else if mag < 340 {
            (3, 8, 84)
        } else if mag < 4436 {
            (4, 12, 340)
        } else {
            (5, 32, 4436)
        };

        for _ in 0..prefix_ones {
            code_bit(self, true);
        }
        if prefix_ones < 5 {
            code_bit(self, false);
        }

        let rem = mag - offset;
        for shift in (0..extra_bits).rev() {
            code_bit(self, ((rem >> shift) & 1) != 0);
        }
    }

    /// Encodes a symbol ID using ITU-T T.88 Annex A.3 (`IAID`).
    fn encode_iaid(&mut self, ctx: &mut [u8], code_len: u8, sym_id: u32) {
        let mut prev = 1usize;
        for shift in (0..code_len).rev() {
            let bit = ((sym_id >> shift) & 1) != 0;
            self.encode(&mut ctx[prev], bit);
            prev = (prev << 1) | usize::from(bit);
        }
    }
}

/// Appends a JBIG2 sequential segment header + payload (no file header, no EOF/EOP).
fn write_jbig2_segment(
    out: &mut Vec<u8>,
    seg_num: u32,
    seg_type: u8,
    referred_to: &[u32],
    page_assoc: u8,
    payload: &[u8],
) -> Result<(), BilevelCodecError> {
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| BilevelCodecError::EncodingFailed("JBIG2 segment exceeds 4 GiB".into()))?;
    if referred_to.len() > 4 {
        return Err(BilevelCodecError::EncodingFailed(
            "internal error: short-form segment header supports at most 4 references".into(),
        ));
    }

    out.extend_from_slice(&seg_num.to_be_bytes());
    // Flags: bits 0..=5 = seg_type, bit 6 = 0 (1-byte page association), bit 7 = 0.
    out.push(seg_type & 0x3F);
    // Short-form referred-to segment count (bits 5..=7) and retention flags (0).
    out.push((referred_to.len() as u8) << 5);
    for &ref_seg in referred_to {
        if seg_num <= 256 {
            out.push(ref_seg as u8);
        } else if seg_num <= 65_536 {
            out.extend_from_slice(&(ref_seg as u16).to_be_bytes());
        } else {
            out.extend_from_slice(&ref_seg.to_be_bytes());
        }
    }
    out.push(page_assoc);
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// Builds a 19-byte Page Information segment payload (type `48`).
fn build_page_info_payload(width: u32, height: u32) -> [u8; 19] {
    let mut buf = [0u8; 19];
    buf[0..4].copy_from_slice(&width.to_be_bytes());
    buf[4..8].copy_from_slice(&height.to_be_bytes());
    // x_res = 0, y_res = 0 (unknown)
    // Flags: 0x01 = page is eventually lossless, default pixel = 0 (white), comb op = OR.
    buf[16] = 0x01;
    // Striping info = 0x0000 (not striped).
    buf
}

/// Appends the 17-byte Region Segment Information Field (§7.4.1).
fn write_region_info(out: &mut Vec<u8>, width: u32, height: u32, x: u32, y: u32, comb_op: u8) {
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out.push(comb_op & 0x07);
}

/// Encodes a bitmap into `mq` using Generic Region Template 0 (16-pixel context, standard AT
/// positions `(3,-1), (-3,-1), (2,-2), (-2,-2)`), optionally with TPGDON typical prediction.
fn encode_generic_template0(
    mq: &mut MqEncoder,
    gb_stats: &mut [u8],
    bitmap: &BilevelBitmap,
    tpgdon: bool,
) {
    let w = bitmap.width() as usize;
    let h = bitmap.height() as usize;
    let stride = bitmap.row_stride();
    let data = bitmap.as_bytes();
    let zero_row = vec![0u8; stride];
    let mut ltp = false;

    for y in 0..h {
        let cur = &data[y * stride..(y + 1) * stride];
        let prev1 = if y >= 1 {
            &data[(y - 1) * stride..y * stride]
        } else {
            &zero_row[..]
        };
        let prev2 = if y >= 2 {
            &data[(y - 2) * stride..(y - 1) * stride]
        } else {
            &zero_row[..]
        };

        if tpgdon {
            let same_as_prev = cur == prev1;
            let sltp = same_as_prev != ltp;
            // Template 0 SLTP context = 0x9B25 (ITU-T T.88 Figure 8).
            mq.encode(&mut gb_stats[0x9B25], sltp);
            ltp = same_as_prev;
            if ltp {
                continue;
            }
        }

        let px = |row: &[u8], ix: isize| -> usize {
            if ix < 0 || ix >= w as isize {
                0
            } else {
                usize::from(row_pixel(row, ix as usize))
            }
        };

        for x in 0..w {
            let ix = x as isize;
            // ITU-T T.88 Figure 3 (Template 0 with default AT1=(3,-1), AT2=(-3,-1),
            // AT3=(2,-2), AT4=(-2,-2)):
            // Row y-2: bits 15..11 = x-2, x-1, x, x+1, x+2
            // Row y-1: bits 10..4  = x-3, x-2, x-1, x, x+1, x+2, x+3
            // Row y:   bits 3..0   = x-4, x-3, x-2, x-1
            let ctx = (px(prev2, ix - 2) << 15)
                | (px(prev2, ix - 1) << 14)
                | (px(prev2, ix) << 13)
                | (px(prev2, ix + 1) << 12)
                | (px(prev2, ix + 2) << 11)
                | (px(prev1, ix - 3) << 10)
                | (px(prev1, ix - 2) << 9)
                | (px(prev1, ix - 1) << 8)
                | (px(prev1, ix) << 7)
                | (px(prev1, ix + 1) << 6)
                | (px(prev1, ix + 2) << 5)
                | (px(prev1, ix + 3) << 4)
                | (px(cur, ix - 4) << 3)
                | (px(cur, ix - 3) << 2)
                | (px(cur, ix - 2) << 1)
                | px(cur, ix - 1);

            let bit = row_pixel(cur, x);
            mq.encode(&mut gb_stats[ctx], bit);
        }
    }
}

/// Encodes a bitmap into `mq` using Generic Region Template 2 (10-pixel context, AT1 = `(2, -1)`),
/// used inside Symbol Dictionary segments for faster context adaptation on small glyphs.
fn encode_generic_template2(mq: &mut MqEncoder, gb_stats: &mut [u8; 1024], bitmap: &BilevelBitmap) {
    let w = bitmap.width() as usize;
    let h = bitmap.height() as usize;
    let stride = bitmap.row_stride();
    let data = bitmap.as_bytes();
    let zero_row = vec![0u8; stride];

    for y in 0..h {
        let cur = &data[y * stride..(y + 1) * stride];
        let prev1 = if y >= 1 {
            &data[(y - 1) * stride..y * stride]
        } else {
            &zero_row[..]
        };
        let prev2 = if y >= 2 {
            &data[(y - 2) * stride..(y - 1) * stride]
        } else {
            &zero_row[..]
        };

        let px = |row: &[u8], ix: isize| -> usize {
            if ix < 0 || ix >= w as isize {
                0
            } else {
                usize::from(row_pixel(row, ix as usize))
            }
        };

        for x in 0..w {
            let ix = x as isize;
            // ITU-T T.88 Figure 5 (Template 2 with AT1=(2,-1)):
            // Row y-2: bits 9..7 = x-1, x, x+1
            // Row y-1: bits 6..2 = x-2, x-1, x, x+1, x+2
            // Row y:   bits 1..0 = x-2, x-1
            let ctx = (px(prev2, ix - 1) << 9)
                | (px(prev2, ix) << 8)
                | (px(prev2, ix + 1) << 7)
                | (px(prev1, ix - 2) << 6)
                | (px(prev1, ix - 1) << 5)
                | (px(prev1, ix) << 4)
                | (px(prev1, ix + 1) << 3)
                | (px(prev1, ix + 2) << 2)
                | (px(cur, ix - 2) << 1)
                | px(cur, ix - 1);

            let bit = row_pixel(cur, x);
            mq.encode(&mut gb_stats[ctx], bit);
        }
    }
}

/// Builds an Immediate Generic Region segment payload (type `38`) placed at `(x, y)` with `OR`.
fn build_generic_region_payload(bitmap: &BilevelBitmap, x: u32, y: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(64);
    write_region_info(&mut payload, bitmap.width(), bitmap.height(), x, y, 0);
    // Generic region flags: MMR=0, GBTEMPLATE=0, TPGDON=1 (bit 3).
    payload.push(0x08);
    // 4 AT pixel (dx, dy) pairs for Template 0.
    payload.extend_from_slice(&[
        3i8 as u8,
        (-1i8) as u8,
        (-3i8) as u8,
        (-1i8) as u8,
        2i8 as u8,
        (-2i8) as u8,
        (-2i8) as u8,
        (-2i8) as u8,
    ]);

    let mut mq = MqEncoder::new();
    let mut gb_stats = vec![0u8; 65_536];
    encode_generic_template0(&mut mq, &mut gb_stats, bitmap, true);
    payload.extend_from_slice(&mq.finish());
    payload
}

/// Encodes a single page as PageInfo + Immediate Generic Region (no `/JBIG2Globals`).
fn encode_page_generic(bitmap: &BilevelBitmap, start_seg_num: u32) -> Result<Vec<u8>, BilevelCodecError> {
    let mut out = Vec::with_capacity(128);
    let page_info = build_page_info_payload(bitmap.width(), bitmap.height());
    write_jbig2_segment(&mut out, start_seg_num, 48, &[], 1, &page_info)?;
    let generic = build_generic_region_payload(bitmap, 0, 0);
    write_jbig2_segment(&mut out, start_seg_num + 1, 38, &[], 1, &generic)?;
    Ok(out)
}

/// Exact-match key for deduplicating glyph bitmaps bit-for-bit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SymbolKey {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// Placement of a single symbol instance on a page.
#[derive(Debug, Clone, Copy)]
struct SymbolInstance {
    x: u32,
    y: u32,
    sym_idx: usize,
}

/// Extracted components of one page: small glyph instances plus optional residual bounding box.
struct PageDecomposition {
    width: u32,
    height: u32,
    instances: Vec<SymbolInstance>,
    residual: Option<(u32, u32, BilevelBitmap)>,
}

/// Extracts 8-connected ink components from `bitmap`, deduplicating glyphs up to
/// `MAX_GLYPH_DIM x MAX_GLYPH_DIM` bit-for-bit into `dict_map`/`dict_symbols` and placing larger
/// components into a tight residual bitmap.
fn decompose_page(
    bitmap: &BilevelBitmap,
    dict_map: &mut HashMap<SymbolKey, usize>,
    dict_symbols: &mut Vec<BilevelBitmap>,
) -> Result<PageDecomposition, BilevelCodecError> {
    let w = bitmap.width();
    let h = bitmap.height();
    let stride = bitmap.row_stride();
    let src = bitmap.as_bytes();
    let mut visited = vec![0u8; src.len()];

    let mut instances = Vec::new();
    let mut residual_pixels: Vec<(u32, u32)> = Vec::new();
    let mut stack: Vec<(u32, u32)> = Vec::new();
    let mut comp_pixels: Vec<(u32, u32)> = Vec::new();

    for y in 0..h {
        let row_base = (y as usize) * stride;
        let mut bx = 0usize;
        while bx < stride {
            let mut pending = src[row_base + bx] & !visited[row_base + bx];
            while pending != 0 {
                let tz = pending.leading_zeros();
                let x = (bx as u32) * 8 + tz;
                if x >= w {
                    break;
                }
                let bit = 0x80u8 >> tz;
                visited[row_base + bx] |= bit;

                stack.clear();
                comp_pixels.clear();
                stack.push((x, y));

                let mut min_x = x;
                let mut max_x = x;
                let mut min_y = y;
                let mut max_y = y;

                while let Some((cx, cy)) = stack.pop() {
                    comp_pixels.push((cx, cy));
                    min_x = min_x.min(cx);
                    max_x = max_x.max(cx);
                    min_y = min_y.min(cy);
                    max_y = max_y.max(cy);

                    let y_lo = cy.saturating_sub(1);
                    let y_hi = (cy + 1).min(h - 1);
                    let x_lo = cx.saturating_sub(1);
                    let x_hi = (cx + 1).min(w - 1);

                    for ny in y_lo..=y_hi {
                        let nrow = (ny as usize) * stride;
                        for nx in x_lo..=x_hi {
                            let nidx = nrow + ((nx as usize) >> 3);
                            let nmask = 0x80u8 >> (nx & 7);
                            if (src[nidx] & nmask) != 0 && (visited[nidx] & nmask) == 0 {
                                visited[nidx] |= nmask;
                                stack.push((nx, ny));
                            }
                        }
                    }
                }

                let cw = max_x - min_x + 1;
                let ch = max_y - min_y + 1;
                if cw <= MAX_GLYPH_DIM && ch <= MAX_GLYPH_DIM {
                    let mut sym = BilevelBitmap::new_white(cw, ch)?;
                    for &(px, py) in &comp_pixels {
                        sym.set_pixel(px - min_x, py - min_y, true);
                    }
                    let key = SymbolKey {
                        width: cw,
                        height: ch,
                        data: sym.as_bytes().to_vec(),
                    };
                    let sym_idx = if let Some(&existing) = dict_map.get(&key) {
                        existing
                    } else {
                        let new_idx = dict_symbols.len();
                        dict_map.insert(key, new_idx);
                        dict_symbols.push(sym);
                        new_idx
                    };
                    instances.push(SymbolInstance {
                        x: min_x,
                        y: min_y,
                        sym_idx,
                    });
                } else {
                    residual_pixels.extend_from_slice(&comp_pixels);
                }

                pending = src[row_base + bx] & !visited[row_base + bx];
            }
            bx += 1;
        }
    }

    let residual = if residual_pixels.is_empty() {
        None
    } else {
        let mut rmin_x = w;
        let mut rmax_x = 0u32;
        let mut rmin_y = h;
        let mut rmax_y = 0u32;
        for &(px, py) in &residual_pixels {
            rmin_x = rmin_x.min(px);
            rmax_x = rmax_x.max(px);
            rmin_y = rmin_y.min(py);
            rmax_y = rmax_y.max(py);
        }
        let rw = rmax_x - rmin_x + 1;
        let rh = rmax_y - rmin_y + 1;
        let mut res_bmp = BilevelBitmap::new_white(rw, rh)?;
        for &(px, py) in &residual_pixels {
            res_bmp.set_pixel(px - rmin_x, py - rmin_y, true);
        }
        Some((rmin_x, rmin_y, res_bmp))
    };

    Ok(PageDecomposition {
        width: w,
        height: h,
        instances,
        residual,
    })
}

/// Builds a Symbol Dictionary segment payload (type `0`) using arithmetic coding (`SDHUFF = 0`,
/// `SDREFAGG = 0`, `SDTEMPLATE = 2`, AT1 = `(2, -1)`).
///
/// Returns `(payload_bytes, remap)` where `remap[old_sym_idx]` is the sorted symbol ID in the
/// dictionary.
fn build_symbol_dictionary_payload(
    symbols: &[BilevelBitmap],
) -> Result<(Vec<u8>, Vec<u32>), BilevelCodecError> {
    let num_syms = u32::try_from(symbols.len())
        .map_err(|_| BilevelCodecError::EncodingFailed("too many JBIG2 symbols".into()))?;

    // Sort symbols by (height, width) ascending so height-class deltas DH >= 1 and DW >= 0.
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|&idx| (symbols[idx].height(), symbols[idx].width(), idx));

    let mut remap = vec![0u32; symbols.len()];
    for (new_id, &old_idx) in order.iter().enumerate() {
        remap[old_idx] = new_id as u32;
    }

    let mut payload = Vec::with_capacity(64 + symbols.len() * 16);
    // Symbol dictionary flags (u16 BE):
    // SDHUFF=0, SDREFAGG=0, SDTEMPLATE=2 (bits 10..=11 => 2 << 10 = 0x0800).
    payload.extend_from_slice(&0x0800u16.to_be_bytes());
    // 1 AT pixel for SDTEMPLATE=2: (2, -1).
    payload.push(2i8 as u8);
    payload.push((-1i8) as u8);
    // SDNUMEXSYMS, SDNUMNEWSYMS
    payload.extend_from_slice(&num_syms.to_be_bytes());
    payload.extend_from_slice(&num_syms.to_be_bytes());

    let mut mq = MqEncoder::new();
    let mut iadh = [0u8; 512];
    let mut iadw = [0u8; 512];
    let mut iaex = [0u8; 512];
    let mut gb_stats = [0u8; 1024];

    let mut prev_height: i32 = 0;
    let mut idx = 0usize;
    while idx < order.len() {
        let class_height = symbols[order[idx]].height() as i32;
        let dh = class_height - prev_height;
        mq.encode_int(&mut iadh, Some(dh));
        prev_height = class_height;

        let mut prev_width: i32 = 0;
        while idx < order.len() && symbols[order[idx]].height() as i32 == class_height {
            let sym = &symbols[order[idx]];
            let sym_w = sym.width() as i32;
            let dw = sym_w - prev_width;
            mq.encode_int(&mut iadw, Some(dw));
            prev_width = sym_w;

            encode_generic_template2(&mut mq, &mut gb_stats, sym);
            idx += 1;
        }
        // End of height class: DW = OOB.
        mq.encode_int(&mut iadw, None);
    }

    // Export all symbols (§6.5.10): 0 unexported, then num_syms exported.
    mq.encode_int(&mut iaex, Some(0));
    mq.encode_int(&mut iaex, Some(num_syms as i32));

    payload.extend_from_slice(&mq.finish());
    Ok((payload, remap))
}

/// Builds an Immediate Text Region segment payload (type `6`) with `SBHUFF = 0`, `SBREFINE = 0`,
/// `SBSTRIPS = 1`, `REFCORNER = TOPLEFT`, `TRANSPOSED = 0`, `SBCOMBOP = OR`, `SBDEFPIXEL = 0`.
fn build_text_region_payload(
    page_w: u32,
    page_h: u32,
    instances: &[SymbolInstance],
    symbols: &[BilevelBitmap],
    remap: &[u32],
    total_dict_syms: usize,
) -> Result<Vec<u8>, BilevelCodecError> {
    let num_instances = u32::try_from(instances.len())
        .map_err(|_| BilevelCodecError::EncodingFailed("too many symbol instances".into()))?;

    // Sort instances in strip order: ascending y, then ascending x.
    let mut sorted: Vec<(u32, u32, u32, u32)> = instances
        .iter()
        .map(|inst| {
            let sym_id = remap[inst.sym_idx];
            let sym_w = symbols[inst.sym_idx].width();
            (inst.y, inst.x, sym_id, sym_w)
        })
        .collect();
    sorted.sort_unstable_by_key(|&(y, x, sym_id, _)| (y, x, sym_id));

    let mut payload = Vec::with_capacity(64 + instances.len() * 4);
    write_region_info(&mut payload, page_w, page_h, 0, 0, 0);
    // Text region flags (u16 BE):
    // SBHUFF=0, SBREFINE=0, LOGSBSTRIPS=0 (SBSTRIPS=1), REFCORNER=1 (TOPLEFT => 1 << 4 = 0x0010),
    // TRANSPOSED=0, SBCOMBOP=0 (OR), SBDEFPIXEL=0, SBDSOFFSET=0, SBRTEMPLATE=0.
    payload.extend_from_slice(&0x0010u16.to_be_bytes());
    payload.extend_from_slice(&num_instances.to_be_bytes());

    let mut code_len: u8 = 0;
    while (1usize << code_len) < total_dict_syms {
        code_len += 1;
    }

    let mut mq = MqEncoder::new();
    let mut iadt = [0u8; 512];
    let mut iafs = [0u8; 512];
    let mut iads = [0u8; 512];
    let mut iaid = vec![0u8; 1usize << code_len];

    // INITIAL_STRIP_T = 0 => STRIP_T = -0 * 1 = 0 (§6.4.5 step 1).
    mq.encode_int(&mut iadt, Some(0));
    let mut stript: i32 = 0;
    let mut firsts: i32 = 0;

    let mut i = 0usize;
    while i < sorted.len() {
        let strip_y = sorted[i].0 as i32;
        let dt = strip_y - stript;
        mq.encode_int(&mut iadt, Some(dt));
        stript = strip_y;

        // First symbol in this strip.
        let first_x = sorted[i].1 as i32;
        let dfs = first_x - firsts;
        mq.encode_int(&mut iafs, Some(dfs));
        firsts = first_x;

        let mut curs = firsts;
        let mut first_in_strip = true;

        while i < sorted.len() && sorted[i].0 as i32 == strip_y {
            let (_y, x, sym_id, sym_w) = sorted[i];
            if !first_in_strip {
                let ids = (x as i32) - curs;
                mq.encode_int(&mut iads, Some(ids));
                curs = x as i32;
            }
            first_in_strip = false;
            // With SBSTRIPS == 1, no IAIT offset is coded (§6.4.9).
            mq.encode_iaid(&mut iaid, code_len, sym_id);
            // With REFCORNER = TOPLEFT and TRANSPOSED = 0, CURS advances by W_i - 1 after drawing.
            curs += (sym_w as i32) - 1;
            i += 1;
        }
        // End of strip: IDS = OOB.
        mq.encode_int(&mut iads, None);
    }

    payload.extend_from_slice(&mq.finish());
    Ok(payload)
}

/// Encodes a single bilevel page into a PDF-compatible JBIG2 fragment stream (no file header,
/// no EndOfPage, no EndOfFile, page association `1`).
///
/// # Errors
///
/// Returns [`BilevelCodecError::EncodingFailed`] if segment encoding fails.
pub fn encode_jbig2_page(
    bitmap: &BilevelBitmap,
    mode: Jbig2Mode,
) -> Result<Vec<u8>, BilevelCodecError> {
    let generic = encode_page_generic(bitmap, 0)?;
    if mode == Jbig2Mode::LosslessGeneric {
        return Ok(generic);
    }

    let mut dict_map = HashMap::new();
    let mut dict_symbols = Vec::new();
    let decomp = decompose_page(bitmap, &mut dict_map, &mut dict_symbols)?;

    // Only attempt symbol-dictionary coding when at least one glyph repeats.
    if decomp.instances.len() <= dict_symbols.len() || dict_symbols.is_empty() {
        return Ok(generic);
    }

    let (dict_payload, remap) = build_symbol_dictionary_payload(&dict_symbols)?;
    let text_payload = build_text_region_payload(
        decomp.width,
        decomp.height,
        &decomp.instances,
        &dict_symbols,
        &remap,
        dict_symbols.len(),
    )?;

    let mut sym_page = Vec::with_capacity(dict_payload.len() + text_payload.len() + 64);
    let page_info = build_page_info_payload(decomp.width, decomp.height);
    write_jbig2_segment(&mut sym_page, 0, 48, &[], 1, &page_info)?;
    write_jbig2_segment(&mut sym_page, 1, 0, &[], 1, &dict_payload)?;
    write_jbig2_segment(&mut sym_page, 2, 6, &[1], 1, &text_payload)?;
    if let Some((rx, ry, ref res_bmp)) = decomp.residual {
        let res_payload = build_generic_region_payload(res_bmp, rx, ry);
        write_jbig2_segment(&mut sym_page, 3, 38, &[], 1, &res_payload)?;
    }

    if sym_page.len() < generic.len() {
        Ok(sym_page)
    } else {
        Ok(generic)
    }
}

/// Encodes a batch of bilevel pages into PDF-compatible JBIG2 fragment streams.
///
/// In [`Jbig2Mode::ExactSymbolDictionary`] mode across 2 or more pages, repeating connected
/// components (up to 64x64 px) are deduplicated bit-for-bit into a single shared Symbol
/// Dictionary emitted in [`Jbig2EncodedBatch::globals`] (segment `0`, page association `0`), while
/// each page stream starts at segment `1` (page association `1`) and references segment `0`.
/// If generic coding produces fewer total bytes across the batch, falls back cleanly to generic
/// regions with `globals: None`.
///
/// # Errors
///
/// Returns [`BilevelCodecError::EncodingFailed`] if segment encoding fails.
pub fn encode_jbig2_batch(
    bitmaps: &[&BilevelBitmap],
    mode: Jbig2Mode,
) -> Result<Jbig2EncodedBatch, BilevelCodecError> {
    if bitmaps.is_empty() {
        return Ok(Jbig2EncodedBatch {
            globals: None,
            pages: Vec::new(),
        });
    }
    if bitmaps.len() == 1 {
        return Ok(Jbig2EncodedBatch {
            globals: None,
            pages: vec![encode_jbig2_page(bitmaps[0], mode)?],
        });
    }

    let mut generic_pages = Vec::with_capacity(bitmaps.len());
    let mut generic_total_bytes = 0usize;
    for bmp in bitmaps {
        let encoded = encode_page_generic(bmp, 0)?;
        generic_total_bytes += encoded.len();
        generic_pages.push(encoded);
    }

    if mode == Jbig2Mode::LosslessGeneric {
        return Ok(Jbig2EncodedBatch {
            globals: None,
            pages: generic_pages,
        });
    }

    let mut dict_map = HashMap::new();
    let mut dict_symbols = Vec::new();
    let mut decomps = Vec::with_capacity(bitmaps.len());
    let mut total_instances = 0usize;

    for bmp in bitmaps {
        let decomp = decompose_page(bmp, &mut dict_map, &mut dict_symbols)?;
        total_instances += decomp.instances.len();
        decomps.push(decomp);
    }

    if dict_symbols.is_empty() || total_instances <= dict_symbols.len() {
        return Ok(Jbig2EncodedBatch {
            globals: None,
            pages: generic_pages,
        });
    }

    let (dict_payload, remap) = build_symbol_dictionary_payload(&dict_symbols)?;
    let mut globals_bytes = Vec::with_capacity(dict_payload.len() + 16);
    // Shared Symbol Dictionary in /JBIG2Globals: seg_num = 0, page_assoc = 0.
    write_jbig2_segment(&mut globals_bytes, 0, 0, &[], 0, &dict_payload)?;

    let mut sym_pages = Vec::with_capacity(bitmaps.len());
    let mut sym_total_bytes = globals_bytes.len();

    for (idx, decomp) in decomps.iter().enumerate() {
        let mut page_bytes = Vec::with_capacity(128);
        let page_info = build_page_info_payload(decomp.width, decomp.height);
        // Page streams start at seg_num = 1 because seg_num = 0 lives in /JBIG2Globals.
        write_jbig2_segment(&mut page_bytes, 1, 48, &[], 1, &page_info)?;
        let mut next_seg = 2u32;

        if !decomp.instances.is_empty() {
            let text_payload = build_text_region_payload(
                decomp.width,
                decomp.height,
                &decomp.instances,
                &dict_symbols,
                &remap,
                dict_symbols.len(),
            )?;
            write_jbig2_segment(&mut page_bytes, next_seg, 6, &[0], 1, &text_payload)?;
            next_seg += 1;
        }

        if let Some((rx, ry, ref res_bmp)) = decomp.residual {
            let res_payload = build_generic_region_payload(res_bmp, rx, ry);
            write_jbig2_segment(&mut page_bytes, next_seg, 38, &[], 1, &res_payload)?;
        } else if decomp.instances.is_empty() {
            // Ensure even a completely blank page carries an explicit lossless region.
            let blank_payload = build_generic_region_payload(bitmaps[idx], 0, 0);
            write_jbig2_segment(&mut page_bytes, next_seg, 38, &[], 1, &blank_payload)?;
        }

        // If generic coding beats symbol coding for this individual page, still keep seg_num >= 1
        // so it coexists cleanly with /JBIG2Globals.
        let page_generic = encode_page_generic(bitmaps[idx], 1)?;
        let chosen = if page_generic.len() < page_bytes.len() {
            page_generic
        } else {
            page_bytes
        };
        sym_total_bytes += chosen.len();
        sym_pages.push(chosen);
    }

    if sym_total_bytes < generic_total_bytes {
        Ok(Jbig2EncodedBatch {
            globals: Some(globals_bytes),
            pages: sym_pages,
        })
    } else {
        Ok(Jbig2EncodedBatch {
            globals: None,
            pages: generic_pages,
        })
    }
}

// ============================================================================
// Multi-Page Classic TIFF Writer (Little-Endian `II\x2A\x00`)
// ============================================================================

const TIFF_TYPE_SHORT: u16 = 3;
const TIFF_TYPE_LONG: u16 = 4;
const TIFF_TYPE_RATIONAL: u16 = 5;

struct PreparedTiffPage {
    width: u32,
    height: u32,
    samples_per_pixel: u16,
    bits_per_sample: u16,
    compression: u16,
    photometric: u16,
    dpi_x: u32,
    dpi_y: u32,
    strip_data: Vec<u8>,
}

fn deflate_bytes(data: &[u8]) -> Result<Vec<u8>, BilevelCodecError> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(data.len() / 2), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| BilevelCodecError::EncodingFailed(format!("zlib write failed: {e}")))?;
    encoder
        .finish()
        .map_err(|e| BilevelCodecError::EncodingFailed(format!("zlib finish failed: {e}")))
}

fn push_ifd_entry(
    out: &mut Vec<u8>,
    tag: u16,
    field_type: u16,
    count: u32,
    value_or_offset: [u8; 4],
) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&field_type.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&value_or_offset);
}

fn short_val(v: u16) -> [u8; 4] {
    let b = v.to_le_bytes();
    [b[0], b[1], 0, 0]
}

fn two_shorts_val(a: u16, b: u16) -> [u8; 4] {
    let ab = a.to_le_bytes();
    let bb = b.to_le_bytes();
    [ab[0], ab[1], bb[0], bb[1]]
}

fn offset_u32(pos: usize) -> Result<u32, BilevelCodecError> {
    u32::try_from(pos)
        .map_err(|_| BilevelCodecError::EncodingFailed("TIFF output exceeds 4 GiB limit".into()))
}

/// Writes one or more bilevel, 8-bit grayscale, or 8-bit RGB pages into a standard Little-Endian
/// Classic TIFF (`II\x2A\x00`) container with chained IFDs.
///
/// - [`TiffPageData::Bilevel`] pages use `Compression = 4` (CCITT Group 4 via [`encode_ccitt_g4`])
///   and `PhotometricInterpretation = 0` (`WhiteIsZero`).
/// - [`TiffPageData::Gray8`] pages use `Compression = 8` (Adobe Deflate) and
///   `PhotometricInterpretation = 1` (`BlackIsZero`).
/// - [`TiffPageData::Rgb8`] pages use `Compression = 8` (Adobe Deflate) and
///   `PhotometricInterpretation = 2` (`RGB`).
///
/// # Errors
///
/// Returns [`BilevelCodecError::InvalidDimensions`] if `pages` is empty or any page has zero width
/// or height, [`BilevelCodecError::BufferLengthMismatch`] if a grayscale or RGB pixel slice has
/// the wrong byte length, or [`BilevelCodecError::EncodingFailed`] if compression or offset
/// serialization fails.
pub fn write_multipage_tiff(pages: &[TiffPageInput<'_>]) -> Result<Vec<u8>, BilevelCodecError> {
    if pages.is_empty() {
        return Err(BilevelCodecError::InvalidDimensions(
            "TIFF writer requires at least one page".into(),
        ));
    }

    let mut prepared = Vec::with_capacity(pages.len());
    for page in pages {
        let dpi_x = if page.dpi_x == 0 { 72 } else { page.dpi_x };
        let dpi_y = if page.dpi_y == 0 { 72 } else { page.dpi_y };

        match page.data {
            TiffPageData::Bilevel(bmp) => {
                let strip_data = encode_ccitt_g4(bmp)?;
                prepared.push(PreparedTiffPage {
                    width: bmp.width(),
                    height: bmp.height(),
                    samples_per_pixel: 1,
                    bits_per_sample: 1,
                    compression: 4, // CCITT Group 4
                    photometric: 0, // WhiteIsZero
                    dpi_x,
                    dpi_y,
                    strip_data,
                });
            }
            TiffPageData::Gray8 {
                width,
                height,
                pixels,
            } => {
                if width == 0 || height == 0 {
                    return Err(BilevelCodecError::InvalidDimensions(format!(
                        "Gray8 TIFF page dimensions ({width}x{height}) must be positive"
                    )));
                }
                let expected = (width as usize)
                    .checked_mul(height as usize)
                    .ok_or_else(|| {
                        BilevelCodecError::InvalidDimensions("Gray8 size overflows usize".into())
                    })?;
                if pixels.len() != expected {
                    return Err(BilevelCodecError::BufferLengthMismatch {
                        expected,
                        actual: pixels.len(),
                    });
                }
                let strip_data = deflate_bytes(pixels)?;
                prepared.push(PreparedTiffPage {
                    width,
                    height,
                    samples_per_pixel: 1,
                    bits_per_sample: 8,
                    compression: 8, // Adobe Deflate
                    photometric: 1, // BlackIsZero
                    dpi_x,
                    dpi_y,
                    strip_data,
                });
            }
            TiffPageData::Rgb8 {
                width,
                height,
                pixels,
            } => {
                if width == 0 || height == 0 {
                    return Err(BilevelCodecError::InvalidDimensions(format!(
                        "Rgb8 TIFF page dimensions ({width}x{height}) must be positive"
                    )));
                }
                let expected = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(3))
                    .ok_or_else(|| {
                        BilevelCodecError::InvalidDimensions("Rgb8 size overflows usize".into())
                    })?;
                if pixels.len() != expected {
                    return Err(BilevelCodecError::BufferLengthMismatch {
                        expected,
                        actual: pixels.len(),
                    });
                }
                let strip_data = deflate_bytes(pixels)?;
                prepared.push(PreparedTiffPage {
                    width,
                    height,
                    samples_per_pixel: 3,
                    bits_per_sample: 8,
                    compression: 8, // Adobe Deflate
                    photometric: 2, // RGB
                    dpi_x,
                    dpi_y,
                    strip_data,
                });
            }
        }
    }

    let total_pages = prepared.len();
    let total_strip_bytes: usize = prepared.iter().map(|p| p.strip_data.len()).sum();
    let mut out = Vec::with_capacity(8 + total_strip_bytes + total_pages * 256);

    // Classic Little-Endian TIFF Header: "II", magic 42, offset to first IFD (patched below).
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    let mut prev_next_ifd_patch_pos = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());

    let subfile_type: u32 = if total_pages > 1 { 2 } else { 0 };
    let total_pages_u16 = u16::try_from(total_pages).unwrap_or(u16::MAX);

    for (page_idx, page) in prepared.iter().enumerate() {
        // Align to even byte offset before writing auxiliary data and IFD.
        if (out.len() & 1) != 0 {
            out.push(0);
        }

        // Write strip payload.
        let strip_offset = offset_u32(out.len())?;
        let strip_len = offset_u32(page.strip_data.len())?;
        out.extend_from_slice(&page.strip_data);
        if (out.len() & 1) != 0 {
            out.push(0);
        }

        // Write out-of-line BitsPerSample array for 3-channel RGB.
        let bps_offset = if page.samples_per_pixel == 3 {
            let off = offset_u32(out.len())?;
            for _ in 0..3 {
                out.extend_from_slice(&page.bits_per_sample.to_le_bytes());
            }
            off
        } else {
            0
        };

        // Write XResolution and YResolution RATIONAL values (dpi / 1).
        let xres_offset = offset_u32(out.len())?;
        out.extend_from_slice(&page.dpi_x.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());

        let yres_offset = offset_u32(out.len())?;
        out.extend_from_slice(&page.dpi_y.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());

        // Patch previous IFD's next-IFD pointer (or header's first-IFD pointer) to here.
        let ifd_offset = offset_u32(out.len())?;
        out[prev_next_ifd_patch_pos..prev_next_ifd_patch_pos + 4]
            .copy_from_slice(&ifd_offset.to_le_bytes());

        // IFD entries MUST be in strictly ascending Tag ID order:
        // 254, 256, 257, 258, 259, 262, 266, 273, 277, 278, 279, 282, 283, 296, 297 (15 entries).
        const NUM_ENTRIES: u16 = 15;
        out.extend_from_slice(&NUM_ENTRIES.to_le_bytes());

        // 254: NewSubfileType
        push_ifd_entry(&mut out, 254, TIFF_TYPE_LONG, 1, subfile_type.to_le_bytes());
        // 256: ImageWidth
        push_ifd_entry(&mut out, 256, TIFF_TYPE_LONG, 1, page.width.to_le_bytes());
        // 257: ImageLength
        push_ifd_entry(&mut out, 257, TIFF_TYPE_LONG, 1, page.height.to_le_bytes());
        // 258: BitsPerSample
        if page.samples_per_pixel == 3 {
            push_ifd_entry(&mut out, 258, TIFF_TYPE_SHORT, 3, bps_offset.to_le_bytes());
        } else {
            push_ifd_entry(
                &mut out,
                258,
                TIFF_TYPE_SHORT,
                1,
                short_val(page.bits_per_sample),
            );
        }
        // 259: Compression
        push_ifd_entry(&mut out, 259, TIFF_TYPE_SHORT, 1, short_val(page.compression));
        // 262: PhotometricInterpretation
        push_ifd_entry(&mut out, 262, TIFF_TYPE_SHORT, 1, short_val(page.photometric));
        // 266: FillOrder = 1 (MSB-to-LSB)
        push_ifd_entry(&mut out, 266, TIFF_TYPE_SHORT, 1, short_val(1));
        // 273: StripOffsets
        push_ifd_entry(&mut out, 273, TIFF_TYPE_LONG, 1, strip_offset.to_le_bytes());
        // 277: SamplesPerPixel
        push_ifd_entry(
            &mut out,
            277,
            TIFF_TYPE_SHORT,
            1,
            short_val(page.samples_per_pixel),
        );
        // 278: RowsPerStrip
        push_ifd_entry(&mut out, 278, TIFF_TYPE_LONG, 1, page.height.to_le_bytes());
        // 279: StripByteCounts
        push_ifd_entry(&mut out, 279, TIFF_TYPE_LONG, 1, strip_len.to_le_bytes());
        // 282: XResolution
        push_ifd_entry(
            &mut out,
            282,
            TIFF_TYPE_RATIONAL,
            1,
            xres_offset.to_le_bytes(),
        );
        // 283: YResolution
        push_ifd_entry(
            &mut out,
            283,
            TIFF_TYPE_RATIONAL,
            1,
            yres_offset.to_le_bytes(),
        );
        // 296: ResolutionUnit = 2 (inches)
        push_ifd_entry(&mut out, 296, TIFF_TYPE_SHORT, 1, short_val(2));
        // 297: PageNumber = (page_idx, total_pages)
        let page_num_u16 = u16::try_from(page_idx).unwrap_or(u16::MAX);
        push_ifd_entry(
            &mut out,
            297,
            TIFF_TYPE_SHORT,
            2,
            two_shorts_val(page_num_u16, total_pages_u16),
        );

        // Next IFD offset placeholder (0 for final page).
        prev_next_ifd_patch_pos = out.len();
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use ecclesia_mupdf::{Background, Document, Matrix};

    use crate::page_ops::pdf_doc::{PdfVal, RawPdfWriter, StreamEncoding, make_stream, rect_val};

    /// Builds a minimal PDF containing one or more bilevel image pages and decodes them via MuPDF.
    enum TestPdfFilter<'a> {
        CcittG4 {
            image_mask: bool,
            decode: [f32; 2],
        },
        Jbig2 {
            globals: Option<&'a [u8]>,
            image_mask: bool,
            decode: [f32; 2],
        },
    }

    fn build_test_pdf(pages: &[(u32, u32, &[u8])], filter: TestPdfFilter<'_>) -> Vec<u8> {
        let mut writer = RawPdfWriter::new();
        let catalog_id = writer.alloc();
        let pages_id = writer.alloc();

        let globals_id = match filter {
            TestPdfFilter::Jbig2 {
                globals: Some(g), ..
            } => {
                let id = writer.alloc();
                writer.set_val(
                    id,
                    &make_stream(BTreeMap::new(), g, StreamEncoding::Raw).unwrap(),
                );
                Some(id)
            }
            _ => None,
        };

        let mut kid_refs = Vec::with_capacity(pages.len());

        for &(w, h, stream_data) in pages {
            let img_id = writer.alloc();
            let content_id = writer.alloc();
            let page_id = writer.alloc();

            let mut img_dict = BTreeMap::new();
            img_dict.insert("Type".into(), PdfVal::Name("XObject".into()));
            img_dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
            img_dict.insert("Width".into(), PdfVal::Int(i64::from(w)));
            img_dict.insert("Height".into(), PdfVal::Int(i64::from(h)));
            img_dict.insert("BitsPerComponent".into(), PdfVal::Int(1));

            let (is_mask, decode) = match filter {
                TestPdfFilter::CcittG4 { image_mask, decode } => {
                    img_dict.insert("Filter".into(), PdfVal::Name("CCITTFaxDecode".into()));
                    let mut parms = BTreeMap::new();
                    parms.insert("K".into(), PdfVal::Int(-1));
                    parms.insert("Columns".into(), PdfVal::Int(i64::from(w)));
                    parms.insert("Rows".into(), PdfVal::Int(i64::from(h)));
                    img_dict.insert("DecodeParms".into(), PdfVal::Dict(parms));
                    (image_mask, decode)
                }
                TestPdfFilter::Jbig2 {
                    image_mask, decode, ..
                } => {
                    img_dict.insert("Filter".into(), PdfVal::Name("JBIG2Decode".into()));
                    if let Some(gid) = globals_id {
                        let mut parms = BTreeMap::new();
                        parms.insert("JBIG2Globals".into(), PdfVal::Ref(gid, 0));
                        img_dict.insert("DecodeParms".into(), PdfVal::Dict(parms));
                    }
                    (image_mask, decode)
                }
            };

            if is_mask {
                img_dict.insert("ImageMask".into(), PdfVal::Bool(true));
            } else {
                img_dict.insert("ColorSpace".into(), PdfVal::Name("DeviceGray".into()));
            }
            img_dict.insert(
                "Decode".into(),
                PdfVal::Array(vec![
                    PdfVal::Real(f64::from(decode[0])),
                    PdfVal::Real(f64::from(decode[1])),
                ]),
            );

            writer.set_val(
                img_id,
                &make_stream(img_dict, stream_data, StreamEncoding::Raw).unwrap(),
            );

            // Paint the image 1:1 onto a page of size w x h pt; for ImageMask set black fill.
            let content = if is_mask {
                format!("q 0 0 0 rg {w} 0 0 {h} 0 0 cm /Im0 Do Q\n")
            } else {
                format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q\n")
            };
            writer.set_val(
                content_id,
                &make_stream(BTreeMap::new(), content.as_bytes(), StreamEncoding::Raw).unwrap(),
            );

            let mut xobjects = BTreeMap::new();
            xobjects.insert("Im0".into(), PdfVal::Ref(img_id, 0));
            let mut resources = BTreeMap::new();
            resources.insert("XObject".into(), PdfVal::Dict(xobjects));

            let mut page_dict = BTreeMap::new();
            page_dict.insert("Type".into(), PdfVal::Name("Page".into()));
            page_dict.insert("Parent".into(), PdfVal::Ref(pages_id, 0));
            page_dict.insert("MediaBox".into(), rect_val([0.0, 0.0, w as f32, h as f32]));
            page_dict.insert("Resources".into(), PdfVal::Dict(resources));
            page_dict.insert("Contents".into(), PdfVal::Ref(content_id, 0));
            writer.set_val(page_id, &PdfVal::Dict(page_dict));

            kid_refs.push(PdfVal::Ref(page_id, 0));
        }

        let mut pages_dict = BTreeMap::new();
        pages_dict.insert("Type".into(), PdfVal::Name("Pages".into()));
        pages_dict.insert("Count".into(), PdfVal::Int(kid_refs.len() as i64));
        pages_dict.insert("Kids".into(), PdfVal::Array(kid_refs));
        writer.set_val(pages_id, &PdfVal::Dict(pages_dict));

        let mut catalog = BTreeMap::new();
        catalog.insert("Type".into(), PdfVal::Name("Catalog".into()));
        catalog.insert("Pages".into(), PdfVal::Ref(pages_id, 0));
        writer.set_val(catalog_id, &PdfVal::Dict(catalog));

        writer.finish(catalog_id, None)
    }

    fn assert_rendered_matches_bitmap(
        pdf_bytes: &[u8],
        page_idx: usize,
        expected: &BilevelBitmap,
        label: &str,
    ) {
        let doc = Document::from_bytes(pdf_bytes, "application/pdf")
            .unwrap_or_else(|e| panic!("{label}: MuPDF failed to open PDF: {e}"));
        let page = doc
            .load_page(page_idx)
            .unwrap_or_else(|e| panic!("{label}: failed to load page {page_idx}: {e}"));
        let pix = page
            .render(&Matrix::IDENTITY, Background::White)
            .unwrap_or_else(|e| panic!("{label}: failed to render page {page_idx}: {e}"));
        assert_eq!(pix.width(), expected.width(), "{label}: width mismatch");
        assert_eq!(pix.height(), expected.height(), "{label}: height mismatch");

        let stride = pix.stride();
        let bpp = pix.components();
        let samples = pix.samples();
        for y in 0..expected.height() {
            for x in 0..expected.width() {
                let off = (y as usize) * stride + (x as usize) * bpp;
                let r = samples[off];
                let g = samples[off + 1];
                let b = samples[off + 2];
                let is_ink = r < 128 && g < 128 && b < 128;
                assert_eq!(
                    is_ink,
                    expected.get_pixel(x, y),
                    "{label}: pixel mismatch at ({x}, {y}): got RGB=({r},{g},{b}), expected ink={}",
                    expected.get_pixel(x, y)
                );
            }
        }
    }

    fn make_standard_test_patterns() -> Vec<(&'static str, BilevelBitmap)> {
        let mut patterns = Vec::new();

        // 1x1 white
        patterns.push(("1x1_white", BilevelBitmap::new_white(1, 1).unwrap()));

        // 1x1 black
        let mut b1 = BilevelBitmap::new_white(1, 1).unwrap();
        b1.set_pixel(0, 0, true);
        patterns.push(("1x1_black", b1));

        // 32x16 all-white
        patterns.push(("32x16_white", BilevelBitmap::new_white(32, 16).unwrap()));

        // 32x16 all-black
        let mut blk = BilevelBitmap::new_white(32, 16).unwrap();
        for y in 0..16 {
            for x in 0..32 {
                blk.set_pixel(x, y, true);
            }
        }
        patterns.push(("32x16_black", blk));

        // 13x7 checkerboard (non-multiple-of-8 width)
        let mut chk = BilevelBitmap::new_white(13, 7).unwrap();
        for y in 0..7 {
            for x in 0..13 {
                chk.set_pixel(x, y, (x + y) % 2 == 0);
            }
        }
        patterns.push(("13x7_checkerboard", chk));

        // 317x64 synthetic text/lines
        let mut syn = BilevelBitmap::new_white(317, 64).unwrap();
        // Horizontal rule
        for x in 10..305 {
            syn.set_pixel(x, 5, true);
            syn.set_pixel(x, 6, true);
        }
        // Vertical rule
        for y in 12..58 {
            syn.set_pixel(15, y, true);
            syn.set_pixel(300, y, true);
        }
        // Synthetic glyph-like blocks and diagonals
        for col in 0..20u32 {
            let ox = 25 + col * 13;
            let oy = 18 + (col % 3) * 12;
            for dy in 0..9 {
                syn.set_pixel(ox, oy + dy, true);
                syn.set_pixel(ox + 6, oy + dy, true);
                if dy == 0 || dy == 4 || dy == 8 {
                    for dx in 0..7 {
                        syn.set_pixel(ox + dx, oy + dy, true);
                    }
                }
            }
            // Diagonal stroke
            for d in 0..7 {
                syn.set_pixel(ox + d, oy + 1 + d, true);
            }
        }
        patterns.push(("317x64_synthetic", syn));

        patterns
    }

    #[test]
    fn ccitt_g4_round_trips_bit_exact_through_mupdf() {
        for (name, bmp) in make_standard_test_patterns() {
            let encoded = encode_ccitt_g4(&bmp).unwrap();

            // Verify /DeviceGray
            let pdf_gray = build_test_pdf(
                &[(bmp.width(), bmp.height(), &encoded)],
                TestPdfFilter::CcittG4 {
                    image_mask: false,
                    decode: CCITT_G4_GRAY_DECODE,
                },
            );
            assert_rendered_matches_bitmap(&pdf_gray, 0, &bmp, &format!("CCITT_G4_Gray_{name}"));

            // Verify /ImageMask true
            let pdf_mask = build_test_pdf(
                &[(bmp.width(), bmp.height(), &encoded)],
                TestPdfFilter::CcittG4 {
                    image_mask: true,
                    decode: CCITT_G4_MASK_DECODE,
                },
            );
            assert_rendered_matches_bitmap(&pdf_mask, 0, &bmp, &format!("CCITT_G4_Mask_{name}"));
        }

        // Also exercise long white/black runs (> 2560 px) for makeup + extended makeup tables.
        let mut wide = BilevelBitmap::new_white(2800, 4).unwrap();
        for x in 0..2700 {
            wide.set_pixel(x, 1, true);
        }
        for x in 1900..2650 {
            wide.set_pixel(x, 3, true);
        }
        let encoded = encode_ccitt_g4(&wide).unwrap();
        let pdf = build_test_pdf(
            &[(wide.width(), wide.height(), &encoded)],
            TestPdfFilter::CcittG4 {
                image_mask: false,
                decode: CCITT_G4_GRAY_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf, 0, &wide, "CCITT_G4_WideRuns");
    }

    #[test]
    fn jbig2_generic_round_trips_bit_exact_through_mupdf() {
        for (name, bmp) in make_standard_test_patterns() {
            let encoded = encode_jbig2_page(&bmp, Jbig2Mode::LosslessGeneric).unwrap();

            // Verify /DeviceGray
            let pdf_gray = build_test_pdf(
                &[(bmp.width(), bmp.height(), &encoded)],
                TestPdfFilter::Jbig2 {
                    globals: None,
                    image_mask: false,
                    decode: JBIG2_GRAY_DECODE,
                },
            );
            assert_rendered_matches_bitmap(
                &pdf_gray,
                0,
                &bmp,
                &format!("JBIG2_Generic_Gray_{name}"),
            );

            // Verify /ImageMask true
            let pdf_mask = build_test_pdf(
                &[(bmp.width(), bmp.height(), &encoded)],
                TestPdfFilter::Jbig2 {
                    globals: None,
                    image_mask: true,
                    decode: JBIG2_MASK_DECODE,
                },
            );
            assert_rendered_matches_bitmap(
                &pdf_mask,
                0,
                &bmp,
                &format!("JBIG2_Generic_Mask_{name}"),
            );
        }
    }

    /// Stamps one of 4 distinct 8x12 letter-like glyphs ('H', 'O', 'E', 'T') at `(ox, oy)`.
    fn stamp_letter(bmp: &mut BilevelBitmap, ox: u32, oy: u32, kind: usize) {
        const GLYPHS: [[&str; 12]; 4] = [
            // H
            [
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "########",
                "########",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
            ],
            // O
            [
                ".######.",
                "########",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "##....##",
                "########",
                ".######.",
            ],
            // E
            [
                "########",
                "########",
                "##......",
                "##......",
                "######..",
                "######..",
                "##......",
                "##......",
                "##......",
                "##......",
                "########",
                "########",
            ],
            // T
            [
                "########",
                "########",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
                "...##...",
            ],
        ];
        let glyph = &GLYPHS[kind % GLYPHS.len()];
        for (dy, row) in glyph.iter().enumerate() {
            for (dx, ch) in row.bytes().enumerate() {
                if ch == b'#' {
                    bmp.set_pixel(ox + dx as u32, oy + dy as u32, true);
                }
            }
        }
    }

    #[test]
    fn jbig2_exact_symbol_dict_and_shared_globals_round_trip_bit_exact_through_mupdf() {
        let mut p1 = BilevelBitmap::new_white(256, 128).unwrap();
        let mut p2 = BilevelBitmap::new_white(256, 128).unwrap();

        // Populate a realistic grid of repeated 8x12 letter-like glyphs on both pages.
        for row in 0..6u32 {
            let oy = 8 + row * 18;
            for col in 0..20u32 {
                let ox = 10 + col * 12;
                stamp_letter(&mut p1, ox, oy, (row as usize * 3 + col as usize) % 4);
                stamp_letter(&mut p2, ox, oy, (row as usize * 5 + col as usize + 1) % 4);
            }
        }

        // Add a 120px horizontal rule (> MAX_GLYPH_DIM) to exercise the residual Generic Region.
        for x in 20..140 {
            p1.set_pixel(x, 120, true);
            p1.set_pixel(x, 121, true);
            p2.set_pixel(x + 40, 122, true);
            p2.set_pixel(x + 40, 123, true);
        }

        let batch = encode_jbig2_batch(&[&p1, &p2], Jbig2Mode::ExactSymbolDictionary).unwrap();
        assert!(
            batch.globals.is_some(),
            "multi-page repeated-glyph batch should emit shared /JBIG2Globals"
        );
        assert_eq!(batch.pages.len(), 2);

        let globals = batch.globals.as_deref();
        let jbig2_total = globals.map_or(0, <[u8]>::len) + batch.pages[0].len() + batch.pages[1].len();
        let jbig2_generic_total = encode_jbig2_page(&p1, Jbig2Mode::LosslessGeneric).unwrap().len()
            + encode_jbig2_page(&p2, Jbig2Mode::LosslessGeneric).unwrap().len();
        let ccitt_total = encode_ccitt_g4(&p1).unwrap().len() + encode_ccitt_g4(&p2).unwrap().len();
        eprintln!(
            "2-page 256x128 benchmark: JBIG2 SymDict={jbig2_total} B (globals={} B, p1={} B, p2={} B), JBIG2 Generic={jbig2_generic_total} B, CCITT G4={ccitt_total} B",
            globals.map_or(0, <[u8]>::len),
            batch.pages[0].len(),
            batch.pages[1].len(),
        );
        assert!(
            jbig2_total < ccitt_total,
            "expected JBIG2 ({jbig2_total} B) < CCITT G4 ({ccitt_total} B)"
        );

        // Verify /DeviceGray decoding of both pages through MuPDF.
        let pdf_gray = build_test_pdf(
            &[
                (p1.width(), p1.height(), &batch.pages[0]),
                (p2.width(), p2.height(), &batch.pages[1]),
            ],
            TestPdfFilter::Jbig2 {
                globals,
                image_mask: false,
                decode: JBIG2_GRAY_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf_gray, 0, &p1, "JBIG2_SymDict_Gray_p1");
        assert_rendered_matches_bitmap(&pdf_gray, 1, &p2, "JBIG2_SymDict_Gray_p2");

        // Verify /ImageMask true decoding of both pages through MuPDF.
        let pdf_mask = build_test_pdf(
            &[
                (p1.width(), p1.height(), &batch.pages[0]),
                (p2.width(), p2.height(), &batch.pages[1]),
            ],
            TestPdfFilter::Jbig2 {
                globals,
                image_mask: true,
                decode: JBIG2_MASK_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf_mask, 0, &p1, "JBIG2_SymDict_Mask_p1");
        assert_rendered_matches_bitmap(&pdf_mask, 1, &p2, "JBIG2_SymDict_Mask_p2");

        // Also verify single-page inline Symbol Dictionary round-trip.
        let single = encode_jbig2_page(&p1, Jbig2Mode::ExactSymbolDictionary).unwrap();
        let pdf_single = build_test_pdf(
            &[(p1.width(), p1.height(), &single)],
            TestPdfFilter::Jbig2 {
                globals: None,
                image_mask: false,
                decode: JBIG2_GRAY_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf_single, 0, &p1, "JBIG2_SymDict_Single_p1");
    }

    #[test]
    fn multipage_tiff_writes_valid_bilevel_gray_and_rgb_pages() {
        // Page 0: Bilevel 16x16 with black left half, white right half
        let mut bi = BilevelBitmap::new_white(16, 16).unwrap();
        for y in 0..16 {
            for x in 0..8 {
                bi.set_pixel(x, y, true);
            }
        }

        // Page 1: Gray8 16x16 solid mid-gray (120)
        let gray_pixels = vec![120u8; 16 * 16];

        // Page 2: Rgb8 16x16 solid vivid red (220, 40, 60)
        let mut rgb_pixels = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..(16 * 16) {
            rgb_pixels.extend_from_slice(&[220, 40, 60]);
        }

        let tiff = write_multipage_tiff(&[
            TiffPageInput {
                data: TiffPageData::Bilevel(&bi),
                dpi_x: 72,
                dpi_y: 72,
            },
            TiffPageInput {
                data: TiffPageData::Gray8 {
                    width: 16,
                    height: 16,
                    pixels: &gray_pixels,
                },
                dpi_x: 72,
                dpi_y: 72,
            },
            TiffPageInput {
                data: TiffPageData::Rgb8 {
                    width: 16,
                    height: 16,
                    pixels: &rgb_pixels,
                },
                dpi_x: 72,
                dpi_y: 72,
            },
        ])
        .unwrap();

        assert_eq!(&tiff[0..4], b"II\x2A\x00");

        let doc = Document::from_bytes(&tiff, "image/tiff").unwrap();
        assert_eq!(doc.page_count().unwrap(), 3);

        // Check Page 0 (Bilevel): left half black, right half white.
        let p0 = doc
            .load_page(0)
            .unwrap()
            .render(&Matrix::IDENTITY, Background::White)
            .unwrap();
        assert_eq!((p0.width(), p0.height()), (16, 16));
        let s0 = p0.samples();
        let left_off = 8 * p0.stride() + 2 * p0.components();
        let right_off = 8 * p0.stride() + 12 * p0.components();
        assert!(s0[left_off] < 16, "expected black ink on left half");
        assert!(s0[right_off] > 240, "expected white background on right half");

        // Check Page 1 (Gray8): ~120 across R, G, B.
        let p1 = doc
            .load_page(1)
            .unwrap()
            .render(&Matrix::IDENTITY, Background::White)
            .unwrap();
        assert_eq!((p1.width(), p1.height()), (16, 16));
        let s1 = p1.samples();
        let mid1 = 8 * p1.stride() + 8 * p1.components();
        assert!((i16::from(s1[mid1]) - 120).abs() <= 2);
        assert!((i16::from(s1[mid1 + 1]) - 120).abs() <= 2);
        assert!((i16::from(s1[mid1 + 2]) - 120).abs() <= 2);

        // Check Page 2 (Rgb8): (220, 40, 60).
        let p2 = doc
            .load_page(2)
            .unwrap()
            .render(&Matrix::IDENTITY, Background::White)
            .unwrap();
        assert_eq!((p2.width(), p2.height()), (16, 16));
        let s2 = p2.samples();
        let mid2 = 8 * p2.stride() + 8 * p2.components();
        assert!((i16::from(s2[mid2]) - 220).abs() <= 2);
        assert!((i16::from(s2[mid2 + 1]) - 40).abs() <= 2);
        assert!((i16::from(s2[mid2 + 2]) - 60).abs() <= 2);
    }

    #[test]
    fn invalid_dimensions_and_mismatched_buffers_return_typed_errors() {
        assert!(matches!(
            BilevelBitmap::new_white(0, 10),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            BilevelBitmap::new_white(10, 0),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            BilevelBitmap::try_new(0, 10, vec![]),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            BilevelBitmap::try_new(10, 0, vec![]),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            BilevelBitmap::try_new(16, 4, vec![0u8; 3]),
            Err(BilevelCodecError::BufferLengthMismatch {
                expected: 8,
                actual: 3
            })
        ));
        assert!(matches!(
            BilevelBitmap::from_gray_threshold(4, 4, &[0u8; 10], 128),
            Err(BilevelCodecError::BufferLengthMismatch {
                expected: 16,
                actual: 10
            })
        ));
        assert!(matches!(
            write_multipage_tiff(&[]),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            write_multipage_tiff(&[TiffPageInput {
                data: TiffPageData::Gray8 {
                    width: 0,
                    height: 8,
                    pixels: &[],
                },
                dpi_x: 72,
                dpi_y: 72,
            }]),
            Err(BilevelCodecError::InvalidDimensions(_))
        ));
        assert!(matches!(
            write_multipage_tiff(&[TiffPageInput {
                data: TiffPageData::Rgb8 {
                    width: 4,
                    height: 4,
                    pixels: &[0u8; 10],
                },
                dpi_x: 72,
                dpi_y: 72,
            }]),
            Err(BilevelCodecError::BufferLengthMismatch {
                expected: 48,
                actual: 10
            })
        ));
    }

    #[test]
    fn ccitt_g4_exercises_every_t4_huffman_table_entry_through_mupdf() {
        // Test every terminating run 0..=63 and every makeup multiple 64..=2624 in both white
        // and black by placing alternating runs on rows separated by all-white rows so horizontal
        // mode is exercised for every run length.
        let mut run_lengths: Vec<usize> = (0..=63).collect();
        for mult in 1..=41 {
            run_lengths.push(mult * 64);
        }
        // Width must accommodate a white run + black run of up to 2624 + small margin.
        let width: u32 = 2700;
        let height: u32 = (run_lengths.len() as u32) * 4;
        let mut bmp = BilevelBitmap::new_white(width, height).unwrap();

        for (idx, &len) in run_lengths.iter().enumerate() {
            let y_base = (idx as u32) * 4;
            // Row y_base: black run of length `len` starting at x = 0 (exercises white run 0 +
            // black run `len` + trailing white run).
            for x in 0..len {
                bmp.set_pixel(x as u32, y_base, true);
            }
            // Row y_base + 1 stays all-white to reset reference line.
            // Row y_base + 2: white run of length `len` followed by a 5px black run (exercises
            // white run `len`).
            for x in len..(len + 5).min(width as usize) {
                bmp.set_pixel(x as u32, y_base + 2, true);
            }
            // Row y_base + 3 stays all-white.
        }

        let encoded = encode_ccitt_g4(&bmp).unwrap();
        let pdf = build_test_pdf(
            &[(bmp.width(), bmp.height(), &encoded)],
            TestPdfFilter::CcittG4 {
                image_mask: false,
                decode: CCITT_G4_GRAY_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf, 0, &bmp, "CCITT_G4_AllHuffmanEntries");
    }

    #[test]
    fn jbig2_handles_overlapping_glyph_bboxes_blank_pages_and_bitmap_helpers() {
        // Verify BilevelBitmap helpers (from_gray_threshold, trailing-bit masking, is_empty_ink).
        let gray = [10u8, 200, 127, 128, 0, 255];
        let thresh = BilevelBitmap::from_gray_threshold(3, 2, &gray, 128).unwrap();
        assert!(thresh.get_pixel(0, 0));
        assert!(!thresh.get_pixel(1, 0));
        assert!(thresh.get_pixel(2, 0));
        assert!(!thresh.get_pixel(0, 1));
        assert!(thresh.get_pixel(1, 1));
        assert!(!thresh.get_pixel(2, 1));
        assert!(!thresh.get_pixel(99, 99));
        assert!(!thresh.is_empty_ink());

        // Trailing bits in a non-byte-aligned row must be zeroed by try_new.
        let masked = BilevelBitmap::try_new(3, 1, vec![0x1F]).unwrap();
        assert!(masked.is_empty_ink());

        // Build a 2-page batch where Page 0 has repeated nested/overlapping bounding boxes
        // (an open box enclosing a detached inner dot starting at the same top row y, causing
        // negative IADS deltas) and Page 1 is completely blank.
        let mut p0 = BilevelBitmap::new_white(128, 64).unwrap();
        for col in 0..8u32 {
            let ox = 4 + col * 15;
            for row in 0..3u32 {
                let oy = 4 + row * 18;
                // U-shaped outer frame (12x12) with open top
                for dy in 0..12 {
                    p0.set_pixel(ox, oy + dy, true);
                    p0.set_pixel(ox + 11, oy + dy, true);
                }
                for dx in 0..12 {
                    p0.set_pixel(ox + dx, oy + 11, true);
                }
                // Detached 2x2 dot starting at the SAME top row `oy` inside the U's x-range!
                p0.set_pixel(ox + 5, oy, true);
                p0.set_pixel(ox + 6, oy, true);
                p0.set_pixel(ox + 5, oy + 1, true);
                p0.set_pixel(ox + 6, oy + 1, true);
            }
        }
        let p1 = BilevelBitmap::new_white(128, 64).unwrap();

        let batch = encode_jbig2_batch(&[&p0, &p1], Jbig2Mode::ExactSymbolDictionary).unwrap();
        let pdf = build_test_pdf(
            &[
                (p0.width(), p0.height(), &batch.pages[0]),
                (p1.width(), p1.height(), &batch.pages[1]),
            ],
            TestPdfFilter::Jbig2 {
                globals: batch.globals.as_deref(),
                image_mask: false,
                decode: JBIG2_GRAY_DECODE,
            },
        );
        assert_rendered_matches_bitmap(&pdf, 0, &p0, "JBIG2_OverlapBBox_p0");
        assert_rendered_matches_bitmap(&pdf, 1, &p1, "JBIG2_Blank_p1");

        // Empty batch returns empty result without error.
        let empty = encode_jbig2_batch(&[], Jbig2Mode::ExactSymbolDictionary).unwrap();
        assert!(empty.globals.is_none());
        assert!(empty.pages.is_empty());
    }
}
