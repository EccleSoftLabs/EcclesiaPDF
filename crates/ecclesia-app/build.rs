//! Embeds the default app icon (`packaging/windows/ecclesiapdf.ico`, S1 scroll design) as `RT_GROUP_ICON` 1
//! (used by Explorer, shortcuts, and NSH's window class `LoadIconW(.., 1)`), 4 optional selectable
//! Main App Icons (`RT_GROUP_ICON 77..=80`, `packaging/windows/app_icons/*.ico`), plus all 15 per-filetype
//! icons across all five selectable packs:
//!   - `RT_GROUP_ICON 2..=16`:  `T3` Tango + Flush Matte Footer (default, `packaging/windows/filetypes/t3/*.ico`)
//!   - `RT_GROUP_ICON 17..=31`: `G2` GNOME + Flush Matte Footer (Settings option, `packaging/windows/filetypes/g2/*.ico`)
//!   - `RT_GROUP_ICON 32..=46`: `T1` Tango Classic + Glossy Pill Footer (Settings option, `packaging/windows/filetypes/t1/*.ico`)
//!   - `RT_GROUP_ICON 47..=61`: `T4` Tango Clean Printed Ink (Settings option, `packaging/windows/filetypes/t4/*.ico`)
//!   - `RT_GROUP_ICON 62..=76`: `G1` GNOME Disc + Flat Rounded Chip (Settings option, `packaging/windows/filetypes/g1/*.ico`)
//!   - `RT_GROUP_ICON 77..=80`: Optional Main App Icons (`App T1`, `App T1 Inscribed`, `App G1`, `App G1 Inscribed`)
//!
//! Windows Explorer displays a distinct icon for every supported format via `ecclesiapdf.exe,-<id>`.
//!
//! The resource file is written here rather than by `rc.exe`, which isn't on the path of a plain cargo build: a `.res`
//! is a short list of headed records, and the MSVC linker takes it as an input like an object file.

use std::path::PathBuf;
use std::{env, fs};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// MOVEABLE | PURE | DISCARDABLE, as `rc.exe` marks icons.
const ICON_FLAGS: u16 = 0x1030;

/// Deterministic `(group_id, relative_path)` mapping for embedded per-filetype icons.
/// Must stay in sync with `crates/ecclesia-platform/src/associations.rs` and `packaging/windows/build-msi.ps1`.
const FILETYPE_ICONS: &[(u16, &str)] = &[
    // Default pack: T3 (Tango + Flush Matte Footer Band, IDs 2..=16)
    (2, "t3/pdf.ico"),
    (3, "t3/md.ico"),
    (4, "t3/epub.ico"),
    (5, "t3/djvu.ico"),
    (6, "t3/xps.ico"),
    (7, "t3/oxps.ico"),
    (8, "t3/cbz.ico"),
    (9, "t3/cbr.ico"),
    (10, "t3/mobi.ico"),
    (11, "t3/prc.ico"),
    (12, "t3/fb2.ico"),
    (13, "t3/svg.ico"),
    (14, "t3/html.ico"),
    (15, "t3/expdf.ico"),
    (16, "t3/img.ico"),
    // Optional Settings pack: G2 (GNOME Desktop Icons + Flush Matte Footer Band, IDs 17..=31)
    (17, "g2/pdf.ico"),
    (18, "g2/md.ico"),
    (19, "g2/epub.ico"),
    (20, "g2/djvu.ico"),
    (21, "g2/xps.ico"),
    (22, "g2/oxps.ico"),
    (23, "g2/cbz.ico"),
    (24, "g2/cbr.ico"),
    (25, "g2/mobi.ico"),
    (26, "g2/prc.ico"),
    (27, "g2/fb2.ico"),
    (28, "g2/svg.ico"),
    (29, "g2/html.ico"),
    (30, "g2/expdf.ico"),
    (31, "g2/img.ico"),
    // Optional Settings pack: T1 (Tango Classic + Glossy Pill Footer, IDs 32..=46)
    (32, "t1/pdf.ico"),
    (33, "t1/md.ico"),
    (34, "t1/epub.ico"),
    (35, "t1/djvu.ico"),
    (36, "t1/xps.ico"),
    (37, "t1/oxps.ico"),
    (38, "t1/cbz.ico"),
    (39, "t1/cbr.ico"),
    (40, "t1/mobi.ico"),
    (41, "t1/prc.ico"),
    (42, "t1/fb2.ico"),
    (43, "t1/svg.ico"),
    (44, "t1/html.ico"),
    (45, "t1/expdf.ico"),
    (46, "t1/img.ico"),
    // Optional Settings pack: T4 (Tango Clean Printed Ink, IDs 47..=61)
    (47, "t4/pdf.ico"),
    (48, "t4/md.ico"),
    (49, "t4/epub.ico"),
    (50, "t4/djvu.ico"),
    (51, "t4/xps.ico"),
    (52, "t4/oxps.ico"),
    (53, "t4/cbz.ico"),
    (54, "t4/cbr.ico"),
    (55, "t4/mobi.ico"),
    (56, "t4/prc.ico"),
    (57, "t4/fb2.ico"),
    (58, "t4/svg.ico"),
    (59, "t4/html.ico"),
    (60, "t4/expdf.ico"),
    (61, "t4/img.ico"),
    // Optional Settings pack: G1 (GNOME Disc + Flat Rounded Chip, IDs 62..=76)
    (62, "g1/pdf.ico"),
    (63, "g1/md.ico"),
    (64, "g1/epub.ico"),
    (65, "g1/djvu.ico"),
    (66, "g1/xps.ico"),
    (67, "g1/oxps.ico"),
    (68, "g1/cbz.ico"),
    (69, "g1/cbr.ico"),
    (70, "g1/mobi.ico"),
    (71, "g1/prc.ico"),
    (72, "g1/fb2.ico"),
    (73, "g1/svg.ico"),
    (74, "g1/html.ico"),
    (75, "g1/expdf.ico"),
    (76, "g1/img.ico"),
];

