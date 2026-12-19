//! Selectable Main App Icons with instant live hot-swapping without restarting the app.
//!
//! All 5 selectable app icons are embedded inside `ecclesiapdf.exe` as `RT_GROUP_ICON` resources
//! (`crates/app/build.rs`):
//!   - [`AppIconStyle::ScrollS1`] (`"s1"`, `RT_GROUP_ICON` 1: Golden Scroll & Quill, default)
//!   - [`AppIconStyle::ClassicT1`] (`"t1"`, `RT_GROUP_ICON` 77: Classic Stack)
//!   - [`AppIconStyle::ClassicT1Inscribed`] (`"t1_inscribed"`, `RT_GROUP_ICON` 78: Classic Stack "Ecclesia PDF")
//!   - [`AppIconStyle::TileG1`] (`"g1"`, `RT_GROUP_ICON` 79: Tile Stack)
//!   - [`AppIconStyle::TileG1Inscribed`] (`"g1_inscribed"`, `RT_GROUP_ICON` 80: Tile Stack "Ecclesia PDF")
//!
//! On Windows, [`apply_window_icon`] loads DPI-scaled `ICON_BIG` and `ICON_SMALL` handles from the
//! running executable's embedded `RT_GROUP_ICON` resource (`LoadImageW` with `LR_SHARED`) and sends
//! `WM_SETICON` to every top-level window belonging to the current process (`EnumWindows` +
//! `GetWindowThreadProcessId`), updating title bars, Alt+Tab, and the taskbar instantaneously.
//! [`update_shortcuts`] additionally updates Start Menu, Desktop, and pinned Taskbar `.lnk`
//! shortcuts targeting our executable via `IShellLinkW` + `SHChangeNotify` (pointing directly at the
//! embedded executable icon resource without writing loose `.ico` files to disk).

use std::sync::atomic::{AtomicU16, Ordering};

/// Selectable Main App Icon style (must stay in sync with `crates/app/build.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppIconStyle {
    /// Default app icon: `S1`: Golden Scroll & Quill (`RT_GROUP_ICON` 1).
    #[default]
    ScrollS1,
    /// Optional app icon: `S2`: Shiny Scroll Left Tilt (`RT_GROUP_ICON` 85).
    ScrollS2,
    /// Optional app icon: `S3`: Shiny Scroll Crimson Ribbon (`RT_GROUP_ICON` 86).
    ScrollS3,
    /// Optional app icon: `S6`: Shiny Scroll Slate Parchment (`RT_GROUP_ICON` 87).
    ScrollS6,
    /// Optional app icon: `V1`: Scroll Classic (`RT_GROUP_ICON` 81).
    ScrollV1,
    /// Optional app icon: `V2`: Scroll Left Tilt (`RT_GROUP_ICON` 82).
    ScrollV2,
    /// Optional app icon: `V3`: Scroll Crimson Ribbon (`RT_GROUP_ICON` 83).
    ScrollV3,
    /// Optional app icon: `V6`: Scroll Slate Parchment (`RT_GROUP_ICON` 84).
    ScrollV6,
    /// Optional app icon: `App T1`: Classic Stack (`RT_GROUP_ICON` 77).
    ClassicT1,
    /// Optional app icon: `App T1 Inscribed`: Classic Stack with "Ecclesia PDF" (`RT_GROUP_ICON` 78).
    ClassicT1Inscribed,
    /// Optional app icon: `App G1`: Tile Stack (`RT_GROUP_ICON` 79).
    TileG1,
    /// Optional app icon: `App G1 Inscribed`: Tile Stack with "Ecclesia PDF" (`RT_GROUP_ICON` 80).
    TileG1Inscribed,
}

impl AppIconStyle {
    /// All selectable app icon styles in Settings display order.
    pub const ALL: [Self; 12] = [
        Self::ScrollS1,
        Self::ScrollS2,
        Self::ScrollS3,
        Self::ScrollS6,
        Self::ScrollV1,
        Self::ScrollV2,
        Self::ScrollV3,
        Self::ScrollV6,
        Self::ClassicT1,
        Self::ClassicT1Inscribed,
        Self::TileG1,
        Self::TileG1Inscribed,
    ];

