//! Pure-Rust JPEG XL image decoder bridged into MuPDF via `jxl-oxide`.
//!
//! Replaces the third-party C `jxldec` library with a memory-safe, SIMD-accelerated
//! pure-Rust JPEG XL implementation supporting grayscale, RGB, CMYK, alpha, and ICC profiles.

use core::ffi::{c_int, c_uchar};
use core::ptr;
use std::io::Cursor;

use ecclesia_mupdf_sys::ex_jxl_result;
use jxl_oxide::{JxlImage, PixelFormat};

/// Allocates a heap copy of `bytes` as a raw `(ptr, len)` pair owned by Rust until [`free_callback`].
fn leak_bytes(bytes: Vec<u8>) -> (*mut c_uchar, usize) {
    if bytes.is_empty() {
        return (ptr::null_mut(), 0);
    }
    let boxed: Box<[u8]> = bytes.into_boxed_slice();
    let len = boxed.len();
    let raw = Box::into_raw(boxed) as *mut c_uchar;
    (raw, len)
}

/// Reclaims a `(ptr, len)` pair previously produced by [`leak_bytes`].
///
/// # Safety
///
/// `ptr` and `len` must have come from [`leak_bytes`] and not yet been freed.
unsafe fn reclaim_bytes(ptr: *mut c_uchar, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice = ptr::slice_from_raw_parts_mut(ptr, len);
        // SAFETY: `slice` was created from `Box::<[u8]>::into_raw` with identical length.
        unsafe { drop(Box::from_raw(slice)) };
    }
}

/// Quantizes a normalized floating-point sample in `[0.0, 1.0]` to an 8-bit unsigned channel value.
fn sample_to_u8(sample: f32) -> u8 {
    let scaled = sample.clamp(0.0, 1.0) * 255.0 + 0.5;
    // `scaled` is finite and in `[0.5, 255.5]`, so saturating conversion to `u8` stays within `[0, 255]`.
    scaled as u8
}

fn decode_impl(data: &[u8], decode_pixels: bool) -> Option<ex_jxl_result> {
    let image = JxlImage::builder().read(Cursor::new(data)).ok()?;
    let width = c_int::try_from(image.width()).ok()?;
    let height = c_int::try_from(image.height()).ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }

    let (channels, has_alpha) = match image.pixel_format() {
        PixelFormat::Gray => (1, false),
        PixelFormat::Graya => (1, true),
        PixelFormat::Rgb => (3, false),
        PixelFormat::Rgba => (3, true),
        PixelFormat::Cmyk => (4, false),
        PixelFormat::Cmyka => (4, true),
    };

    let icc_vec = image.rendered_icc();

    let out_bytes = if decode_pixels {
        let render = image.render_frame(0).ok()?;
        let fb = render.image_all_channels();
        let expected_channels = usize::try_from(channels).ok()? + usize::from(has_alpha);
        if fb.channels() < expected_channels {
            return None;
        }
        let src_ch = fb.channels();
        let src = fb.buf();
        let pixel_count = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?;
        let total_samples = pixel_count.checked_mul(expected_channels)?;
        let mut out_bytes = Vec::new();
        out_bytes.try_reserve_exact(total_samples).ok()?;
        if src_ch == expected_channels {
            for &sample in src.iter().take(total_samples) {
                out_bytes.push(sample_to_u8(sample));
            }
        } else {
            for chunk in src.chunks_exact(src_ch).take(pixel_count) {
                for &sample in &chunk[..expected_channels] {
                    out_bytes.push(sample_to_u8(sample));
                }
            }
        }
        out_bytes
    } else {
        Vec::new()
    };

    let (icc, icc_len) = leak_bytes(icc_vec);
    let (pixels, pixels_len) = leak_bytes(out_bytes);

    Some(ex_jxl_result {
        width,
        height,
        channels,
        has_alpha: c_int::from(has_alpha),
        premultiplied: 0,
        pixels,
        pixels_len,
        icc,
        icc_len,
    })
}

/// FFI callback invoked by MuPDF's `jxl_decode.c` bridge.
///
/// # Safety
///
/// `data` must point to `size` readable bytes and `out` must be a valid writable pointer.
pub(crate) unsafe extern "C" fn decode_callback(
    data: *const c_uchar,
    size: usize,
    decode_pixels: c_int,
    out: *mut ex_jxl_result,
) -> c_int {
    if data.is_null() || size == 0 || size > isize::MAX as usize || out.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `data` is valid for `size` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(data, size) };
    let decoded = std::panic::catch_unwind(|| decode_impl(bytes, decode_pixels != 0))
        .ok()
        .flatten();
    match decoded {
        Some(res) => {
            // SAFETY: Caller guarantees `out` is valid for writes.
            unsafe { out.write(res) };
            1
        }
        None => 0,
    }
}

/// FFI callback freeing pixel and ICC buffers allocated by [`decode_callback`].
///
/// # Safety
///
/// `res` must be either null or point to an [`ex_jxl_result`] populated by [`decode_callback`].
pub(crate) unsafe extern "C" fn free_callback(res: *mut ex_jxl_result) {
    if res.is_null() {
        return;
    }
    // SAFETY: `res` is valid and uniquely owned by the C bridge at cleanup time.
    let r = unsafe { &mut *res };
    // SAFETY: Buffers came from `leak_bytes` inside `decode_impl`.
    unsafe {
        reclaim_bytes(r.pixels, r.pixels_len);
        reclaim_bytes(r.icc, r.icc_len);
    }
    r.pixels = ptr::null_mut();
    r.pixels_len = 0;
    r.icc = ptr::null_mut();
    r.icc_len = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_corrupt_jxl_input_without_panicking() {
        assert!(decode_impl(b"not a jxl stream", false).is_none());
        assert!(decode_impl(b"not a jxl stream", true).is_none());
    }
}