/// Optional selectable Main App Icons embedded alongside default `S1` (`RT_GROUP_ICON` 1).
/// Must stay in sync with `crates/ecclesia-platform/src/app_icon.rs`.
const APP_ICONS: &[(u16, &str)] = &[
    (77, "app-t1.ico"),
    (78, "app-t1-inscribed.ico"),
    (79, "app-g1.ico"),
    (80, "app-g1-inscribed.ico"),
    (81, "app-v1.ico"),
    (82, "app-v2.ico"),
    (83, "app-v3.ico"),
    (84, "app-v6.ico"),
    (85, "app-s2.ico"),
    (86, "app-s3.ico"),
    (87, "app-s6.ico"),
];

fn main() {
    let manifest =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let packaging_win = manifest.join("../../packaging/windows");
    let app_icon = packaging_win.join("ecclesiapdf.ico");
    println!("cargo:rerun-if-changed={}", app_icon.display());

    let app_icons_dir = packaging_win.join("app_icons");
    for &(_, file) in APP_ICONS {
        println!(
            "cargo:rerun-if-changed={}",
            app_icons_dir.join(file).display()
        );
    }

    let ft_dir = packaging_win.join("filetypes");
    for &(_, file) in FILETYPE_ICONS {
        println!("cargo:rerun-if-changed={}", ft_dir.join(file).display());
    }

    let windows_msvc = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !windows_msvc {
        return;
    }

    let mut groups: Vec<(u16, Vec<u8>)> =
        Vec::with_capacity(1 + FILETYPE_ICONS.len() + APP_ICONS.len());
    groups.push((
        1,
        fs::read(&app_icon).unwrap_or_else(|e| panic!("reading {}: {e}", app_icon.display())),
    ));
    for &(group_id, file) in FILETYPE_ICONS {
        let p = ft_dir.join(file);
        let bytes = fs::read(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()));
        groups.push((group_id, bytes));
    }
    for &(group_id, file) in APP_ICONS {
        let p = app_icons_dir.join(file);
        let bytes = fs::read(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()));
        groups.push((group_id, bytes));
    }

    let res =
        PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("ecclesiapdf.res");
    fs::write(&res, resource_file(&groups)).expect("writing the icon resource");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

/// A `.res` holding each `.ico` image as a unique `RT_ICON` (ids 1..) and each icon group as
/// `RT_GROUP_ICON` `group_id` (1 = app icon, 2..=16 = T3, 17..=31 = G2, 32..=46 = T1).
fn resource_file(groups: &[(u16, Vec<u8>)]) -> Vec<u8> {
    // The empty record every .res starts with.
    let mut out = Vec::new();
    record(&mut out, 0, 0, 0, &[]);

    let mut next_icon_id: u16 = 1;
    for (group_id, ico) in groups {
        let word = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
        let dword = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().expect("four bytes"));
        assert!(
            ico.len() >= 6 && word(0) == 0 && word(2) == 1,
            "icon group {group_id} is not a valid .ico file"
        );
        let count = word(4);
        let mut group = Vec::with_capacity(6 + 14 * usize::from(count));
        group.extend_from_slice(&[0, 0, 1, 0]);
        group.extend_from_slice(&count.to_le_bytes());
        for i in 0..count {
            let entry = 6 + 16 * usize::from(i);
            let (size, offset) = (dword(entry + 8) as usize, dword(entry + 12) as usize);
            let id = next_icon_id;
            next_icon_id = next_icon_id
                .checked_add(1)
                .expect("icon resource id overflow");
            record(
                &mut out,
                RT_ICON,
                id,
                ICON_FLAGS,
                &ico[offset..offset + size],
            );
            // The directory entry as the file has it, its last field the resource id instead of the file offset.
            group.extend_from_slice(&ico[entry..entry + 12]);
            group.extend_from_slice(&id.to_le_bytes());
        }
        record(&mut out, RT_GROUP_ICON, *group_id, ICON_FLAGS, &group);
    }
    out
}

/// Appends one resource record with numeric type and name, language neutral, its data padded to four bytes.
fn record(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let ordinal = |v: u16| [0xff, 0xff, v.to_le_bytes()[0], v.to_le_bytes()[1]];
    let size = u32::try_from(data.len()).expect("icon image under 4 GB");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // header size
    out.extend_from_slice(&ordinal(kind));
    out.extend_from_slice(&ordinal(name));
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // language
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}