    /// Stable persisted identifier stored in `settings.toml` (`app_icon_style`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::ScrollS1 => "s1",
            Self::ScrollS2 => "s2",
            Self::ScrollS3 => "s3",
            Self::ScrollS6 => "s6",
            Self::ScrollV1 => "v1",
            Self::ScrollV2 => "v2",
            Self::ScrollV3 => "v3",
            Self::ScrollV6 => "v6",
            Self::ClassicT1 => "t1",
            Self::ClassicT1Inscribed => "t1_inscribed",
            Self::TileG1 => "g1",
            Self::TileG1Inscribed => "g1_inscribed",
        }
    }

    /// Parses a persisted style identifier (`"s1"`, `"s2"`, `"s3"`, `"s6"`, `"v1"`, `"v2"`, `"v3"`,
    /// `"v6"`, `"t1"`, `"t1_inscribed"`, `"g1"`, `"g1_inscribed"` and hyphenated/readable aliases).
    #[must_use]
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "s1" | "default" | "scroll" => Some(Self::ScrollS1),
            "s2" | "app-s2" => Some(Self::ScrollS2),
            "s3" | "app-s3" => Some(Self::ScrollS3),
            "s6" | "app-s6" => Some(Self::ScrollS6),
            "v1" | "app-v1" => Some(Self::ScrollV1),
            "v2" | "app-v2" => Some(Self::ScrollV2),
            "v3" | "app-v3" => Some(Self::ScrollV3),
            "v6" | "app-v6" => Some(Self::ScrollV6),
            "t1" | "app-t1" | "classic_stack" => Some(Self::ClassicT1),
            "t1_inscribed" | "t1-inscribed" | "app-t1-inscribed" => Some(Self::ClassicT1Inscribed),
            "g1" | "app-g1" | "tile_disc" => Some(Self::TileG1),
            "g1_inscribed" | "g1-inscribed" | "app-g1-inscribed" => Some(Self::TileG1Inscribed),
            _ => None,
        }
    }

    /// Embedded Windows `RT_GROUP_ICON` resource id inside `ecclesiapdf.exe`.
    #[must_use]
    pub const fn resource_id(self) -> u16 {
        match self {
            Self::ScrollS1 => 1,
            Self::ClassicT1 => 77,
            Self::ClassicT1Inscribed => 78,
            Self::TileG1 => 79,
            Self::TileG1Inscribed => 80,
            Self::ScrollV1 => 81,
            Self::ScrollV2 => 82,
            Self::ScrollV3 => 83,
            Self::ScrollV6 => 84,
            Self::ScrollS2 => 85,
            Self::ScrollS3 => 86,
            Self::ScrollS6 => 87,
        }
    }

    /// Converts an embedded `RT_GROUP_ICON` resource id back to its [`AppIconStyle`].
    #[must_use]
    pub const fn from_resource_id(res_id: u16) -> Self {
        match res_id {
            77 => Self::ClassicT1,
            78 => Self::ClassicT1Inscribed,
            79 => Self::TileG1,
            80 => Self::TileG1Inscribed,
            81 => Self::ScrollV1,
            82 => Self::ScrollV2,
            83 => Self::ScrollV3,
            84 => Self::ScrollV6,
            85 => Self::ScrollS2,
            86 => Self::ScrollS3,
            87 => Self::ScrollS6,
            _ => Self::ScrollS1,
        }
    }

    /// Icon index passed to `IShellLinkW::SetIconLocation(exe, index)`.
    ///
    /// Returns `0` for the default primary icon (`S1`) and `-<resource_id>` for embedded alternate
    /// `RT_GROUP_ICON` resources (`-77..=-80`).
    #[must_use]
    pub const fn shortcut_icon_index(self) -> i32 {
        match self {
            Self::ScrollS1 => 0,
            other => -(other.resource_id() as i32),
        }
    }
}

/// Process-wide active `RT_GROUP_ICON` resource id so newly created windows (Settings, detached
/// workspace windows, initial main window paint) immediately adopt the user's chosen icon.
static ACTIVE_RESOURCE_ID: AtomicU16 = AtomicU16::new(1);

