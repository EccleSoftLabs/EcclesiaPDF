//! Document properties dialog opened from `Ctrl+D` or a tab's right-click context menu.
//!
//! Displays comprehensive file details, Page 1 dimensions, PDF version, Fast Web View status,
//! permissions, `/Info` metadata entries (including formatted creation/modification dates), and
//! every font referenced across the PDF's pages and Form XObjects. All inspection runs off the UI
//! thread directly against the already-open MuPDF document so large files never stall the interface.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ecclesia_core::markdown_pdf::is_markdown_path;
use ecclesia_core::shared::registry;
use ecclesia_mupdf::{PageBox, PdfFontInfo};
use nsh_base::theme;
use nsh_core::WheelDelta;
use nsh_core::prelude::*;

use super::{TabId, TabState, Tone, action_button};
use crate::list_dialog::{
    DialogPlacement, card, resizable_anchored_dialog, use_native_dialog_window,
};
use crate::reading::{
    MARKDOWN_EDITOR_FONT_FAMILY, MARKDOWN_MATH_FONT_FAMILY, MARKDOWN_PREVIEW_FONT_FAMILY,
    REFLOW_FONT_FAMILY, REFLOW_MONO_FONT_FAMILY, REFLOW_MONO_FONT_SIZE, REFLOW_USER_CSS_PATH,
    clamp_markdown_font_size, resolve_editor_font_size_pt, resolve_markdown_font_size_pt,
    resolve_math_font_size_pt, resolve_mono_font_size_pt, resolve_reflow_font_size_pt,
};

/// Settings key storing the user's preferred Document Properties display zoom scale (`0.75..=2.0`).
const PROPERTIES_FONT_SCALE: &str = "properties_font_scale";
const MIN_PROPERTIES_SCALE: f32 = 0.75;
const MAX_PROPERTIES_SCALE: f32 = 2.0;
const PROPERTIES_SCALE_STEP: f32 = 0.1;

/// Standard PDF `/Info` keys shown in standard document-properties order (`(pdf_key, locale_key, is_date)`).
const PDF_META_KEYS: [(&str, &str, bool); 8] = [
    ("Title", "tabs.properties.meta.title", false),
    ("Author", "tabs.properties.meta.author", false),
    ("Subject", "tabs.properties.meta.subject", false),
    ("Keywords", "tabs.properties.meta.keywords", false),
    ("Creator", "tabs.properties.meta.creator", false),
    ("Producer", "tabs.properties.meta.producer", false),
    ("CreationDate", "tabs.properties.meta.created", true),
    ("ModDate", "tabs.properties.meta.modified", true),
];

/// Typographic family category used to group fonts under Font Information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum FontCategory {
    Sans,
    Serif,
    Monospace,
    Math,
    Other,
}

impl FontCategory {
    const ALL: [Self; 5] = [
        Self::Sans,
        Self::Serif,
        Self::Monospace,
        Self::Math,
        Self::Other,
    ];

    const fn label_key(self) -> &'static str {
        match self {
            Self::Sans => "tabs.properties.font.group.sans",
            Self::Serif => "tabs.properties.font.group.serif",
            Self::Monospace => "tabs.properties.font.group.monospace",
            Self::Math => "tabs.properties.font.group.math",
            Self::Other => "tabs.properties.font.group.other",
        }
    }
}

/// Classifies a font into Sans, Serif, Monospace, Math, or Other using PDF `/FontDescriptor`
/// `/Flags` (bit 0 = FixedPitch, bit 1 = Serif) and family-name heuristics.
fn classify_font_category(
    name: &str,
    pdf_flags: u32,
    role_hint: Option<FontCategory>,
) -> FontCategory {
    if matches!(
        role_hint,
        Some(FontCategory::Monospace | FontCategory::Math)
    ) {
        return role_hint.unwrap();
    }
    let lower = name.to_ascii_lowercase();
    let compact: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    // Emoji / symbol / icon fonts go into Other.
    if compact.contains("emoji")
        || compact.contains("symbol")
        || compact.contains("dingbat")
        || compact.contains("wingding")
        || compact.contains("webding")
        || compact.contains("zapfding")
    {
        return FontCategory::Other;
    }

    // Dedicated math fonts.
    if compact.contains("math")
        || compact.contains("katex")
        || compact.starts_with("cmmi")
        || compact.starts_with("cmsy")
        || compact.starts_with("cmex")
        || compact.starts_with("msam")
        || compact.starts_with("msbm")
    {
        return FontCategory::Math;
    }

    // Monospace / fixed-pitch fonts (PDF Flags bit 0 = FixedPitch).
    let fixed_pitch = (pdf_flags & 1) != 0;
    if fixed_pitch
        || compact.contains("mono")
        || compact.contains("code")
        || compact.contains("consolas")
        || compact.contains("courier")
        || compact.contains("menlo")
        || compact.contains("monaco")
        || compact.contains("inconsolata")
        || compact.contains("jetbrains")
        || compact.contains("cascadia")
        || compact.contains("maple")
        || compact.contains("iosevka")
        || compact.contains("ioskeley")
        || compact.contains("hack")
        || compact.contains("typewriter")
        || compact.contains("terminal")
        || compact.contains("fixed")
        || compact.starts_with("cmtt")
        || compact.starts_with("lmtt")
        || compact.starts_with("txtt")
    {
        return FontCategory::Monospace;
    }

    // Explicit sans-serif names take precedence over generic serif flag bits.
    if compact.contains("sans")
        || compact.contains("arial")
        || compact.contains("helvetica")
        || compact.contains("inter")
        || compact.contains("segoe")
        || compact.contains("roboto")
        || compact.contains("calibri")
        || compact.contains("verdana")
        || compact.contains("tahoma")
        || compact.contains("trebuchet")
        || compact.contains("candara")
        || compact.contains("corbel")
        || compact.contains("lato")
        || compact.contains("montserrat")
        || compact.contains("poppins")
        || compact.contains("nunito")
        || compact.contains("raleway")
        || compact.contains("rubik")
        || compact.contains("manrope")
        || compact.contains("outfit")
        || compact.contains("geist")
        || compact.contains("sfpro")
        || compact.contains("avenir")
        || compact.contains("futura")
        || compact.contains("optima")
        || compact.contains("myriad")
        || compact.contains("frutiger")
        || compact.contains("gotham")
        || compact.contains("proxima")
        || compact.contains("univers")
        || compact.contains("aptos")
        || compact.contains("ubuntu")
        || compact.contains("cantarell")
        || compact.contains("systemui")
        || compact.starts_with("cmss")
        || compact.starts_with("lmss")
    {
        return FontCategory::Sans;
    }

    // Serif fonts (PDF Flags bit 1 = Serif or known serif families).
    let has_serif_flag = (pdf_flags & 2) != 0;
    if has_serif_flag
        || compact.contains("serif")
        || compact.contains("times")
        || compact.contains("georgia")
        || compact.contains("garamond")
        || compact.contains("palatino")
        || compact.contains("cambria")
        || compact.contains("baskerville")
        || compact.contains("bodoni")
        || compact.contains("caslon")
        || compact.contains("century")
        || compact.contains("charis")
        || compact.contains("charter")
        || compact.contains("computermodern")
        || compact.contains("newcm")
        || compact.contains("libertinus")
        || compact.contains("libertine")
        || compact.contains("literata")
        || compact.contains("lora")
        || compact.contains("merriweather")
        || compact.contains("minion")
        || compact.contains("newsreader")
        || compact.contains("crimson")
        || compact.contains("stix")
        || compact.contains("utopia")
        || compact.contains("didot")
        || compact.contains("flare")
        || compact.contains("arizona")
        || compact.contains("sabon")
        || compact.contains("spectral")
        || compact.contains("vollkorn")
        || compact.contains("roman")
        || compact.starts_with("cmr")
        || compact.starts_with("cmbx")
        || compact.starts_with("cmti")
        || compact.starts_with("lmr")
    {
        return FontCategory::Serif;
    }

    role_hint.unwrap_or(FontCategory::Other)
}

/// Embedding or display status of a font referenced by a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum FontEmbedStatus {
    EmbeddedSubset,
    Embedded,
    NotEmbedded,
    Display,
}

impl FontEmbedStatus {
    const fn label_key(self) -> &'static str {
        match self {
            Self::EmbeddedSubset => "tabs.properties.font.embedded_subset",
            Self::Embedded => "tabs.properties.font.embedded",
            Self::NotEmbedded => "tabs.properties.font.not_embedded",
            Self::Display => "tabs.properties.font.display",
        }
    }
}

