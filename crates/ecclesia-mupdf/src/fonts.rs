//! MuPDF's built-in fonts, for documents that don't embed theirs.
//!
//! EcclesiaPDF's `csrc/ecclesia/builtin_fonts.c` asks this loader for each font by file name. We ship the base-14
//! fonts (URW) and Charis SIL in the binary, about 800 KB; every other font in MuPDF's table (Noto, CJK) is left to a
//! download pack (D8), so the loader returns nothing for it and MuPDF falls back to system fonts.

use core::ffi::{CStr, c_char, c_int, c_uchar};
use core::ptr;

macro_rules! fonts {
    ($($dir:literal / $file:literal),* $(,)?) => {
        [$((
            $file,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../third_party/mupdf/resources/fonts/",
                $dir,
                "/",
                $file
            ))
            .as_slice(),
        )),*]
    };
}

// shortcut: stored uncompressed (upstream compresses its archive); compress them if the 15 MB budget gets tight.
static FONTS: [(&str, &[u8]); 18] = fonts![
    "urw" / "Dingbats.cff",
    "urw" / "NimbusMonoPS-Regular.cff",
    "urw" / "NimbusMonoPS-Italic.cff",
    "urw" / "NimbusMonoPS-Bold.cff",
    "urw" / "NimbusMonoPS-BoldItalic.cff",
    "urw" / "NimbusRoman-Regular.cff",
    "urw" / "NimbusRoman-Italic.cff",
    "urw" / "NimbusRoman-Bold.cff",
    "urw" / "NimbusRoman-BoldItalic.cff",
    "urw" / "NimbusSans-Regular.cff",
    "urw" / "NimbusSans-Italic.cff",
    "urw" / "NimbusSans-Bold.cff",
    "urw" / "NimbusSans-BoldItalic.cff",
    "urw" / "StandardSymbolsPS.cff",
    "sil" / "CharisSIL.cff",
    "sil" / "CharisSIL-Italic.cff",
    "sil" / "CharisSIL-Bold.cff",
    "sil" / "CharisSIL-BoldItalic.cff",
];

/// The bytes of a built-in font by file name.
fn find(file_name: &[u8]) -> Option<&'static [u8]> {
    FONTS
        .iter()
        .find(|(name, _)| name.as_bytes() == file_name)
        .map(|(_, data)| *data)
}

/// The loader the shim hands to MuPDF (`ex_font_loader`): the font's bytes, valid for the life of the process, or
/// NULL.
///
/// # Safety
///
/// `file_name` must be null or a valid NUL-terminated string, and `size` must be null or a valid writable pointer.
pub(crate) unsafe extern "C" fn load(file_name: *const c_char, size: *mut c_int) -> *const c_uchar {
    if file_name.is_null() || size.is_null() {
        return ptr::null();
    }
    std::panic::catch_unwind(|| {
        // SAFETY: `file_name` is non-null and NUL-terminated per caller contract.
        let name = unsafe { CStr::from_ptr(file_name) };
        let Some(data) = find(name.to_bytes()) else {
            return ptr::null();
        };
        let Ok(len) = c_int::try_from(data.len()) else {
            return ptr::null();
        };
        // SAFETY: `size` is non-null and writable per caller contract.
        unsafe { size.write(len) };
        data.as_ptr()
    })
    .unwrap_or(ptr::null())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_base14_and_nothing_else() {
        let times = find(b"NimbusRoman-Regular.cff").expect("Times is built in");
        assert!(times.len() > 10_000);
        assert!(find(b"NotoSerif-Regular.otf").is_none());
    }
}