/// Returns the currently active [`AppIconStyle`] recorded for this running process.
#[must_use]
pub fn active_style() -> AppIconStyle {
    AppIconStyle::from_resource_id(ACTIVE_RESOURCE_ID.load(Ordering::Relaxed))
}

/// Records `style` as the active process-wide icon style without enumerating windows yet.
pub fn set_active_style(style: AppIconStyle) {
    ACTIVE_RESOURCE_ID.store(style.resource_id(), Ordering::Relaxed);
}

/// Applies `style` live to every top-level window belonging to the current process without restart.
///
/// Updates [`active_style`] first so any windows opened subsequently automatically receive `style`.
/// On Windows, enumerates all process top-level HWNDs via `EnumWindows` and sends `WM_SETICON` for
/// both `ICON_BIG` and `ICON_SMALL` loaded from the executable's embedded `RT_GROUP_ICON` resource.
/// No-op on non-Windows platforms.
pub fn apply_window_icon(style: AppIconStyle) {
    set_active_style(style);
    #[cfg(windows)]
    win::apply_to_all_process_windows(style);
}

/// Applies `style` to a single raw native window handle (`HWND` cast to `isize` on Windows).
///
/// Used by the Windows window bridge when a newly shown top-level window first appears.
/// No-op on non-Windows platforms.
pub fn apply_to_window_handle(raw_hwnd: isize, style: AppIconStyle) {
    #[cfg(windows)]
    win::apply_to_raw_hwnd(raw_hwnd, style);
    #[cfg(not(windows))]
    let _ = (raw_hwnd, style);
}

/// Updates Start Menu, Desktop, and pinned Taskbar `.lnk` shortcuts pointing at the current
/// executable to reference `style`'s embedded icon resource, and notifies Windows Shell.
///
/// Returns the number of shortcuts updated (`0` on non-Windows platforms or when running unpacked
/// with no installed shortcuts).
#[must_use]
pub fn update_shortcuts(style: AppIconStyle) -> usize {
    #[cfg(windows)]
    {
        win::update_shortcuts(style)
    }
    #[cfg(not(windows))]
    {
        let _ = style;
        0
    }
}