/// One deduplicated, display-ready font entry shown in the Font Information section.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FontRow {
    key: String,
    display_name: String,
    font_type: String,
    encoding: String,
    embed: FontEmbedStatus,
    category: FontCategory,
    /// When `true`, `font_type` holds the display role (e.g. Body / Monospace) and `encoding`
    /// holds the font source (e.g. App Settings / Custom CSS / Theme).
    is_display: bool,
}

/// Snapshot of file, PDF metadata, permissions, and fonts shown inside the Properties dialog.
#[derive(Debug, Clone, Default, PartialEq)]
struct DocProperties {
    file_name: String,
    folder: String,
    full_path: String,
    format_label: Option<String>,
    file_size_bytes: Option<u64>,
    reading_direction_key: Option<&'static str>,
    created: Option<String>,
    modified: Option<String>,
    application: Option<String>,
    current_page_one_based: usize,
    page_count: Option<usize>,
    page_size_pt: Option<(f32, f32)>,
    is_pdf: bool,
    pdf_version: Option<String>,
    linearized: bool,
    tagged: bool,
    encryption: Option<String>,
    can_print: bool,
    can_copy: bool,
    can_annotate: bool,
    can_modify: bool,
    metadata: Vec<(&'static str, String)>,
    fonts: Vec<FontRow>,
    loaded: bool,
}

/// Steps the Document Properties display font scale by `steps * PROPERTIES_SCALE_STEP`, clamped to
/// `[MIN_PROPERTIES_SCALE, MAX_PROPERTIES_SCALE]`.
fn step_properties_scale(current: f32, steps: f32) -> f32 {
    let base = if current.is_finite() { current } else { 1.0 };
    let next =
        (base + steps * PROPERTIES_SCALE_STEP).clamp(MIN_PROPERTIES_SCALE, MAX_PROPERTIES_SCALE);
    (next * 100.0).round() / 100.0
}

/// Converts a `Ctrl+Wheel` event into a signed zoom step (`+1.0` zoom in, `-1.0` zoom out, or
/// `None` when `Ctrl`/primary modifier is not held or vertical delta is zero).
fn wheel_zoom_step(event: &WheelEvent) -> Option<f32> {
    if !(event.modifiers.ctrl || event.modifiers.cmd) {
        return None;
    }
    let dy = match event.delta {
        WheelDelta::Lines(pt) => pt.y,
        WheelDelta::Points(pt) => pt.y.0,
    };
    if !dy.is_finite() || dy == 0.0 {
        return None;
    }
    Some(if dy < 0.0 { 1.0 } else { -1.0 })
}

/// Human-readable format name for non-PDF documents.
fn format_label_for_path(path: &Path) -> Option<String> {
    if is_markdown_path(path) {
        return Some("Markdown".to_owned());
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let label = match ext.as_str() {
        "epub" => "EPUB",
        "mobi" | "prc" => "MOBI",
        "azw" | "azw3" => "Kindle (AZW)",
        "fb2" => "FictionBook (FB2)",
        "html" | "htm" | "xhtml" => "HTML",
        "txt" | "text" => "Plain Text",
        "xps" | "oxps" => "XPS",
        "cbz" => "Comic Book Archive (CBZ)",
        "cbr" => "Comic Book Archive (CBR)",
        "svg" => "SVG",
        "png" => "PNG Image",
        "jpg" | "jpeg" => "JPEG Image",
        "webp" => "WebP Image",
        "tif" | "tiff" => "TIFF Image",
        _ => return None,
    };
    Some(label.to_owned())
}

/// Whether `path` uses the reflowable text layout engine (EPUB, MOBI, FB2, HTML, TXT, etc.).
fn is_reflowable_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "epub"
            | "mobi"
            | "prc"
            | "azw"
            | "azw3"
            | "fb2"
            | "html"
            | "htm"
            | "xhtml"
            | "txt"
            | "text"
    )
}

fn format_pt(pt: f32) -> String {
    if (pt - pt.round()).abs() < 0.05 {
        format!("{} pt", pt.round() as u32)
    } else {
        format!("{pt:.1} pt")
    }
}

/// Active display font configuration snapshot used to build the Fonts list for non-PDF documents
/// (Markdown, EPUB/MOBI/HTML/FB2/TXT, and fallback document renderers).
#[derive(Debug, Clone, Default)]
struct DisplayFontConfig {
    body_size_pt: f32,
    mono_size_pt: f32,
    mono_size_explicit: bool,
    md_body_size_pt: Option<f32>,
    md_mono_size_pt: Option<f32>,
    md_math_size_pt: Option<f32>,
    md_editor_size_pt: Option<f32>,
    reflow_body: Option<String>,
    reflow_mono: Option<String>,
    md_preview: Option<String>,
    md_editor: Option<String>,
    md_math: Option<String>,
    css_body: Option<String>,
    css_mono: Option<String>,
    css_body_px: Option<f32>,
    theme_sans: Option<String>,
    theme_mono: Option<String>,
}

fn read_user_css_file(path: &str) -> Option<(Option<String>, Option<String>, Option<f32>)> {
    const MAX_CSS_BYTES: usize = 1024 * 1024;
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > MAX_CSS_BYTES {
        return None;
    }
    let css = String::from_utf8(bytes).ok()?;
    let parsed = crate::markdown_view::parse_markdown_user_css(&css);
    Some((
        parsed.body_font.as_deref().map(str::to_owned),
        parsed.mono_font.as_deref().map(str::to_owned),
        parsed.body_size_px,
    ))
}

fn read_display_font_config(
    live: Option<crate::settings::Live>,
    css_fonts: (Option<String>, Option<String>, Option<f32>),
) -> DisplayFontConfig {
    let theme_now = theme();
    let theme_sans = theme_now.font_sans.as_deref().map(str::to_owned);
    let theme_mono = theme_now.font_mono.as_deref().map(str::to_owned);
    let default_pt = clamp_markdown_font_size(None);
    let default_mono_pt = default_pt * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE;
    let Some(live) = live else {
        return DisplayFontConfig {
            body_size_pt: default_pt,
            mono_size_pt: default_mono_pt,
            mono_size_explicit: false,
            theme_sans,
            theme_mono,
            ..DisplayFontConfig::default()
        };
    };
    live.read(|s| {
        let clean = |key: &str| {
            s.text(key)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let body_size_pt = resolve_reflow_font_size_pt(s);
        let mono_size_explicit = s.number(REFLOW_MONO_FONT_SIZE).is_some_and(f64::is_finite);
        let mono_size_pt = resolve_mono_font_size_pt(s, body_size_pt);
        let md_body_size_pt = resolve_markdown_font_size_pt(s);
        let md_mono_size_pt = resolve_mono_font_size_pt(s, md_body_size_pt);
        let md_math_size_pt = resolve_math_font_size_pt(s);
        let md_editor_size_pt = resolve_editor_font_size_pt(s);
        let (css_body, css_mono, css_body_px) = css_fonts;
        DisplayFontConfig {
            body_size_pt,
            mono_size_pt,
            mono_size_explicit,
            md_body_size_pt: Some(md_body_size_pt),
            md_mono_size_pt: Some(md_mono_size_pt),
            md_math_size_pt: Some(md_math_size_pt),
            md_editor_size_pt: Some(md_editor_size_pt),
            reflow_body: clean(REFLOW_FONT_FAMILY),
            reflow_mono: clean(REFLOW_MONO_FONT_FAMILY),
            md_preview: clean(MARKDOWN_PREVIEW_FONT_FAMILY),
            md_editor: clean(MARKDOWN_EDITOR_FONT_FAMILY),
            md_math: clean(MARKDOWN_MATH_FONT_FAMILY),
            css_body,
            css_mono,
            css_body_px,
            theme_sans,
            theme_mono,
        }
    })
}

/// Builds the active display [`FontRow`] list for any non-PDF document (Markdown, EPUB/MOBI/HTML,
/// or fallback viewer) so `Ctrl+D` always shows the fonts used in the display regardless of type.
fn build_display_font_rows(
    path: &Path,
    cfg: &DisplayFontConfig,
    tr: impl Fn(&'static str) -> String,
) -> Vec<FontRow> {
    let mut rows = Vec::new();
    let push_row = |rows: &mut Vec<FontRow>,
                    key: &str,
                    name: String,
                    role: String,
                    source: String,
                    role_hint: Option<FontCategory>| {
        let category = classify_font_category(&name, 0, role_hint);
        rows.push(FontRow {
            key: key.to_owned(),
            display_name: name,
            font_type: role,
            encoding: source,
            embed: FontEmbedStatus::Display,
            category,
            is_display: true,
        });
    };

    if is_markdown_path(path) {
        let md_body_pt = cfg.md_body_size_pt.unwrap_or(cfg.body_size_pt);
        let md_mono_pt = cfg.md_mono_size_pt.unwrap_or(cfg.mono_size_pt);
        let md_editor_pt = cfg.md_editor_size_pt.unwrap_or(md_mono_pt);
        let md_math_pt = cfg.md_math_size_pt.unwrap_or(md_body_pt);
        let body_size = cfg.css_body_px.map_or_else(
            || format_pt(md_body_pt),
            |px_val| format!("{:.0} px", px_val.round()),
        );
        let (body_name, body_src) = if let Some(fam) = &cfg.css_body {
            (fam.clone(), tr("tabs.properties.font.source_css"))
        } else if let Some(fam) = cfg.md_preview.as_ref().or(cfg.reflow_body.as_ref()) {
            (fam.clone(), tr("tabs.properties.font.source_settings"))
        } else if let Some(fam) = &cfg.theme_sans {
            (fam.clone(), tr("tabs.properties.font.source_theme"))
        } else {
            (
                tr("tabs.properties.font.default_sans"),
                tr("tabs.properties.font.source_theme"),
            )
        };
        push_row(
            &mut rows,
            "display|md-body",
            body_name,
            format!("{} ({body_size})", tr("tabs.properties.font.role_body")),
            body_src,
            Some(FontCategory::Sans),
        );

        let mono_size = if !cfg.mono_size_explicit
            && let Some(px_val) = cfg.css_body_px
        {
            format!(
                "{:.0} px",
                (px_val * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE).round()
            )
        } else {
            format_pt(md_mono_pt)
        };
        let (mono_name, mono_src) = if let Some(fam) = &cfg.css_mono {
            (fam.clone(), tr("tabs.properties.font.source_css"))
        } else if let Some(fam) = &cfg.reflow_mono {
            (fam.clone(), tr("tabs.properties.font.source_settings"))
        } else if let Some(fam) = &cfg.theme_mono {
            (fam.clone(), tr("tabs.properties.font.source_theme"))
        } else {
            (
                tr("tabs.properties.font.default_mono"),
                tr("tabs.properties.font.source_theme"),
            )
        };
        push_row(
            &mut rows,
            "display|md-mono",
            mono_name.clone(),
            format!("{} ({mono_size})", tr("tabs.properties.font.role_mono")),
            mono_src,
            Some(FontCategory::Monospace),
        );

        let editor_size = format_pt(md_editor_pt);
        if let Some(editor_fam) = &cfg.md_editor
            && !editor_fam.eq_ignore_ascii_case(&mono_name)
        {
            push_row(
                &mut rows,
                "display|md-editor",
                editor_fam.clone(),
                format!("{} ({editor_size})", tr("tabs.properties.font.role_editor")),
                tr("tabs.properties.font.source_settings"),
                Some(FontCategory::Monospace),
            );
        }

        let (math_name, math_src) = if let Some(fam) = &cfg.md_math {
            (fam.clone(), tr("tabs.properties.font.source_settings"))
        } else {
            (
                tr("tabs.properties.font.default_math"),
                tr("tabs.properties.font.source_document"),
            )
        };
        push_row(
            &mut rows,
            "display|md-math",
            math_name,
            format!(
                "{} ({})",
                tr("tabs.properties.font.role_math"),
                format_pt(md_math_pt)
            ),
            math_src,
            Some(FontCategory::Math),
        );
        return rows;
    }

    if is_reflowable_path(path) {
        let body_size = format_pt(cfg.body_size_pt);
        let (body_name, body_src) = if let Some(fam) = &cfg.css_body {
            (fam.clone(), tr("tabs.properties.font.source_css"))
        } else if let Some(fam) = &cfg.reflow_body {
            (fam.clone(), tr("tabs.properties.font.source_settings"))
        } else {
            (
                tr("tabs.properties.font.default_serif"),
                tr("tabs.properties.font.source_document"),
            )
        };
        push_row(
            &mut rows,
            "display|reflow-body",
            body_name,
            format!("{} ({body_size})", tr("tabs.properties.font.role_body")),
            body_src,
            Some(FontCategory::Serif),
        );

        let mono_size = if !cfg.mono_size_explicit
            && let Some(px_val) = cfg.css_body_px
        {
            format!(
                "{:.0} px",
                (px_val * ecclesia_core::markdown_pdf::DEFAULT_MONO_FONT_SCALE).round()
            )
        } else {
            format_pt(cfg.mono_size_pt)
        };
        let (mono_name, mono_src) = if let Some(fam) = &cfg.css_mono {
            (fam.clone(), tr("tabs.properties.font.source_css"))
        } else if let Some(fam) = &cfg.reflow_mono {
            (fam.clone(), tr("tabs.properties.font.source_settings"))
        } else {
            (
                tr("tabs.properties.font.default_mono"),
                tr("tabs.properties.font.source_document"),
            )
        };
        push_row(
            &mut rows,
            "display|reflow-mono",
            mono_name,
            format!("{} ({mono_size})", tr("tabs.properties.font.role_mono")),
            mono_src,
            Some(FontCategory::Monospace),
        );
        return rows;
    }

    let (fallback_name, fallback_src) = if let Some(fam) = &cfg.theme_sans {
        (fam.clone(), tr("tabs.properties.font.source_theme"))
    } else {
        (
            tr("tabs.properties.font.default_sans"),
            tr("tabs.properties.font.source_theme"),
        )
    };
    push_row(
        &mut rows,
        "display|fallback",
        fallback_name,
        tr("tabs.properties.font.role_fallback"),
        fallback_src,
        Some(FontCategory::Sans),
    );
    rows
}

/// Resizable Document Properties dialog for [`TabState::properties_tab`].
pub(crate) fn properties_dialog(state: TabState) -> impl IntoElement {
    let close = move || state.close_properties();
    let id = untracked(|| state.properties_tab());
    let live = use_context::<crate::shell::CanvasTools>().map(|t| t.live);
    effect(move || {
        if id.is_none_or(|id| state.tab_info(id).is_none()) {
            close();
        }
    });
    resizable_anchored_dialog(
        t!("tabs.properties.title"),
        size(px(620.0), px(580.0)),
        size(px(480.0), px(340.0)),
        size(px(1400.0), px(1100.0)),
        None,
        DialogPlacement::Centered { top: px(72.0) },
        close,
        move || match id {
            Some(id) => card(dialog_body(state, id, live, close)),
            None => view(),
        },
    )
}

fn dialog_body(
    state: TabState,
    id: TabId,
    live: Option<crate::settings::Live>,
    close: impl Fn() + Copy + 'static,
) -> View {
    let initial_tab = untracked(|| state.tab_info(id));
    let known_pages = untracked(|| state.page_count_for(id));
    let current_page_idx = initial_tab.as_ref().map_or(0, |tab| tab.page);
    let tab_path = initial_tab.as_ref().map(|tab| tab.path.clone());
    let initial = initial_tab
        .as_ref()
        .map(|tab| base_properties(&tab.path, known_pages, current_page_idx))
        .unwrap_or_default();
    let props = signal(initial);

    if let Some(path) = tab_path.clone() {
        spawn(async move {
            let loaded =
                blocking(move || load_properties(&path, known_pages, current_page_idx)).await;
            if let Ok(info) = loaded {
                props.set(info);
            }
        });
    }

    let initial_scale = live
        .and_then(|l| untracked(|| l.read(|s| s.number(PROPERTIES_FONT_SCALE))))
        .filter(|n| n.is_finite())
        .map_or(1.0_f32, |n| {
            (n as f32).clamp(MIN_PROPERTIES_SCALE, MAX_PROPERTIES_SCALE)
        });
    let font_scale = signal(initial_scale);

    let set_scale = move |next: f32| {
        let clamped = next.clamp(MIN_PROPERTIES_SCALE, MAX_PROPERTIES_SCALE);
        font_scale.set(clamped);
        if let Some(live) = live {
            live.change(|s| {
                let is_default = (clamped - 1.0).abs() < 0.005;
                s.set_number(
                    PROPERTIES_FONT_SCALE,
                    (!is_default).then_some(f64::from(clamped)),
                );
            });
        }
    };
    let zoom_by = move |steps: f32| {
        let cur = untracked(|| font_scale.get());
        set_scale(step_properties_scale(cur, steps));
    };
    let reset_zoom = move || set_scale(1.0);

    let always = KeyOptions {
        when: nsh_core::keymap::When::Always,
        ..KeyOptions::default()
    };
    on_key_with("mod+=", always, move |_| zoom_by(1.0));
    on_key_with("mod+plus", always, move |_| zoom_by(1.0));
    on_key_with("mod+shift+=", always, move |_| zoom_by(1.0));
    on_key_with("mod+-", always, move |_| zoom_by(-1.0));
    on_key_with("mod+0", always, move |_| reset_zoom());

    // Memoize the custom CSS path so zooming Properties never re-reads the CSS file from disk.
    let css_path = computed(move || {
        live.and_then(|l| {
            l.read(|s| {
                s.text(REFLOW_USER_CSS_PATH)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
        })
    });
    let css_fonts = computed(move || {
        css_path
            .get()
            .and_then(|p| read_user_css_file(&p))
            .unwrap_or((None, None, None))
    });

    // Live effective fonts list: embedded PDF fonts when present, otherwise active display fonts
    // for non-PDF formats (Markdown, EPUB/MOBI/HTML/TXT, etc.) once loaded.
    let effective_fonts = computed(move || {
        let (is_pdf, loaded, pdf_fonts) = props.with(|p| (p.is_pdf, p.loaded, p.fonts.clone()));
        if !pdf_fonts.is_empty() {
            return pdf_fonts;
        }
        if is_pdf || !loaded {
            return Vec::new();
        }
        let Some(ref path) = tab_path else {
            return Vec::new();
        };
        let cfg = read_display_font_config(live, css_fonts.get());
        build_display_font_rows(path, &cfg, |key| t!(key))
    });

    let missing = move || state.tab_info(id).is_some_and(|tab| tab.missing);
    let scale = move || font_scale.get();

    // Group fonts into Sans, Serif, Monospace, Math, and Other (only non-empty categories shown).
    let font_groups = computed(move || {
        let fonts = effective_fonts.get();
        group_fonts_by_category(&fonts)
    });

    // Compute tight left-column width from the actual visible labels so every colon aligns cleanly
    // with no excess empty space on the left.
    let label_col_w = computed(move || {
        let mut labels = vec![
            t!("tabs.properties.file_name"),
            t!("tabs.properties.folder"),
            t!("tabs.properties.full_path"),
            t!("tabs.properties.file_size"),
        ];
        props.with(|p| {
            if p.format_label.is_some() {
                labels.push(t!("tabs.properties.format"));
            }
            if p.reading_direction_key.is_some() {
                labels.push(t!("tabs.properties.reading_direction"));
            }
            if p.created.is_some() {
                labels.push(t!("tabs.properties.meta.created"));
            }
            if p.modified.is_some() {
                labels.push(t!("tabs.properties.meta.modified"));
            }
            if p.application.is_some() {
                labels.push(t!("tabs.properties.meta.creator"));
            }
            if p.pdf_version.is_some() {
                labels.push(t!("tabs.properties.pdf_version"));
            }
            if p.is_pdf {
                labels.push(t!("tabs.properties.fast_web_view"));
                labels.push(t!("tabs.properties.pdf_optimizations"));
                labels.push(t!("tabs.properties.encryption"));
                labels.push(t!("tabs.properties.permissions"));
            }
            if p.page_count.is_some() || !p.loaded {
                labels.push(t!("tabs.properties.pages"));
            }
            if p.page_size_pt.is_some() {
                labels.push(t!(
                    "tabs.properties.current_page_size",
                    page = p.current_page_one_based.max(1).to_string()
                ));
            }
            for (key, _) in &p.metadata {
                labels.push(t!(*key));
            }
        });
        font_groups.with(|groups| {
            for (cat, _) in groups {
                labels.push(t!(cat.label_key()));
            }
        });
        estimate_label_col_width(&labels)
    });
    let col_w = move || label_col_w.get();

    let details = crate::scroll_bar::popup_scroll(
        view()
            .px_4()
            .py_3()
            .gap(move || px(5.0 * scale()))
            .child(section_heading(
                move || t!("tabs.properties.section.file"),
                scale,
            ))
            .child(prop_row_key(
                "tabs.properties.file_name",
                move || props.with(|p| p.file_name.clone()),
                col_w,
                scale,
            ))
            .child(prop_row_key(
                "tabs.properties.folder",
                move || props.with(|p| p.folder.clone()),
                col_w,
                scale,
            ))
            .child(prop_row_key(
                "tabs.properties.full_path",
                move || props.with(|p| p.full_path.clone()),
                col_w,
                scale,
            ))
            .child(prop_row_key(
                "tabs.properties.file_size",
                move || {
                    props.with(|p| {
                        p.file_size_bytes
                            .map(|bytes| format_file_size(bytes, &t!("tabs.properties.bytes")))
                            .unwrap_or_else(|| t!("tabs.properties.unavailable"))
                    })
                },
                col_w,
                scale,
            ))
            .child(when(
                move || props.with(|p| p.format_label.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.format",
                        move || props.with(|p| p.format_label.clone().unwrap_or_default()),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.reading_direction_key.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.reading_direction",
                        move || {
                            props.with(|p| {
                                p.reading_direction_key.map(|k| t!(k)).unwrap_or_default()
                            })
                        },
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.created.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.meta.created",
                        move || props.with(|p| p.created.clone().unwrap_or_default()),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.modified.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.meta.modified",
                        move || props.with(|p| p.modified.clone().unwrap_or_default()),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.application.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.meta.creator",
                        move || props.with(|p| p.application.clone().unwrap_or_default()),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.pdf_version.is_some()),
                move || {
                    prop_row_key(
                        "tabs.properties.pdf_version",
                        move || props.with(|p| p.pdf_version.clone().unwrap_or_default()),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.is_pdf),
                move || {
                    prop_row_key(
                        "tabs.properties.fast_web_view",
                        move || {
                            if props.with(|p| p.linearized) {
                                t!("tabs.properties.yes")
                            } else {
                                t!("tabs.properties.no")
                            }
                        },
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.is_pdf),
                move || {
                    prop_row_key(
                        "tabs.properties.pdf_optimizations",
                        move || props.with(format_pdf_optimizations),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.page_count.is_some() || !p.loaded),
                move || {
                    prop_row_key(
                        "tabs.properties.pages",
                        move || {
                            props.with(|p| {
                                p.page_count.map(|n| n.to_string()).unwrap_or_else(|| {
                                    if p.loaded {
                                        t!("tabs.properties.unavailable")
                                    } else {
                                        t!("tabs.properties.loading")
                                    }
                                })
                            })
                        },
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.page_size_pt.is_some()),
                move || {
                    prop_row_dyn(
                        move || {
                            let page = props.with(|p| p.current_page_one_based.max(1));
                            t!("tabs.properties.current_page_size", page = page.to_string())
                        },
                        move || {
                            props.with(|p| {
                                p.page_size_pt
                                    .map(|(w, h)| format_page_size(w, h))
                                    .unwrap_or_default()
                            })
                        },
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.is_pdf),
                move || {
                    prop_row_key(
                        "tabs.properties.encryption",
                        move || {
                            props.with(|p| {
                                p.encryption
                                    .as_deref()
                                    .filter(|e| !e.eq_ignore_ascii_case("none"))
                                    .map_or_else(
                                        || t!("tabs.properties.encryption.none"),
                                        str::to_owned,
                                    )
                            })
                        },
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| p.is_pdf),
                move || {
                    prop_row_key(
                        "tabs.properties.permissions",
                        move || props.with(format_permissions),
                        col_w,
                        scale,
                    )
                },
            ))
            .child(when(
                move || props.with(|p| !p.metadata.is_empty()),
                move || {
                    view()
                        .mt_1()
                        .pt(move || px(8.0 * scale()))
                        .gap(move || px(5.0 * scale()))
                        .border_t_1()
                        .border_t_color(move || theme().border)
                        .child(section_heading(
                            move || t!("tabs.properties.metadata"),
                            scale,
                        ))
                        .child(each(
                            move || props.with(|p| p.metadata.clone()),
                            |(key, _): &(&'static str, String)| *key,
                            move |entry, _| {
                                let label_key = entry.with_untracked(|(key, _)| *key);
                                prop_row_key(
                                    label_key,
                                    move || entry.with(|(_, value)| value.clone()),
                                    col_w,
                                    scale,
                                )
                            },
                        ))
                },
            ))
            .child(when(
                move || font_groups.with(|groups| !groups.is_empty()),
                move || {
                    view()
                        .mt_1()
                        .pt(move || px(8.0 * scale()))
                        .gap(move || px(5.0 * scale()))
                        .border_t_1()
                        .border_t_color(move || theme().border)
                        .child(section_heading(
                            move || {
                                let count = effective_fonts.with(Vec::len);
                                t!("tabs.properties.fonts_count", count = count.to_string())
                            },
                            scale,
                        ))
                        .child(each(
                            move || font_groups.get(),
                            |(cat, _): &(FontCategory, Vec<FontRow>)| *cat as u8,
                            move |entry, _| font_group_row_view(entry, col_w, scale),
                        ))
                },
            )),
    );

    let details = if use_native_dialog_window() {
        details.flex_1().min_h(px(0.0))
    } else {
        details.max_h(px(480.0))
    };

    let footer = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .px_4()
        .py_2p5()
        .border_t_1()
        .border_t_color(move || theme().border)
        .child(action_button(
            "tabs.properties.copy_info",
            Tone::Plain,
            move || {
                let fonts = untracked(|| effective_fonts.get());
                let summary = props.with(|p| format_copy_info(p, &fonts));
                drop(set_clipboard_text(summary));
            },
        ))
        .child(action_button(
            "tabs.menu.copy_path",
            Tone::Plain,
            move || {
                state.copy_file_path(id);
            },
        ))
        .child(when(
            move || !missing(),
            move || {
                action_button("tabs.menu.show_in_folder", Tone::Plain, move || {
                    state.show_in_folder(id);
                })
            },
        ))
        .child(view().flex_1())
        .child(when(
            move || (scale() - 1.0).abs() >= 0.005,
            move || {
                nsh_base::button()
                    .on_press(reset_zoom)
                    .px_2()
                    .h(px(26.0))
                    .rounded(px(5.0))
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(move || theme().accent))
                    .child(
                        text(move || format!("{}%", (scale() * 100.0).round() as u32))
                            .text_size(px(12.0))
                            .tabular_nums()
                            .text_color(move || theme().muted_foreground),
                    )
            },
        ))
        .child(crate::shell::primary_button("tabs.properties.close", close));

    let mut root = view().flex_col().on_wheel(move |ev: &WheelEvent| {
        if let Some(step) = wheel_zoom_step(ev) {
            zoom_by(step);
        }
    });
    if use_native_dialog_window() {
        root = root.flex_1().size_full().min_w(px(0.0)).min_h(px(0.0));
    } else {
        root = root.w(px(620.0));
    }
    #[cfg(windows)]
    {
        if use_native_dialog_window() {
            root = root.child(
                native("ecclesia.window-bridge")
                    .w(px(0.0))
                    .h(px(0.0))
                    .prop("pageKeysActive", || nsh_core::JsonValue::Bool(false))
                    .on_native_event(move |event: &NativeEvent| {
                        if &*event.name == "osShortcut"
                            && let Some(action) = event
                                .data
                                .get("action")
                                .and_then(nsh_core::JsonValue::as_str)
                        {
                            match action {
                                "zoomIn" => zoom_by(1.0),
                                "zoomOut" => zoom_by(-1.0),
                                _ => {}
                            }
                        }
                    }),
            );
        }
    }
    root.child(details).child(footer)
}

fn estimate_label_col_width(labels: &[String]) -> f32 {
    let max_chars = labels.iter().map(|s| s.chars().count()).max().unwrap_or(8);
    // Include trailing ":" plus ~6.9 px/char at 13.5 px UI font size so the longest label sits
    // cleanly near the left padding without excess empty space.
    ((max_chars as f32 + 1.0) * 6.9 + 6.0).clamp(72.0, 184.0)
}

fn group_fonts_by_category(fonts: &[FontRow]) -> Vec<(FontCategory, Vec<FontRow>)> {
    let mut groups = Vec::new();
    for category in FontCategory::ALL {
        let items: Vec<FontRow> = fonts
            .iter()
            .filter(|f| f.category == category)
            .cloned()
            .collect();
        if !items.is_empty() {
            groups.push((category, items));
        }
    }
    groups
}

fn format_font_inline(font: &FontRow) -> String {
    let mut parts = Vec::new();
    if font.is_display {
        if !font.font_type.is_empty() {
            parts.push(font.font_type.clone());
        }
        if !font.encoding.is_empty() {
            parts.push(font.encoding.clone());
        }
    } else {
        if !font.font_type.is_empty() {
            parts.push(font.font_type.clone());
        }
        if !font.encoding.is_empty() {
            parts.push(font.encoding.clone());
        }
        parts.push(t!(font.embed.label_key()));
    }
    if parts.is_empty() {
        font.display_name.clone()
    } else {
        format!("{} ({})", font.display_name, parts.join(", "))
    }
}

fn section_heading(
    title: impl Fn() -> String + 'static,
    scale: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    text(title)
        .text_left()
        .text_size(move || px(13.5 * scale()))
        .line_height(move || px(18.5 * scale()))
        .font_weight(FontWeight::BOLD)
        .text_color(move || theme().foreground)
}

fn prop_row_key(
    label_key: &'static str,
    value: impl Fn() -> String + 'static,
    col_w: impl Fn() -> f32 + Copy + 'static,
    scale: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    prop_row_dyn(move || t!(label_key), value, col_w, scale)
}

fn prop_row_dyn(
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
    col_w: impl Fn() -> f32 + Copy + 'static,
    scale: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_start()
        .gap(move || px(10.0 * scale()))
        .child(
            text(move || format!("{}:", label()))
                .w(move || Length::from(px(col_w() * scale())))
                .flex_shrink(0.0)
                .text_right()
                .text_size(move || px(13.5 * scale()))
                .line_height(move || px(19.0 * scale()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
        .child(
            text(value)
                .flex_1()
                .min_w(px(0.0))
                .text_left()
                .text_size(move || px(14.0 * scale()))
                .line_height(move || px(19.0 * scale()))
                .text_color(move || theme().foreground),
        )
}

fn font_group_row_view(
    entry: ReadSignal<(FontCategory, Vec<FontRow>)>,
    col_w: impl Fn() -> f32 + Copy + 'static,
    scale: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    let label_key = entry.with_untracked(|(cat, _)| cat.label_key());
    view()
        .flex_row()
        .items_start()
        .gap(move || px(10.0 * scale()))
        .child(
            text(move || format!("{}:", t!(label_key)))
                .w(move || Length::from(px(col_w() * scale())))
                .flex_shrink(0.0)
                .text_right()
                .text_size(move || px(13.5 * scale()))
                .line_height(move || px(19.0 * scale()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(move || px(3.0 * scale()))
                .child(each(
                    move || entry.with(|(_, items)| items.clone()),
                    |font: &FontRow| font.key.clone(),
                    move |font_sig, _| {
                        text(move || font_sig.with(format_font_inline))
                            .text_left()
                            .text_size(move || px(14.0 * scale()))
                            .line_height(move || px(19.0 * scale()))
                            .text_color(move || theme().foreground)
                    },
                )),
        )
}

/// Formats a filesystem `SystemTime` as `YYYY-MM-DD HH:MM:SS UTC` using Howard Hinnant's civil
/// calendar conversion.
fn format_system_time(st: SystemTime) -> Option<String> {
    let secs = st.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC"
    ))
}

fn base_properties(
    path: &Path,
    known_pages: Option<usize>,
    current_page_idx: usize,
) -> DocProperties {
    let file_name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let folder = path
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let fs_meta = std::fs::metadata(path).ok();
    let file_size_bytes = fs_meta.as_ref().map(|meta| meta.len());
    let created = fs_meta
        .as_ref()
        .and_then(|meta| meta.created().ok())
        .and_then(format_system_time);
    let modified = fs_meta
        .as_ref()
        .and_then(|meta| meta.modified().ok())
        .and_then(format_system_time);
    let is_md = is_markdown_path(path);
    DocProperties {
        file_name,
        folder,
        full_path: path.display().to_string(),
        format_label: format_label_for_path(path),
        file_size_bytes,
        reading_direction_key: is_md.then_some("tabs.properties.dir.ltr"),
        created,
        modified,
        current_page_one_based: current_page_idx.saturating_add(1),
        page_count: if is_md { None } else { known_pages },
        loaded: is_md,
        ..DocProperties::default()
    }
}

fn load_properties(
    path: &Path,
    known_pages: Option<usize>,
    current_page_idx: usize,
) -> DocProperties {
    let mut info = base_properties(path, known_pages, current_page_idx);
    if is_markdown_path(path) {
        // Native Markdown tabs render directly in `markdown_view` (never through MuPDF's PDF
        // export pipeline), so avoid inspecting any temporary export PDF or showing PDF-only
        // metadata/fonts. Live display fonts are resolved reactively in `dialog_body`.
        info.loaded = true;
        return info;
    }
    let resolved = crate::expdf::resolve_open_path(path);
    if let Ok(doc) = registry().open(&resolved)
        && let Ok(mupdf) = doc.mupdf()
    {
        let guard = mupdf.lock().expect("document lock poisoned");
        if info.page_count.is_none() {
            info.page_count = guard.page_count().ok();
        }
        let rtl = guard.reads_right_to_left().unwrap_or(false);
        let page_for_box = info
            .page_count
            .filter(|&n| n > 0)
            .map_or(0, |n| current_page_idx.min(n - 1));
        info.current_page_one_based = page_for_box + 1;

        if let Ok(Some(pdf)) = guard.pdf_document_properties() {
            info.is_pdf = true;
            info.pdf_version = pdf.pdf_version;
            info.linearized = pdf.linearized;
            info.tagged = pdf.tagged;
            info.encryption = pdf.encryption;
            info.reading_direction_key = Some(match pdf.direction.as_deref() {
                Some("R2L") => "tabs.properties.dir.rtl_doc",
                Some("L2R") => "tabs.properties.dir.ltr_doc",
                _ if rtl => "tabs.properties.dir.rtl_doc",
                _ => "tabs.properties.dir.ltr_doc",
            });
            info.page_size_pt = guard
                .page_box(page_for_box, PageBox::Crop)
                .ok()
                .and_then(|rect| {
                    let w = rect.x1 - rect.x0;
                    let h = rect.y1 - rect.y0;
                    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
                })
                .or(pdf.page_size_pt);
            info.can_print = pdf.can_print;
            info.can_copy = pdf.can_copy;
            info.can_annotate = pdf.can_annotate;
            info.can_modify = pdf.can_modify;

            let all_meta = select_metadata(&pdf.info);
            let mut remaining_meta = Vec::new();
            let mut creator = None;
            let mut producer = None;
            for (label_key, val) in all_meta {
                match label_key {
                    "tabs.properties.meta.created" => info.created = Some(val),
                    "tabs.properties.meta.modified" => info.modified = Some(val),
                    "tabs.properties.meta.creator" => creator = Some(val),
                    "tabs.properties.meta.producer" => producer = Some(val),
                    other => remaining_meta.push((other, val)),
                }
            }
            if let Some(app) = creator {
                info.application = Some(app.clone());
                if let Some(prod) = producer
                    && !prod.eq_ignore_ascii_case(&app)
                {
                    remaining_meta.push(("tabs.properties.meta.producer", prod));
                }
            } else if let Some(prod) = producer {
                info.application = Some(prod);
            }
            info.metadata = remaining_meta;
            info.fonts = build_font_rows(&pdf.fonts);
        } else {
            info.reading_direction_key = Some(if rtl {
                "tabs.properties.dir.rtl_doc"
            } else {
                "tabs.properties.dir.ltr_doc"
            });
            if info.page_count.is_some_and(|n| n > 0)
                && let Ok(rect) = guard.page_box(page_for_box, PageBox::Crop)
            {
                let w = rect.x1 - rect.x0;
                let h = rect.y1 - rect.y0;
                if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
                    info.page_size_pt = Some((w, h));
                }
            }
        }
    }
    info.loaded = true;
    info
}

fn format_with_commas(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_file_size(bytes: u64, bytes_unit: &str) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    let exact = format_with_commas(bytes);
    if bytes >= GB {
        format!("{:.2} GB ({exact} {bytes_unit})", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB ({exact} {bytes_unit})", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB ({exact} {bytes_unit})", bytes as f64 / KB as f64)
    } else {
        format!("{exact} {bytes_unit}")
    }
}

fn format_trim_dec(val: f32, max_places: usize) -> String {
    let raw = format!("{val:.*}", max_places);
    if raw.contains('.') {
        let trimmed = raw.trim_end_matches('0');
        if let Some(int_part) = trimmed.strip_suffix('.') {
            format!("{int_part}.0")
        } else {
            trimmed.to_owned()
        }
    } else {
        raw
    }
}

fn format_trim_pt(val: f32) -> String {
    if (val - val.round()).abs() < 0.05 {
        format!("{}", val.round() as u32)
    } else {
        format!("{val:.1}")
    }
}

fn standard_paper_name(w_pt: f32, h_pt: f32) -> Option<&'static str> {
    const TOLERANCE_PT: f32 = 3.0;
    const PAPERS: [(&str, f32, f32); 11] = [
        ("Letter", 612.0, 792.0),
        ("Legal", 612.0, 1008.0),
        ("Tabloid", 792.0, 1224.0),
        ("Executive", 522.0, 756.0),
        ("Statement", 396.0, 612.0),
        ("A3", 841.89, 1190.55),
        ("A4", 595.28, 841.89),
        ("A5", 419.53, 595.28),
        ("A6", 297.64, 419.53),
        ("B4", 708.66, 1000.63),
        ("B5", 498.90, 708.66),
    ];
    let (short, long) = if w_pt <= h_pt {
        (w_pt, h_pt)
    } else {
        (h_pt, w_pt)
    };
    PAPERS.iter().find_map(|&(name, pw, ph)| {
        if (short - pw).abs() <= TOLERANCE_PT && (long - ph).abs() <= TOLERANCE_PT {
            Some(name)
        } else {
            None
        }
    })
}

fn format_page_size(w_pt: f32, h_pt: f32) -> String {
    let w_in = w_pt / 72.0;
    let h_in = h_pt / 72.0;
    let w_cm = w_in * 2.54;
    let h_cm = h_in * 2.54;
    let w_mm = w_in * 25.4;
    let h_mm = h_in * 25.4;
    let base = format!(
        "{}x{} in, {:.2}x{:.2} cm, {:.1}x{:.1} mm, {}x{} pt",
        format_trim_dec(w_in, 2),
        format_trim_dec(h_in, 2),
        w_cm,
        h_cm,
        w_mm,
        h_mm,
        format_trim_pt(w_pt),
        format_trim_pt(h_pt),
    );
    match standard_paper_name(w_pt, h_pt) {
        Some(paper) => format!("{base} ({paper})"),
        None => base,
    }
}

fn format_pdf_optimizations(props: &DocProperties) -> String {
    let mut opts = Vec::new();
    if props.tagged {
        opts.push(t!("tabs.properties.opt.tagged"));
    }
    if props.linearized {
        opts.push(t!("tabs.properties.opt.fast_web_view"));
    }
    if opts.is_empty() {
        t!("tabs.properties.opt.none")
    } else {
        opts.join(", ")
    }
}

fn format_permissions(props: &DocProperties) -> String {
    let mut allowed = Vec::new();
    if props.can_print {
        allowed.push(t!("tabs.properties.perm.print"));
    }
    if props.can_copy {
        allowed.push(t!("tabs.properties.perm.copy"));
    }
    if props.can_annotate {
        allowed.push(t!("tabs.properties.perm.annotate"));
    }
    if props.can_modify {
        allowed.push(t!("tabs.properties.perm.modify"));
    }
    if allowed.is_empty() {
        t!("tabs.properties.perm.none")
    } else {
        allowed.join(", ")
    }
}

fn parse_u32_digits(s: &str, count: usize) -> Option<(u32, &str)> {
    let prefix = s.get(..count)?;
    if !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = prefix.parse::<u32>().ok()?;
    Some((value, &s[count..]))
}

/// Formats an ISO 32000 PDF date string (`D:YYYYMMDDHHmmSSOHH'mm'`) into a clean human-readable timestamp.
/// Returns the trimmed original string unchanged when the input is not a valid PDF date.
fn format_pdf_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let body = trimmed
        .strip_prefix("D:")
        .or_else(|| trimmed.strip_prefix("d:"))
        .unwrap_or(trimmed);

    let Some((year, mut rest)) = parse_u32_digits(body, 4) else {
        return trimmed.to_owned();
    };
    if !(1000..=9999).contains(&year) {
        return trimmed.to_owned();
    }

    let mut out = format!("{year:04}");

    let month = if let Some((m, next)) = parse_u32_digits(rest, 2) {
        if !(1..=12).contains(&m) {
            return trimmed.to_owned();
        }
        rest = next;
        out.push_str(&format!("-{m:02}"));
        Some(m)
    } else {
        None
    };

    let day = if month.is_some()
        && let Some((d, next)) = parse_u32_digits(rest, 2)
    {
        if !(1..=31).contains(&d) {
            return trimmed.to_owned();
        }
        rest = next;
        out.push_str(&format!("-{d:02}"));
        Some(d)
    } else {
        None
    };

    let hour = if day.is_some()
        && let Some((h, next)) = parse_u32_digits(rest, 2)
    {
        if h > 23 {
            return trimmed.to_owned();
        }
        rest = next;
        Some(h)
    } else {
        None
    };

    if let Some(h) = hour {
        let min = if let Some((m, next)) = parse_u32_digits(rest, 2) {
            if m > 59 {
                return trimmed.to_owned();
            }
            rest = next;
            m
        } else {
            0
        };
        out.push_str(&format!(" {h:02}:{min:02}"));

        if let Some((sec, next)) = parse_u32_digits(rest, 2) {
            if sec > 59 {
                return trimmed.to_owned();
            }
            rest = next;
            out.push_str(&format!(":{sec:02}"));
        }
    }

    let tz = rest.trim();
    if tz.is_empty() {
        return out;
    }
    if tz.starts_with('Z') || tz.starts_with('z') {
        out.push_str(" UTC");
        return out;
    }
    if let Some(sign) = tz.chars().next().filter(|&c| c == '+' || c == '-') {
        let after_sign = &tz[1..];
        if let Some((tz_h, after_h)) = parse_u32_digits(after_sign, 2)
            && tz_h <= 23
        {
            let after_sep = after_h
                .strip_prefix('\'')
                .or_else(|| after_h.strip_prefix(':'))
                .unwrap_or(after_h);
            let tz_m = if let Some((m, _)) = parse_u32_digits(after_sep, 2)
                && m <= 59
            {
                m
            } else {
                0
            };
            out.push_str(&format!(" {sign}{tz_h:02}:{tz_m:02}"));
            return out;
        }
    }
    trimmed.to_owned()
}

/// Strips a 6-uppercase-letter PDF font subset prefix (`ABCDEF+FontName`) when present.
/// Returns `(clean_name, was_subset_prefix)`.
fn strip_subset_prefix(name: &str) -> (&str, bool) {
    let bytes = name.as_bytes();
    if bytes.len() > 7 && bytes[6] == b'+' && bytes[..6].iter().all(u8::is_ascii_uppercase) {
        (&name[7..], true)
    } else {
        (name, false)
    }
}

fn format_font_subtype(subtype: &str) -> String {
    match subtype {
        "Type0" => "Type 0 (CID)".to_owned(),
        "Type1" => "Type 1".to_owned(),
        "Type3" => "Type 3".to_owned(),
        "MMType1" => "Type 1 (MM)".to_owned(),
        other => other.to_owned(),
    }
}

fn build_font_rows(fonts: &[PdfFontInfo]) -> Vec<FontRow> {
    let mut rows: Vec<FontRow> = Vec::with_capacity(fonts.len());
    for font in fonts {
        let (clean, has_prefix) = strip_subset_prefix(font.name.trim());
        if clean.is_empty() {
            continue;
        }
        let font_type = format_font_subtype(font.subtype.trim());
        let encoding = font.encoding.trim().to_owned();
        let embed = if font.embedded {
            if font.subset || has_prefix {
                FontEmbedStatus::EmbeddedSubset
            } else {
                FontEmbedStatus::Embedded
            }
        } else {
            FontEmbedStatus::NotEmbedded
        };
        let key = format!("{}|{}|{}|{}", clean, font_type, encoding, embed as u8);
        if rows.iter().any(|r| r.key == key) {
            continue;
        }
        let category = classify_font_category(clean, font.flags, None);
        rows.push(FontRow {
            key,
            display_name: clean.to_owned(),
            font_type,
            encoding,
            embed,
            category,
            is_display: false,
        });
    }
    rows.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.font_type.cmp(&b.font_type))
            .then_with(|| a.encoding.cmp(&b.encoding))
            .then_with(|| a.embed.cmp(&b.embed))
    });
    rows
}

fn select_metadata(entries: &[(String, String)]) -> Vec<(&'static str, String)> {
    let mut selected = Vec::new();
    for (pdf_key, label_key, is_date) in PDF_META_KEYS {
        if let Some((_, value)) = entries
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case(pdf_key) && !v.trim().is_empty())
        {
            let formatted = if is_date {
                format_pdf_date(value)
            } else {
                value.trim().to_owned()
            };
            if !formatted.is_empty() {
                selected.push((label_key, formatted));
            }
        }
    }
    selected
}

fn format_copy_info(props: &DocProperties, fonts: &[FontRow]) -> String {
    let mut lines = Vec::new();
    lines.push(t!("tabs.properties.section.file"));
    lines.push(format!(
        "{}: {}",
        t!("tabs.properties.file_name"),
        props.file_name
    ));
    lines.push(format!(
        "{}: {}",
        t!("tabs.properties.folder"),
        props.folder
    ));
    lines.push(format!(
        "{}: {}",
        t!("tabs.properties.full_path"),
        props.full_path
    ));
    if let Some(bytes) = props.file_size_bytes {
        lines.push(format!(
            "{}: {}",
            t!("tabs.properties.file_size"),
            format_file_size(bytes, &t!("tabs.properties.bytes"))
        ));
    }
    if let Some(fmt) = &props.format_label {
        lines.push(format!("{}: {fmt}", t!("tabs.properties.format")));
    }
    if let Some(dir_key) = props.reading_direction_key {
        lines.push(format!(
            "{}: {}",
            t!("tabs.properties.reading_direction"),
            t!(dir_key)
        ));
    }
    if let Some(created) = &props.created {
        lines.push(format!("{}: {created}", t!("tabs.properties.meta.created")));
    }
    if let Some(modified) = &props.modified {
        lines.push(format!(
            "{}: {modified}",
            t!("tabs.properties.meta.modified")
        ));
    }
    if let Some(app) = &props.application {
        lines.push(format!("{}: {app}", t!("tabs.properties.meta.creator")));
    }
    if let Some(ver) = &props.pdf_version {
        lines.push(format!("{}: {ver}", t!("tabs.properties.pdf_version")));
    }
    if props.is_pdf {
        lines.push(format!(
            "{}: {}",
            t!("tabs.properties.fast_web_view"),
            if props.linearized {
                t!("tabs.properties.yes")
            } else {
                t!("tabs.properties.no")
            }
        ));
        lines.push(format!(
            "{}: {}",
            t!("tabs.properties.pdf_optimizations"),
            format_pdf_optimizations(props)
        ));
    }
    if let Some(pages) = props.page_count {
        lines.push(format!("{}: {pages}", t!("tabs.properties.pages")));
    }
    if let Some((w, h)) = props.page_size_pt {
        lines.push(format!(
            "{}: {}",
            t!(
                "tabs.properties.current_page_size",
                page = props.current_page_one_based.max(1).to_string()
            ),
            format_page_size(w, h)
        ));
    }
    if props.is_pdf {
        let enc = props
            .encryption
            .as_deref()
            .filter(|e| !e.eq_ignore_ascii_case("none"))
            .map_or_else(|| t!("tabs.properties.encryption.none"), str::to_owned);
        lines.push(format!("{}: {enc}", t!("tabs.properties.encryption")));
        lines.push(format!(
            "{}: {}",
            t!("tabs.properties.permissions"),
            format_permissions(props)
        ));
    }
    if !props.metadata.is_empty() {
        lines.push(String::new());
        lines.push(t!("tabs.properties.metadata"));
        for (label_key, value) in &props.metadata {
            lines.push(format!("{}: {value}", t!(*label_key)));
        }
    }
    if !fonts.is_empty() {
        lines.push(String::new());
        lines.push(t!(
            "tabs.properties.fonts_count",
            count = fonts.len().to_string()
        ));
        for (cat, items) in group_fonts_by_category(fonts) {
            lines.push(format!("{}:", t!(cat.label_key())));
            for font in items {
                lines.push(format!("  {}", format_font_inline(&font)));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_standard_pdf_metadata_in_display_order_and_formats_dates() {
        let raw = vec![
            ("Producer".to_owned(), "MuPDF".to_owned()),
            ("Title".to_owned(), "  Annual Report  ".to_owned()),
            ("Author".to_owned(), "   ".to_owned()),
            ("Creator".to_owned(), "Typst".to_owned()),
            (
                "CreationDate".to_owned(),
                "D:20260814102530-04'00'".to_owned(),
            ),
            ("ModDate".to_owned(), "D:20260901081500Z".to_owned()),
            ("CustomKey".to_owned(), "Ignored".to_owned()),
        ];
        let picked = select_metadata(&raw);
        assert_eq!(
            picked,
            vec![
                ("tabs.properties.meta.title", "Annual Report".to_owned()),
                ("tabs.properties.meta.creator", "Typst".to_owned()),
                ("tabs.properties.meta.producer", "MuPDF".to_owned()),
                (
                    "tabs.properties.meta.created",
                    "2026-08-14 10:25:30 -04:00".to_owned()
                ),
                (
                    "tabs.properties.meta.modified",
                    "2026-09-01 08:15:00 UTC".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn formats_pdf_dates_with_timezones_partial_fields_and_fallback() {
        assert_eq!(
            format_pdf_date("D:20260814102530-04'00'"),
            "2026-08-14 10:25:30 -04:00"
        );
        assert_eq!(
            format_pdf_date("D:20260814102530+05'30'"),
            "2026-08-14 10:25:30 +05:30"
        );
        assert_eq!(
            format_pdf_date("D:20260814102530Z"),
            "2026-08-14 10:25:30 UTC"
        );
        assert_eq!(format_pdf_date("D:20260814"), "2026-08-14");
        assert_eq!(format_pdf_date("D:202608141025"), "2026-08-14 10:25");
        assert_eq!(
            format_pdf_date("20260814093000Z"),
            "2026-08-14 09:30:00 UTC"
        );
        assert_eq!(format_pdf_date("August 14, 2026"), "August 14, 2026");
    }

    #[test]
    fn formats_page_sizes_for_letter_a4_landscape_and_custom() {
        assert_eq!(
            format_page_size(612.0, 792.0),
            "8.5x11.0 in, 21.59x27.94 cm, 215.9x279.4 mm, 612x792 pt (Letter)"
        );
        assert_eq!(
            format_page_size(595.28, 841.89),
            "8.27x11.69 in, 21.00x29.70 cm, 210.0x297.0 mm, 595.3x841.9 pt (A4)"
        );
        assert_eq!(
            format_page_size(841.89, 595.28),
            "11.69x8.27 in, 29.70x21.00 cm, 297.0x210.0 mm, 841.9x595.3 pt (A4)"
        );
        assert_eq!(
            format_page_size(432.0, 648.0),
            "6.0x9.0 in, 15.24x22.86 cm, 152.4x228.6 mm, 432x648 pt"
        );
    }

    #[test]
    fn formats_file_size_with_exact_comma_separated_bytes() {
        assert_eq!(
            format_file_size(376_580, "Bytes"),
            "367.75 KB (376,580 Bytes)"
        );
        assert_eq!(format_file_size(512, "Bytes"), "512 Bytes");
        assert_eq!(
            format_file_size(2 * 1024 * 1024, "Bytes"),
            "2.00 MB (2,097,152 Bytes)"
        );
    }

    #[test]
    fn strips_subset_prefixes_and_deduplicates_sorted_font_rows() {
        assert_eq!(
            strip_subset_prefix("ABCDEF+Calibri-Bold"),
            ("Calibri-Bold", true)
        );
        assert_eq!(
            strip_subset_prefix("abcDEF+Calibri"),
            ("abcDEF+Calibri", false)
        );
        assert_eq!(
            strip_subset_prefix("ABCDE+Calibri"),
            ("ABCDE+Calibri", false)
        );
        assert_eq!(strip_subset_prefix("Times-Roman"), ("Times-Roman", false));

        let raw = vec![
            PdfFontInfo {
                name: "Times-Roman".to_owned(),
                subtype: "Type1".to_owned(),
                encoding: "WinAnsiEncoding".to_owned(),
                embedded: false,
                subset: false,
                flags: 2,
            },
            PdfFontInfo {
                name: "AAAAAA+Calibri".to_owned(),
                subtype: "CIDFontType2".to_owned(),
                encoding: "Identity-H".to_owned(),
                embedded: true,
                subset: true,
                flags: 0,
            },
            PdfFontInfo {
                name: "BBBBBB+Calibri".to_owned(),
                subtype: "CIDFontType2".to_owned(),
                encoding: "Identity-H".to_owned(),
                embedded: true,
                subset: true,
                flags: 0,
            },
            PdfFontInfo {
                name: "Helvetica".to_owned(),
                subtype: "TrueType".to_owned(),
                encoding: "WinAnsiEncoding".to_owned(),
                embedded: true,
                subset: false,
                flags: 0,
            },
        ];

        let rows = build_font_rows(&raw);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].display_name, "Calibri");
        assert_eq!(rows[0].font_type, "CIDFontType2");
        assert_eq!(rows[0].encoding, "Identity-H");
        assert_eq!(rows[0].embed, FontEmbedStatus::EmbeddedSubset);
        assert_eq!(rows[0].category, FontCategory::Sans);
        assert_eq!(rows[1].display_name, "Helvetica");
        assert_eq!(rows[1].embed, FontEmbedStatus::Embedded);
        assert_eq!(rows[1].category, FontCategory::Sans);
        assert_eq!(rows[2].display_name, "Times-Roman");
        assert_eq!(rows[2].font_type, "Type 1");
        assert_eq!(rows[2].embed, FontEmbedStatus::NotEmbedded);
        assert_eq!(rows[2].category, FontCategory::Serif);
    }

    #[test]
    fn classifies_fonts_into_sans_serif_monospace_math_and_other() {
        assert_eq!(
            classify_font_category("LibertinusSerif-Bold-Identity-H", 0, None),
            FontCategory::Serif
        );
        assert_eq!(
            classify_font_category("NewCM10-Regular-Identity-H", 0, None),
            FontCategory::Serif
        );
        assert_eq!(
            classify_font_category("ABC Arizona Flare Unlicensed Trial", 0, None),
            FontCategory::Serif
        );
        assert_eq!(classify_font_category("Inter", 0, None), FontCategory::Sans);
        assert_eq!(
            classify_font_category("Maple Mono NF", 0, None),
            FontCategory::Monospace
        );
        assert_eq!(
            classify_font_category("CustomFixedFont", 1, None),
            FontCategory::Monospace
        );
        assert_eq!(
            classify_font_category("Ecclesia CM Math", 0, None),
            FontCategory::Math
        );
        assert_eq!(
            classify_font_category("SegoeUIEmoji", 0, None),
            FontCategory::Other
        );
    }

    #[test]
    fn properties_zoom_steps_clamp_and_handle_ctrl_wheel() {
        assert!((step_properties_scale(1.0, 1.0) - 1.1).abs() < 1e-4);
        assert!((step_properties_scale(1.0, -1.0) - 0.9).abs() < 1e-4);
        assert!((step_properties_scale(1.95, 5.0) - MAX_PROPERTIES_SCALE).abs() < 1e-4);
        assert!((step_properties_scale(0.8, -5.0) - MIN_PROPERTIES_SCALE).abs() < 1e-4);

        let no_mod = WheelEvent::new(
            point(px(10.0), px(10.0)),
            point(px(10.0), px(10.0)),
            WheelDelta::Lines(point(0.0, -3.0)),
            nsh_core::keymap::Modifiers::default(),
        );
        assert_eq!(wheel_zoom_step(&no_mod), None);

        let ctrl_mod = nsh_core::keymap::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let zoom_in = WheelEvent::new(
            point(px(10.0), px(10.0)),
            point(px(10.0), px(10.0)),
            WheelDelta::Lines(point(0.0, -3.0)),
            ctrl_mod,
        );
        assert_eq!(wheel_zoom_step(&zoom_in), Some(1.0));

        let zoom_out = WheelEvent::new(
            point(px(10.0), px(10.0)),
            point(px(10.0), px(10.0)),
            WheelDelta::Points(point(px(0.0), px(40.0))),
            ctrl_mod,
        );
        assert_eq!(wheel_zoom_step(&zoom_out), Some(-1.0));
    }

    #[test]
    fn display_font_rows_reflect_configured_fonts_across_filetypes() {
        let cfg = DisplayFontConfig {
            body_size_pt: 13.0,
            mono_size_pt: 11.5,
            reflow_body: Some("Georgia".to_owned()),
            reflow_mono: Some("JetBrains Mono".to_owned()),
            md_preview: Some("Literata".to_owned()),
            md_editor: Some("Cascadia Code".to_owned()),
            md_math: Some("STIX Two Math".to_owned()),
            ..DisplayFontConfig::default()
        };

        let md_rows =
            build_display_font_rows(Path::new("notes.md"), &cfg, crate::l10n::english_text);
        assert_eq!(md_rows.len(), 4);
        assert_eq!(md_rows[0].display_name, "Literata");
        assert!(md_rows[0].font_type.contains("13 pt"));
        assert_eq!(md_rows[0].embed, FontEmbedStatus::Display);
        assert_eq!(md_rows[1].display_name, "JetBrains Mono");
        assert!(md_rows[1].font_type.contains("11.5 pt"));
        assert_eq!(md_rows[2].display_name, "Cascadia Code");
        assert_eq!(md_rows[3].display_name, "STIX Two Math");

        let epub_rows =
            build_display_font_rows(Path::new("book.epub"), &cfg, crate::l10n::english_text);
        assert_eq!(epub_rows.len(), 2);
        assert_eq!(epub_rows[0].display_name, "Georgia");
        assert_eq!(epub_rows[1].display_name, "JetBrains Mono");

        let cbz_rows =
            build_display_font_rows(Path::new("comic.cbz"), &cfg, crate::l10n::english_text);
        assert_eq!(cbz_rows.len(), 1);
        assert_eq!(cbz_rows[0].embed, FontEmbedStatus::Display);
    }
}