/// Case-insensitive executable filename comparison so Windows shortcut updates only ever touch
/// `.lnk` files whose target matches our own executable.
#[cfg(any(windows, test))]
fn same_exe_name(target_path: &str, expected_exe_name: &str) -> bool {
    let target_name = target_path.rsplit(['\\', '/']).next().unwrap_or("");
    !target_name.is_empty() && target_name.eq_ignore_ascii_case(expected_exe_name)
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile, STGM_READWRITE,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows::Win32::UI::Shell::{
        IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellLink,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
        LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
    };
    use windows::core::{BOOL, Interface, PCWSTR};

    use super::{AppIconStyle, same_exe_name};

    struct EnumContext {
        pid: u32,
        style: AppIconStyle,
    }

    pub(super) fn apply_to_all_process_windows(style: AppIconStyle) {
        let mut ctx = EnumContext {
            // SAFETY: plain Win32 query returning the current process identifier.
            pid: unsafe { GetCurrentProcessId() },
            style,
        };
        let ptr = (&raw mut ctx) as isize;
        // SAFETY: `ctx` stays alive on this stack frame for the entire synchronous `EnumWindows`
        // call, and `enum_process_windows_proc` only reads it on this thread.
        unsafe {
            let _ = EnumWindows(Some(enum_process_windows_proc), LPARAM(ptr));
        }
    }

    pub(super) fn apply_to_raw_hwnd(raw_hwnd: isize, style: AppIconStyle) {
        if raw_hwnd == 0 {
            return;
        }
        let hwnd = HWND(std::ptr::without_provenance_mut(raw_hwnd as usize));
        apply_to_hwnd(hwnd, style);
    }

    unsafe extern "system" fn enum_process_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if lparam.0 == 0 {
            return BOOL(0);
        }
        // SAFETY: `lparam` points to the stack-local `EnumContext` owned by `apply_to_all_process_windows`.
        let ctx = unsafe { &*(lparam.0 as *const EnumContext) };
        let mut win_pid: u32 = 0;
        // SAFETY: `hwnd` is a live top-level window enumerated by `EnumWindows`, and `win_pid` is valid.
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut win_pid)) };
        if win_pid == ctx.pid {
            apply_to_hwnd(hwnd, ctx.style);
        }
        BOOL(1)
    }

    fn apply_to_hwnd(hwnd: HWND, style: AppIconStyle) {
        let res_id = usize::from(style.resource_id());
        // SAFETY: loading shared (`LR_SHARED`) icon resources embedded in the current module and
        // sending `WM_SETICON` synchronously to a window belonging to our own process. Windows owns
        // `LR_SHARED` handles for the lifetime of the module so they must not be destroyed.
        unsafe {
            let Ok(instance) = GetModuleHandleW(None) else {
                return;
            };
            let dpi = match GetDpiForWindow(hwnd) {
                0 => 96,
                dpi => dpi,
            };
            let specs = [
                (SM_CXICON, SM_CYICON, ICON_BIG),
                (SM_CXSMICON, SM_CYSMICON, ICON_SMALL),
            ];
            for (metric_x, metric_y, slot) in specs {
                let cx = GetSystemMetricsForDpi(metric_x, dpi).max(16);
                let cy = GetSystemMetricsForDpi(metric_y, dpi).max(16);
                if let Ok(handle) = LoadImageW(
                    Some(instance.into()),
                    PCWSTR(std::ptr::without_provenance::<u16>(res_id)),
                    IMAGE_ICON,
                    cx,
                    cy,
                    LR_SHARED,
                ) {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(slot as usize)),
                        Some(LPARAM(handle.0 as isize)),
                    );
                }
            }
        }
    }

    fn wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn collect_lnk_files(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                {
                    out.push(path);
                }
            } else if depth > 0 && path.is_dir() {
                collect_lnk_files(&path, depth - 1, out);
            }
        }
    }

    fn shortcut_candidates() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let base = PathBuf::from(appdata);
            collect_lnk_files(
                &base.join(r"Microsoft\Windows\Start Menu\Programs"),
                2,
                &mut out,
            );
            collect_lnk_files(
                &base.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"),
                0,
                &mut out,
            );
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            collect_lnk_files(&PathBuf::from(profile).join("Desktop"), 0, &mut out);
        }
        out
    }

    fn update_one_shortcut(lnk: &Path, exe_name: &str, exe_path: &Path, icon_index: i32) -> bool {
        // SAFETY: COM is initialized on this thread by the caller, and all wide string buffers stay
        // alive across each Win32 call.
        unsafe {
            let Ok(link): windows::core::Result<IShellLinkW> =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            else {
                return false;
            };
            let Ok(persist) = link.cast::<IPersistFile>() else {
                return false;
            };
            let lnk_w = wide_nul(lnk.as_os_str());
            if persist
                .Load(PCWSTR(lnk_w.as_ptr()), STGM_READWRITE)
                .is_err()
            {
                return false;
            }
            let mut target_buf = vec![0u16; 1024];
            if link
                .GetPath(&mut target_buf, std::ptr::null_mut(), 0)
                .is_err()
            {
                return false;
            }
            let end = target_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(target_buf.len());
            let target = String::from_utf16_lossy(&target_buf[..end]);
            if !same_exe_name(&target, exe_name) {
                return false;
            }
            let icon_w = wide_nul(exe_path.as_os_str());
            if link
                .SetIconLocation(PCWSTR(icon_w.as_ptr()), icon_index)
                .is_err()
            {
                return false;
            }
            persist.Save(PCWSTR::null(), true).is_ok()
        }
    }

    pub(super) fn update_shortcuts(style: AppIconStyle) -> usize {
        let Ok(exe) = std::env::current_exe() else {
            return 0;
        };
        let Some(exe_name) = exe.file_name().and_then(|n| n.to_str()) else {
            return 0;
        };
        let icon_index = style.shortcut_icon_index();
        let mut updated = 0usize;
        // SAFETY: balanced COM initialization/uninitialization on the calling thread, followed by
        // a shell change broadcast when at least one shortcut was modified.
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let should_uninit = hr.is_ok();
            for lnk in shortcut_candidates() {
                if update_one_shortcut(&lnk, exe_name, &exe, icon_index) {
                    updated += 1;
                }
            }
            if updated > 0 {
                SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
            }
            if should_uninit {
                CoUninitialize();
            }
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::{AppIconStyle, active_style, same_exe_name, set_active_style};

    #[test]
    fn round_trips_all_twelve_styles_and_resource_ids() {
        let expected = [
            (AppIconStyle::ScrollS1, "s1", 1u16, 0i32),
            (AppIconStyle::ScrollS2, "s2", 85u16, -85i32),
            (AppIconStyle::ScrollS3, "s3", 86u16, -86i32),
            (AppIconStyle::ScrollS6, "s6", 87u16, -87i32),
            (AppIconStyle::ScrollV1, "v1", 81u16, -81i32),
            (AppIconStyle::ScrollV2, "v2", 82u16, -82i32),
            (AppIconStyle::ScrollV3, "v3", 83u16, -83i32),
            (AppIconStyle::ScrollV6, "v6", 84u16, -84i32),
            (AppIconStyle::ClassicT1, "t1", 77u16, -77i32),
            (
                AppIconStyle::ClassicT1Inscribed,
                "t1_inscribed",
                78u16,
                -78i32,
            ),
            (AppIconStyle::TileG1, "g1", 79u16, -79i32),
            (
                AppIconStyle::TileG1Inscribed,
                "g1_inscribed",
                80u16,
                -80i32,
            ),
        ];
        assert_eq!(AppIconStyle::ALL.len(), expected.len());
        for (style, id, res_id, shortcut_idx) in expected {
            assert_eq!(style.id(), id);
            assert_eq!(AppIconStyle::from_id(id), Some(style));
            assert_eq!(style.resource_id(), res_id);
            assert_eq!(AppIconStyle::from_resource_id(res_id), style);
            assert_eq!(style.shortcut_icon_index(), shortcut_idx);
        }
        assert_eq!(AppIconStyle::default(), AppIconStyle::ScrollS1);
        assert_eq!(AppIconStyle::from_id("unknown"), None);
        assert_eq!(AppIconStyle::from_id(""), None);
    }

    #[test]
    fn accepts_hyphenated_aliases() {
        assert_eq!(AppIconStyle::from_id("app-t1"), Some(AppIconStyle::ClassicT1));
        assert_eq!(
            AppIconStyle::from_id("classic_stack"),
            Some(AppIconStyle::ClassicT1)
        );
        assert_eq!(
            AppIconStyle::from_id("app-t1-inscribed"),
            Some(AppIconStyle::ClassicT1Inscribed)
        );
        assert_eq!(AppIconStyle::from_id("app-g1"), Some(AppIconStyle::TileG1));
        assert_eq!(
            AppIconStyle::from_id("tile_disc"),
            Some(AppIconStyle::TileG1)
        );
        assert_eq!(
            AppIconStyle::from_id("app-g1-inscribed"),
            Some(AppIconStyle::TileG1Inscribed)
        );
    }

    #[test]
    fn tracks_active_style_atomically() {
        let prev = active_style();
        set_active_style(AppIconStyle::TileG1Inscribed);
        assert_eq!(active_style(), AppIconStyle::TileG1Inscribed);
        set_active_style(prev);
        assert_eq!(active_style(), prev);
    }

    #[test]
    fn shortcut_matcher_only_matches_our_executable() {
        assert!(same_exe_name(
            r"C:\Program Files\Ecclesia PDF\ecclesiapdf.exe",
            "ecclesiapdf.exe"
        ));
        assert!(same_exe_name(
            r"C:\Program Files\EcclesiaPDF\EcclesiaPDF.EXE",
            "ecclesiapdf.exe"
        ));
        assert!(!same_exe_name(
            r"C:\Windows\System32\notepad.exe",
            "ecclesiapdf.exe"
        ));
        assert!(!same_exe_name("", "ecclesiapdf.exe"));
    }
}
