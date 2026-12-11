//! Unified Adobe-Acrobat-Pro-inspired All Tools Hub (`CommandId::AllTools`) for all 30 Pro PDF tools.
//!
//! Provides:
//! - Full-window workspace overlay with Escape navigation (Active Tool -> Hub -> Close).
//! - Live instant search across tool numbers (`#01`..`#30`), titles, descriptions, and format aliases.
//! - Category filter rail (All 30 + Categories A..F with cohesive color badges).
//! - Pinned Quick Access rail persisted in `settings.toml` under `pro_tools_pinned`.
//! - Responsive 3-column Acrobat-style tool card grid with custom 24x24 pure-vector SVG icons.
//! - Focused interactive workspace panels for every single tool `[1..=30]` in [`super::all_tools_panels`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use ecclesia_core::bilevel_codecs::MaskCodec;
use ecclesia_core::compress::CompressionProfile;
use ecclesia_core::create_pdf::PageOrientation;
use ecclesia_core::ebook_pdf::EbookPdfOptions;
use ecclesia_core::export_doc::PdfPaperSize;
use ecclesia_features::customize_tools::CatalogSearchHit;
use ecclesia_features::djvu_convert::{
    DjvuConvertOptions, DjvuOcrBackend, DjvuOcrMode, DjvuOutputFormat, DjvuPdfPreset, DpiTarget,
    EpubLayout,
};
use ecclesia_features::measure::{LengthUnit, MeasureTool};
use nsh_base::{button, input, theme};
use nsh_core::color::{transparent_black, white};
use nsh_core::element::AdaptiveColor;
use nsh_core::prelude::*;

use super::all_tools_panels;
use super::app_menu::close_x_button;
use crate::bookmarks::field;
use crate::commands::CommandId;
use crate::panes::Panes;
use crate::pro_tool_icons::{ProToolCategory, ProToolIconPack, ProToolId};
use crate::scroll_bar::popup_scroll;
use crate::settings::Live;
use crate::workspaces::Workspaces;

/// `settings.toml` key storing comma-separated slugs of pinned All Tools Hub items.
pub(crate) const PRO_TOOLS_PINNED_KEY: &str = "pro_tools_pinned";

/// Width of the left category and pinned-tools navigation rail in points.
const HUB_RAIL_WIDTH: f32 = 248.0;

/// Status banner state for the active tool workspace (makes busy/error overlap unrepresentable).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum BannerState {
    /// No active operation or message.
    #[default]
    Idle,
    /// Background operation currently running.
    Working,
    /// Completed successfully with a user-readable summary.
    Success(String),
    /// Failed with a clear diagnostic message.
    Error(String),
}

/// Source mode for Tool 1 (Create PDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CreateSourceKind {
    /// Blank multi-page PDF.
    #[default]
    Blank,
    /// Plain text, Markdown, or HTML converted to PDF.
    TextOrMarkdown,
    /// Current system clipboard text converted to PDF.
    Clipboard,
    /// Combine one or more selected images into a PDF.
    Images,
}

/// Source converter tab inside Tool 2 (Export & Convert).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ConverterSourceMode {
    /// Export the currently active PDF to Office, HTML, Markdown, text, or images.
    #[default]
    ActivePdf,
    /// Built-in DjVu multi-format converter (MRC PDF, EPUB 3, CBZ, TIFF, images, text, Markdown).
    ConvertDjvu,
    /// Built-in Ebook and non-PDF document converter to vector PDF.
    EbookToPdf,
}

/// Optional 1-bit mask codec override for DjVu -> MRC PDF conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DjvuMaskChoice {
    /// Let the selected preset choose the optimal 1-bit mask codec.
    #[default]
    Auto,
    /// Force ITU-T T.88 JBIG2 lossless mask encoding.
    Jbig2,
    /// Force ITU-T T.6 CCITT Group 4 lossless mask encoding.
    CcittG4,
    /// Force Flate-compressed 1-bit mask stream.
    Flate,
}

impl DjvuMaskChoice {
    /// All mask codec choices in toolbar display order.
    pub(crate) const ALL: [Self; 4] = [Self::Auto, Self::Jbig2, Self::CcittG4, Self::Flate];

    /// Short display label for UI chips.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Jbig2 => "JBIG2",
            Self::CcittG4 => "CCITT G4",
            Self::Flate => "Flate",
        }
    }

    /// Converts this UI choice into the optional core [`MaskCodec`] override.
    #[must_use]
    pub(crate) const fn to_option(self) -> Option<MaskCodec> {
        match self {
            Self::Auto => None,
            Self::Jbig2 => Some(MaskCodec::Jbig2),
            Self::CcittG4 => Some(MaskCodec::CcittG4),
            Self::Flate => Some(MaskCodec::Flate),
        }
    }
}

/// Paper size choice for Ebook / Document -> PDF layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EbookPaperChoice {
    /// ISO A4 (210 x 297 mm).
    #[default]
    A4,
    /// US Letter (8.5 x 11 in).
    Letter,
    /// US Legal (8.5 x 14 in).
    Legal,
    /// ISO A3 (297 x 420 mm).
    A3,
    /// ISO A5 (148 x 210 mm).
    A5,
}

impl EbookPaperChoice {
    /// All paper size presets in selector order.
    pub(crate) const ALL: [Self; 5] = [Self::A4, Self::Letter, Self::Legal, Self::A3, Self::A5];

    /// Converts this UI preset into a [`PdfPaperSize`] for [`EbookPdfOptions`].
    #[must_use]
    pub(crate) const fn to_paper(self) -> PdfPaperSize {
        match self {
            Self::A4 => PdfPaperSize::A4,
            Self::Letter => PdfPaperSize::Letter,
            Self::Legal => PdfPaperSize::Legal,
            Self::A3 => PdfPaperSize::A3,
            Self::A5 => PdfPaperSize::Custom {
                width_pt: 419.53,
                height_pt: 595.28,
            },
        }
    }

    /// Short display label for paper selector chips.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::A4 => "A4",
            Self::Letter => "Letter",
            Self::Legal => "Legal",
            Self::A3 => "A3",
            Self::A5 => "A5",
        }
    }
}

/// Output format choice for Tool 2 (Export / Convert PDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ExportFormatChoice {
    /// Word document (`.docx`).
    #[default]
    Docx,
    /// Excel spreadsheet (`.xlsx`).
    Xlsx,
    /// PowerPoint deck (`.pptx`).
    Pptx,
    /// Rich Text Format (`.rtf`).
    Rtf,
    /// Standalone HTML page (`.html`).
    Html,
    /// Plain text (`.txt`).
    Txt,
    /// Markdown document (`.md`).
    Markdown,
    /// Raster PNG images.
    Png,
    /// Raster TIFF images.
    Tiff,
    /// Raster PPM images.
    Ppm,
}

impl ExportFormatChoice {
    /// All supported export formats in toolbar display order.
    pub(crate) const ALL: [Self; 10] = [
        Self::Docx,
        Self::Xlsx,
        Self::Pptx,
        Self::Rtf,
        Self::Html,
        Self::Txt,
        Self::Markdown,
        Self::Png,
        Self::Tiff,
        Self::Ppm,
    ];

    /// Short uppercase badge label for segmented buttons.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Docx => "DOCX",
            Self::Xlsx => "XLSX",
            Self::Pptx => "PPTX",
            Self::Rtf => "RTF",
            Self::Html => "HTML",
            Self::Txt => "TXT",
            Self::Markdown => "MD",
            Self::Png => "PNG",
            Self::Tiff => "TIFF",
            Self::Ppm => "PPM",
        }
    }
}

/// One staged source PDF inside Tool 3 (Combine Files).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedCombineFile {
    /// Path to the PDF on disk.
    pub(crate) path: PathBuf,
    /// Optional 1-based page range expression (empty means all pages).
    pub(crate) range_spec: String,
}

/// Target PDF page geometry box for Tool 7 (Crop & Page Boxes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PageBoxTarget {
    /// Visible page boundary (`/CropBox`).
    #[default]
    Crop,
    /// Physical sheet boundary (`/MediaBox`).
    Media,
    /// Print bleed area (`/BleedBox`).
    Bleed,
    /// Final cut sheet boundary (`/TrimBox`).
    Trim,
    /// Meaningful artwork bounds (`/ArtBox`).
    Art,
}

impl PageBoxTarget {
    /// All five ISO 32000 page boxes.
    pub(crate) const ALL: [Self; 5] = [
        Self::Crop,
        Self::Media,
        Self::Bleed,
        Self::Trim,
        Self::Art,
    ];

    /// Short label for UI selector.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Crop => "CropBox",
            Self::Media => "MediaBox",
            Self::Bleed => "BleedBox",
            Self::Trim => "TrimBox",
            Self::Art => "ArtBox",
        }
    }
}

/// Standard sheet preset for scaling pages in Tool 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ScalePaperChoice {
    /// US Letter (8.5 x 11 in).
    #[default]
    Letter,
    /// ISO A4 (210 x 297 mm).
    A4,
    /// US Legal (8.5 x 14 in).
    Legal,
    /// ISO A3 (297 x 420 mm).
    A3,
}

impl ScalePaperChoice {
    /// All paper scaling presets.
    pub(crate) const ALL: [Self; 4] = [Self::Letter, Self::A4, Self::Legal, Self::A3];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Letter => "Letter",
            Self::A4 => "A4",
            Self::Legal => "Legal",
            Self::A3 => "A3",
        }
    }
}

/// Stamp kind for Tool 17 (Fill & Sign).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FillSignMarkChoice {
    /// Typed text entry.
    #[default]
    Text,
    /// Checkmark glyph.
    Checkmark,
    /// Cross (`X`) glyph.
    Cross,
    /// Circle outline.
    Circle,
    /// Horizontal line.
    Line,
    /// Filled dot.
    Dot,
    /// Signer initials.
    Initials,
    /// Calligraphic signature.
    Signature,
}

impl FillSignMarkChoice {
    /// All quick Fill & Sign mark types.
    pub(crate) const ALL: [Self; 8] = [
        Self::Text,
        Self::Checkmark,
        Self::Cross,
        Self::Circle,
        Self::Line,
        Self::Dot,
        Self::Initials,
        Self::Signature,
    ];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Checkmark => "Check",
            Self::Cross => "Cross",
            Self::Circle => "Circle",
            Self::Line => "Line",
            Self::Dot => "Dot",
            Self::Initials => "Initials",
            Self::Signature => "Signature",
        }
    }
}

/// AcroForm widget kind for Tool 18 (Prepare Form).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FormFieldKindChoice {
    /// Text input box.
    #[default]
    Text,
    /// Check box.
    CheckBox,
    /// Radio button.
    Radio,
    /// Dropdown combo box.
    Dropdown,
    /// List box.
    ListBox,
    /// Push button.
    Button,
    /// Date field.
    Date,
    /// Digital signature field.
    Signature,
}

impl FormFieldKindChoice {
    /// All form field types.
    pub(crate) const ALL: [Self; 8] = [
        Self::Text,
        Self::CheckBox,
        Self::Radio,
        Self::Dropdown,
        Self::ListBox,
        Self::Button,
        Self::Date,
        Self::Signature,
    ];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::CheckBox => "CheckBox",
            Self::Radio => "Radio",
            Self::Dropdown => "Dropdown",
            Self::ListBox => "ListBox",
            Self::Button => "Button",
            Self::Date => "Date",
            Self::Signature => "Signature",
        }
    }
}

/// Reusable encryption policy preset for Tool 22 (Protect PDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SecurityPresetChoice {
    /// High-security AES-256 requiring open password and restricting edits.
    #[default]
    HighSecurityAes256,
    /// Read-only distribution allowing printing while locking edits and copy.
    ReadOnlyDistribution,
    /// Confidential internal policy allowing print and accessibility.
    ConfidentialInternal,
}

impl SecurityPresetChoice {
    /// All security policy presets.
    pub(crate) const ALL: [Self; 3] = [
        Self::HighSecurityAes256,
        Self::ReadOnlyDistribution,
        Self::ConfidentialInternal,
    ];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::HighSecurityAes256 => "AES-256 Lock",
            Self::ReadOnlyDistribution => "Read-Only",
            Self::ConfidentialInternal => "Confidential",
        }
    }
}

/// Sensitive pattern preset for Tool 23 (Redact & Sanitize).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RedactPresetChoice {
    /// US Social Security Numbers.
    #[default]
    Ssn,
    /// Email addresses.
    Email,
    /// Phone numbers.
    Phone,
    /// Payment card numbers.
    CreditCard,
    /// Calendar dates.
    Date,
    /// IPv4 addresses.
    IpAddress,
    /// Custom literal phrase or word list.
    Custom,
}

impl RedactPresetChoice {
    /// All redaction pattern presets.
    pub(crate) const ALL: [Self; 7] = [
        Self::Ssn,
        Self::Email,
        Self::Phone,
        Self::CreditCard,
        Self::Date,
        Self::IpAddress,
        Self::Custom,
    ];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ssn => "SSN",
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::CreditCard => "Card",
            Self::Date => "Date",
            Self::IpAddress => "IP",
            Self::Custom => "Custom",
        }
    }
}

/// One category row in the Tool 24 visual space-usage breakdown bar.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpaceAuditRow {
    /// Human-readable category name (Images, Fonts, Content Streams, Metadata, etc.).
    pub(crate) label: String,
    /// Byte count for this category.
    pub(crate) bytes: u64,
    /// Percentage share (`0.0..=100.0`).
    pub(crate) pct: f32,
    /// Bar segment hex color.
    pub(crate) color_hex: &'static str,
}

/// Archival / print PDF standard target for Tool 25.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PdfStandardChoice {
    /// ISO 19005-2 archival PDF/A-2b.
    #[default]
    PdfA2b,
    /// ISO 15930-7 print production PDF/X-4.
    PdfX4,
}

impl PdfStandardChoice {
    /// Both supported PDF standard targets.
    pub(crate) const ALL: [Self; 2] = [Self::PdfA2b, Self::PdfX4];

    /// Display label.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::PdfA2b => "PDF/A-2b (Archival)",
            Self::PdfX4 => "PDF/X-4 (Print)",
        }
    }
}

/// Reactive UI state shared by the All Tools Hub and all 30 tool workspaces.
#[derive(Clone, Copy)]
pub(crate) struct AllToolsUiState {
    pub(crate) open: Signal<bool>,
    pub(crate) active_tool: Signal<Option<ProToolId>>,
    pub(crate) selected_category: Signal<Option<ProToolCategory>>,
    pub(crate) search_query: Signal<String>,
    pub(crate) pinned_rev: Signal<u64>,
    pub(crate) banner: Signal<BannerState>,

    // Tool 1: Create PDF
    pub(crate) create_mode: Signal<CreateSourceKind>,
    pub(crate) create_pages: Signal<String>,
    pub(crate) create_title: Signal<String>,
    pub(crate) create_body: Signal<String>,

    // Tool 2: Export / Convert PDF + DjVu & Ebook Converters
    pub(crate) converter_mode: Signal<ConverterSourceMode>,
    pub(crate) export_format: Signal<ExportFormatChoice>,
    pub(crate) export_dpi: Signal<String>,
    pub(crate) export_pages: Signal<String>,
    // Tool 2b: DjVu Multi-Format Converter
    pub(crate) djvu_inputs: Stored<Vec<PathBuf>>,
    pub(crate) djvu_inputs_rev: Signal<u64>,
    pub(crate) djvu_format: Signal<DjvuOutputFormat>,
    pub(crate) djvu_epub_layout: Signal<EpubLayout>,
    pub(crate) djvu_preset: Signal<DjvuPdfPreset>,
    pub(crate) djvu_mask_codec: Signal<DjvuMaskChoice>,
    pub(crate) djvu_dpi: Signal<String>,
    pub(crate) djvu_quality: Signal<String>,
    pub(crate) djvu_pages: Signal<String>,
    pub(crate) djvu_preserve_bookmarks: Signal<bool>,
    pub(crate) djvu_preserve_links: Signal<bool>,
    pub(crate) djvu_preserve_text: Signal<bool>,
    pub(crate) djvu_ocr_mode: Signal<DjvuOcrMode>,
    pub(crate) djvu_ocr_lang: Signal<String>,
    pub(crate) djvu_recursive: Signal<bool>,
    pub(crate) djvu_show_advanced: Signal<bool>,
    pub(crate) djvu_progress_text: Signal<String>,
    pub(crate) djvu_running: Signal<bool>,
    pub(crate) djvu_cancel: Stored<Option<Arc<AtomicBool>>>,
    pub(crate) djvu_last_pdf: Signal<Option<PathBuf>>,
    // Tool 2c: Ebook / Document -> PDF Converter
    pub(crate) ebook_inputs: Stored<Vec<PathBuf>>,
    pub(crate) ebook_inputs_rev: Signal<u64>,
    pub(crate) ebook_paper: Signal<EbookPaperChoice>,
    pub(crate) ebook_landscape: Signal<bool>,
    pub(crate) ebook_margin_pt: Signal<String>,
    pub(crate) ebook_font_size: Signal<String>,
    pub(crate) ebook_font_family: Signal<String>,
    pub(crate) ebook_pages: Signal<String>,
    pub(crate) ebook_recursive: Signal<bool>,
    pub(crate) ebook_last_pdf: Signal<Option<PathBuf>>,

    // Tool 3: Combine Files
    pub(crate) combine_files: Stored<Vec<StagedCombineFile>>,
    pub(crate) combine_rev: Signal<u64>,
    pub(crate) combine_bookmarks: Signal<bool>,

    // Tool 4: PDF Portfolio
    pub(crate) portfolio_title: Signal<String>,
    pub(crate) portfolio_items: Stored<Vec<String>>,
    pub(crate) portfolio_rev: Signal<u64>,

    // Tool 5: Edit Text & Images
    pub(crate) edit_old_text: Signal<String>,
    pub(crate) edit_new_text: Signal<String>,
    pub(crate) edit_font_size: Signal<String>,
    pub(crate) edit_blocks_summary: Signal<String>,
    pub(crate) edit_images_summary: Signal<String>,

    // Tool 6: Add / Edit Links
    pub(crate) link_url: Signal<String>,
    pub(crate) link_target_page: Signal<String>,
    pub(crate) link_rect_spec: Signal<String>,
    pub(crate) links_summary: Signal<String>,

    // Tool 7: Crop & Page Boxes
    pub(crate) crop_box_kind: Signal<PageBoxTarget>,
    pub(crate) crop_top: Signal<String>,
    pub(crate) crop_right: Signal<String>,
    pub(crate) crop_bottom: Signal<String>,
    pub(crate) crop_left: Signal<String>,
    pub(crate) crop_scale_preset: Signal<ScalePaperChoice>,

    // Tool 8: Header & Footer
    pub(crate) hf_top_left: Signal<String>,
    pub(crate) hf_top_center: Signal<String>,
    pub(crate) hf_top_right: Signal<String>,
    pub(crate) hf_bottom_left: Signal<String>,
    pub(crate) hf_bottom_center: Signal<String>,
    pub(crate) hf_bottom_right: Signal<String>,
    pub(crate) hf_shrink: Signal<bool>,

    // Tool 9: Watermark
    pub(crate) wm_text: Signal<String>,
    pub(crate) wm_angle: Signal<String>,
    pub(crate) wm_opacity: Signal<String>,
    pub(crate) wm_behind: Signal<bool>,

    // Tool 10: Background
    pub(crate) bg_hex: Signal<String>,
    pub(crate) bg_opacity: Signal<String>,

    // Tool 11: Bates Numbering
    pub(crate) bates_prefix: Signal<String>,
    pub(crate) bates_suffix: Signal<String>,
    pub(crate) bates_start: Signal<String>,
    pub(crate) bates_digits: Signal<String>,

    // Tool 12: Attach Files
    pub(crate) attach_summary: Signal<String>,

    // Tool 13: Article Threads
    pub(crate) thread_title: Signal<String>,
    pub(crate) thread_author: Signal<String>,
    pub(crate) threads_summary: Signal<String>,

    // Tool 14: Organize Pages (Split by MB & Replace controls)
    pub(crate) split_max_mb: Signal<String>,
    pub(crate) replace_start_page: Signal<String>,

    // Tool 15: Scan & Enhance
    pub(crate) scan_deskew: Signal<bool>,
    pub(crate) scan_despeckle: Signal<bool>,
    pub(crate) scan_cleanup: Signal<bool>,
    pub(crate) scan_shadows: Signal<bool>,
    pub(crate) scan_contrast: Signal<bool>,

    // Tool 16: Recognize Text / OCR
    pub(crate) ocr_editable_mode: Signal<bool>,
    pub(crate) ocr_lang: Signal<String>,
    pub(crate) ocr_conf_threshold: Signal<String>,
    pub(crate) ocr_suspects_summary: Signal<String>,

    // Tool 17: Fill & Sign
    pub(crate) fill_sign_kind: Signal<FillSignMarkChoice>,
    pub(crate) fill_sign_text: Signal<String>,
    pub(crate) fill_sign_xy: Signal<String>,
    pub(crate) fill_sign_flatten: Signal<bool>,

    // Tool 18: Prepare Form
    pub(crate) form_field_name: Signal<String>,
    pub(crate) form_field_kind: Signal<FormFieldKindChoice>,
    pub(crate) form_field_rect: Signal<String>,
    pub(crate) form_drafts_summary: Signal<String>,

    // Tool 19: Form Data
    pub(crate) form_data_summary: Signal<String>,

    // Tool 20: Certificates
    pub(crate) cert_cn: Signal<String>,
    pub(crate) cert_org: Signal<String>,
    pub(crate) cert_password: Signal<String>,
    pub(crate) cert_summary: Signal<String>,

    // Tool 21: Local E-Sign Package
    pub(crate) esign_title: Signal<String>,
    pub(crate) esign_recipient_name: Signal<String>,
    pub(crate) esign_recipient_email: Signal<String>,
    pub(crate) esign_summary: Signal<String>,

    // Tool 22: Protect / Encrypt PDF
    pub(crate) protect_user_pw: Signal<String>,
    pub(crate) protect_owner_pw: Signal<String>,
    pub(crate) protect_preset: Signal<SecurityPresetChoice>,
    pub(crate) protect_info_summary: Signal<String>,

    // Tool 23: Redact & Sanitize
    pub(crate) redact_preset: Signal<RedactPresetChoice>,
    pub(crate) redact_custom: Signal<String>,
    pub(crate) redact_overlay: Signal<String>,
    pub(crate) redact_summary: Signal<String>,
    pub(crate) hidden_info_summary: Signal<String>,

    // Tool 24: Optimize & Space Audit
    pub(crate) optimize_profile: Signal<CompressionProfile>,
    pub(crate) optimize_image_dpi: Signal<String>,
    pub(crate) optimize_audit_summary: Signal<String>,
    pub(crate) optimize_audit_bars: Stored<Vec<SpaceAuditRow>>,
    pub(crate) optimize_audit_rev: Signal<u64>,

    // Tool 25: PDF/A & PDF/X Standards
    pub(crate) standard_kind: Signal<PdfStandardChoice>,
    pub(crate) standard_report: Signal<String>,

    // Tool 27: Compare Files
    pub(crate) compare_right_path: Stored<Option<PathBuf>>,
    pub(crate) compare_right_label: Signal<String>,
    pub(crate) compare_ignore_hf: Signal<bool>,
    pub(crate) compare_summary: Signal<String>,

    // Tool 28: Measure Tool
    pub(crate) measure_tool: Signal<MeasureTool>,
    pub(crate) measure_unit: Signal<LengthUnit>,
    pub(crate) measure_scale: Signal<String>,
    pub(crate) measure_ortho: Signal<bool>,
    pub(crate) measure_snap: Signal<bool>,

    // Tool 29: Print Production
    pub(crate) print_c: Signal<bool>,
    pub(crate) print_m: Signal<bool>,
    pub(crate) print_y: Signal<bool>,
    pub(crate) print_k: Signal<bool>,
    pub(crate) print_tac_limit: Signal<String>,
    pub(crate) print_report: Signal<String>,

    // Tool 30: Accessibility / PDF-UA
    pub(crate) a11y_title: Signal<String>,
    pub(crate) a11y_lang: Signal<String>,
    pub(crate) a11y_alt_text: Signal<String>,
    pub(crate) a11y_report: Signal<String>,

    // Tool 31: Create Custom Tool
    pub(crate) custom_set_name: Signal<String>,
    pub(crate) custom_set_desc: Signal<String>,
    pub(crate) custom_set_tools: Signal<String>,
    pub(crate) custom_sets_rev: Signal<u64>,

    // Tool 32: Action Wizard
    pub(crate) action_preset_idx: Signal<usize>,
    pub(crate) action_files: Stored<Vec<PathBuf>>,
    pub(crate) action_files_rev: Signal<u64>,
    pub(crate) action_report: Signal<String>,

    // Tool 33: Index (Multi-PDF Catalog)
    pub(crate) index_folder: Signal<String>,
    pub(crate) index_recursive: Signal<bool>,
    pub(crate) index_file: Signal<String>,
    pub(crate) index_query: Signal<String>,
    pub(crate) index_case_sensitive: Signal<bool>,
    pub(crate) index_whole_word: Signal<bool>,
    pub(crate) index_hits: Stored<Vec<CatalogSearchHit>>,
    pub(crate) index_hits_rev: Signal<u64>,
    pub(crate) index_summary: Signal<String>,

    // Tool 34: JavaScript
    pub(crate) js_script_name: Signal<String>,
    pub(crate) js_script_body: Signal<String>,
    pub(crate) js_trigger_idx: Signal<usize>,
    pub(crate) js_summary: Signal<String>,
}

impl AllToolsUiState {
    /// Allocates reactive state for the All Tools Hub and all 30 tool panels.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: signal(false),
            active_tool: signal(None),
            selected_category: signal(None),
            search_query: signal(String::new()),
            pinned_rev: signal(0),
            banner: signal(BannerState::Idle),

            create_mode: signal(CreateSourceKind::Blank),
            create_pages: signal("1".to_owned()),
            create_title: signal("Untitled Document".to_owned()),
            create_body: signal(
                "# New Document\n\nCreated with EcclesiaPDF Pro Tools.".to_owned(),
            ),

            converter_mode: signal(ConverterSourceMode::ActivePdf),
            export_format: signal(ExportFormatChoice::Docx),
            export_dpi: signal("150".to_owned()),
            export_pages: signal(String::new()),
            djvu_inputs: stored(Vec::new()),
            djvu_inputs_rev: signal(0),
            djvu_format: signal(DjvuOutputFormat::Pdf),
            djvu_epub_layout: signal(EpubLayout::Fixed),
            djvu_preset: signal(DjvuPdfPreset::Balanced),
            djvu_mask_codec: signal(DjvuMaskChoice::Auto),
            djvu_dpi: signal(String::new()),
            djvu_quality: signal(String::new()),
            djvu_pages: signal(String::new()),
            djvu_preserve_bookmarks: signal(true),
            djvu_preserve_links: signal(true),
            djvu_preserve_text: signal(true),
            djvu_ocr_mode: signal(DjvuOcrMode::Off),
            djvu_ocr_lang: signal("eng".to_owned()),
            djvu_recursive: signal(false),
            djvu_show_advanced: signal(false),
            djvu_progress_text: signal(String::new()),
            djvu_running: signal(false),
            djvu_cancel: stored(None),
            djvu_last_pdf: signal(None),
            ebook_inputs: stored(Vec::new()),
            ebook_inputs_rev: signal(0),
            ebook_paper: signal(EbookPaperChoice::A4),
            ebook_landscape: signal(false),
            ebook_margin_pt: signal("54".to_owned()),
            ebook_font_size: signal("11".to_owned()),
            ebook_font_family: signal(String::new()),
            ebook_pages: signal(String::new()),
            ebook_recursive: signal(false),
            ebook_last_pdf: signal(None),

            combine_files: stored(Vec::new()),
            combine_rev: signal(0),
            combine_bookmarks: signal(true),

            portfolio_title: signal("Project Portfolio".to_owned()),
            portfolio_items: stored(Vec::new()),
            portfolio_rev: signal(0),

            edit_old_text: signal(String::new()),
            edit_new_text: signal(String::new()),
            edit_font_size: signal("11".to_owned()),
            edit_blocks_summary: signal(String::new()),
            edit_images_summary: signal(String::new()),

            link_url: signal("https://example.org".to_owned()),
            link_target_page: signal("1".to_owned()),
            link_rect_spec: signal("72,720,260,742".to_owned()),
            links_summary: signal(String::new()),

            crop_box_kind: signal(PageBoxTarget::Crop),
            crop_top: signal("18".to_owned()),
            crop_right: signal("18".to_owned()),
            crop_bottom: signal("18".to_owned()),
            crop_left: signal("18".to_owned()),
            crop_scale_preset: signal(ScalePaperChoice::Letter),

            hf_top_left: signal(String::new()),
            hf_top_center: signal(String::new()),
            hf_top_right: signal("{date}".to_owned()),
            hf_bottom_left: signal("{filename}".to_owned()),
            hf_bottom_center: signal("Page {page} of {pages}".to_owned()),
            hf_bottom_right: signal(String::new()),
            hf_shrink: signal(true),

            wm_text: signal("CONFIDENTIAL".to_owned()),
            wm_angle: signal("45".to_owned()),
            wm_opacity: signal("0.28".to_owned()),
            wm_behind: signal(true),

            bg_hex: signal("#FFFBEB".to_owned()),
            bg_opacity: signal("1.0".to_owned()),

            bates_prefix: signal("DOC-".to_owned()),
            bates_suffix: signal(String::new()),
            bates_start: signal("1".to_owned()),
            bates_digits: signal("6".to_owned()),

            attach_summary: signal(String::new()),

            thread_title: signal("Main Article".to_owned()),
            thread_author: signal("EcclesiaPDF".to_owned()),
            threads_summary: signal(String::new()),

            split_max_mb: signal("5".to_owned()),
            replace_start_page: signal("1".to_owned()),

            scan_deskew: signal(true),
            scan_despeckle: signal(true),
            scan_cleanup: signal(true),
            scan_shadows: signal(true),
            scan_contrast: signal(true),

            ocr_editable_mode: signal(false),
            ocr_lang: signal("eng".to_owned()),
            ocr_conf_threshold: signal("80".to_owned()),
            ocr_suspects_summary: signal(String::new()),

            fill_sign_kind: signal(FillSignMarkChoice::Text),
            fill_sign_text: signal("Approved".to_owned()),
            fill_sign_xy: signal("120,680".to_owned()),
            fill_sign_flatten: signal(true),

            form_field_name: signal("FullName".to_owned()),
            form_field_kind: signal(FormFieldKindChoice::Text),
            form_field_rect: signal("72,660,320,684".to_owned()),
            form_drafts_summary: signal(String::new()),

            form_data_summary: signal(String::new()),

            cert_cn: signal("EcclesiaPDF Signer".to_owned()),
            cert_org: signal("Local Organization".to_owned()),
            cert_password: signal(String::new()),
            cert_summary: signal(String::new()),

            esign_title: signal("Agreement Signature Request".to_owned()),
            esign_recipient_name: signal("Reviewer One".to_owned()),
            esign_recipient_email: signal("reviewer@local.invalid".to_owned()),
            esign_summary: signal(String::new()),

            protect_user_pw: signal(String::new()),
            protect_owner_pw: signal(String::new()),
            protect_preset: signal(SecurityPresetChoice::HighSecurityAes256),
            protect_info_summary: signal(String::new()),

            redact_preset: signal(RedactPresetChoice::Ssn),
            redact_custom: signal(String::new()),
            redact_overlay: signal("REDACTED".to_owned()),
            redact_summary: signal(String::new()),
            hidden_info_summary: signal(String::new()),

            optimize_profile: signal(CompressionProfile::Ebook),
            optimize_image_dpi: signal("150".to_owned()),
            optimize_audit_summary: signal(String::new()),
            optimize_audit_bars: stored(Vec::new()),
            optimize_audit_rev: signal(0),

            standard_kind: signal(PdfStandardChoice::PdfA2b),
            standard_report: signal(String::new()),

            compare_right_path: stored(None),
            compare_right_label: signal(String::new()),
            compare_ignore_hf: signal(false),
            compare_summary: signal(String::new()),

            measure_tool: signal(MeasureTool::Distance),
            measure_unit: signal(LengthUnit::Millimeters),
            measure_scale: signal("2.8346".to_owned()),
            measure_ortho: signal(true),
            measure_snap: signal(true),

            print_c: signal(true),
            print_m: signal(true),
            print_y: signal(true),
            print_k: signal(true),
            print_tac_limit: signal("300".to_owned()),
            print_report: signal(String::new()),

            a11y_title: signal(String::new()),
            a11y_lang: signal("en-US".to_owned()),
            a11y_alt_text: signal("Descriptive figure caption".to_owned()),
            a11y_report: signal(String::new()),

            custom_set_name: signal("My Custom Set".to_owned()),
            custom_set_desc: signal("Frequently used PDF workflow tools".to_owned()),
            custom_set_tools: signal("5,14,23,24,32".to_owned()),
            custom_sets_rev: signal(0),

            action_preset_idx: signal(0),
            action_files: stored(Vec::new()),
            action_files_rev: signal(0),
            action_report: signal(String::new()),

            index_folder: signal(String::new()),
            index_recursive: signal(true),
            index_file: signal(String::new()),
            index_query: signal(String::new()),
            index_case_sensitive: signal(false),
            index_whole_word: signal(false),
            index_hits: stored(Vec::new()),
            index_hits_rev: signal(0),
            index_summary: signal(String::new()),

            js_script_name: signal("init_script".to_owned()),
            js_script_body: signal("console.println('Document opened');".to_owned()),
            js_trigger_idx: signal(0),
            js_summary: signal(String::new()),
        }
    }

    /// True while the All Tools Hub full-workspace overlay is open.
    #[must_use]
    pub(crate) fn is_open(self) -> bool {
        self.open.get()
    }

    /// Toggles the All Tools Hub open/closed (opening resets to the full 30-tool grid).
    pub(crate) fn toggle(self) {
        if self.open.get_untracked() {
            self.close();
        } else {
            self.open_hub();
        }
    }

    /// Opens the All Tools Hub on the main 30-tool catalog view.
    pub(crate) fn open_hub(self) {
        self.banner.set(BannerState::Idle);
        self.active_tool.set(None);
        self.open.set(true);
    }

    /// Opens a specific tool workspace directly inside the All Tools Hub.
    pub(crate) fn open_tool(self, tool: ProToolId) {
        self.banner.set(BannerState::Idle);
        self.active_tool.set(Some(tool));
        self.open.set(true);
    }

    /// Closes the All Tools Hub overlay.
    pub(crate) fn close(self) {
        self.open.set(false);
        self.active_tool.set(None);
        self.banner.set(BannerState::Idle);
    }

    /// Marks an asynchronous tool action as running.
    pub(crate) fn set_working(self) {
        self.banner.set(BannerState::Working);
    }

    /// Records a neutral or success status message in the active tool banner.
    pub(crate) fn set_ok(self, msg: impl Into<String>) {
        self.banner.set(BannerState::Success(msg.into()));
    }

    /// Records an error status message in the active tool banner.
    pub(crate) fn set_err(self, msg: impl Into<String>) {
        self.banner.set(BannerState::Error(msg.into()));
    }
}

/// Maximum number of pages expanded from a single `start-end` range token in UI input.
const MAX_CONVERTER_RANGE_SPAN: usize = 100_000;

/// Parses a 1-based page range string (such as `"1-3, 5"`) into sorted, deduplicated 0-based page
/// indices (`Some(vec![0, 1, 2, 4])`). Returns `None` when empty or when no valid pages remain.
#[must_use]
pub(crate) fn parse_converter_page_range(raw: &str) -> Option<Vec<usize>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut indices = BTreeSet::new();
    for token in trimmed.split([',', ';']) {
        let part = token.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = part.split_once('-') {
            let Ok(start) = start_s.trim().parse::<usize>() else {
                continue;
            };
            let Ok(end) = end_s.trim().parse::<usize>() else {
                continue;
            };
            if start >= 1 && start <= end && end.saturating_sub(start) <= MAX_CONVERTER_RANGE_SPAN {
                for page_num in start..=end {
                    indices.insert(page_num - 1);
                }
            }
        } else if let Ok(page_num) = part.parse::<usize>()
            && page_num >= 1
        {
            indices.insert(page_num - 1);
        }
    }
    if indices.is_empty() {
        None
    } else {
        Some(indices.into_iter().collect())
    }
}

/// Builds [`DjvuConvertOptions`] from the current untracked reactive converter UI state.
#[must_use]
pub(crate) fn build_djvu_convert_options(
    state: AllToolsUiState,
    tesseract_path: Option<PathBuf>,
) -> DjvuConvertOptions {
    let dpi_raw = state.djvu_dpi.get_untracked();
    let dpi = match dpi_raw.trim().parse::<u32>() {
        Ok(v) if (72..=600).contains(&v) => DpiTarget::Fixed(v),
        Ok(v) if v > 0 => DpiTarget::Fixed(v.clamp(72, 600)),
        _ => DpiTarget::Native,
    };

    let quality_raw = state.djvu_quality.get_untracked();
    let jpeg_quality = match quality_raw.trim().parse::<u8>() {
        Ok(v) if v > 0 => Some(v.clamp(40, 98)),
        _ => None,
    };

    let pages = parse_converter_page_range(&state.djvu_pages.get_untracked());

    let lang_raw = state.djvu_ocr_lang.get_untracked();
    let mut ocr_languages: Vec<String> = lang_raw
        .split(['+', ',', ' ', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if ocr_languages.is_empty() {
        ocr_languages.push("eng".to_owned());
    }

    DjvuConvertOptions {
        format: state.djvu_format.get_untracked(),
        epub_layout: state.djvu_epub_layout.get_untracked(),
        preset: state.djvu_preset.get_untracked(),
        mask_codec: state.djvu_mask_codec.get_untracked().to_option(),
        dpi,
        jpeg_quality,
        pages,
        preserve_bookmarks: state.djvu_preserve_bookmarks.get_untracked(),
        preserve_links: state.djvu_preserve_links.get_untracked(),
        preserve_text: state.djvu_preserve_text.get_untracked(),
        ocr_mode: state.djvu_ocr_mode.get_untracked(),
        ocr_languages,
        ocr_backend: DjvuOcrBackend::Auto,
        ocr_tesseract_path: tesseract_path,
        threads: None,
        allowed_root: None,
    }
}

/// Builds [`EbookPdfOptions`] from the current untracked reactive converter UI state.
#[must_use]
pub(crate) fn build_ebook_pdf_options(state: AllToolsUiState) -> EbookPdfOptions {
    let margin_raw = state.ebook_margin_pt.get_untracked();
    let margin = margin_raw
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(54.0)
        .clamp(0.0, 216.0);

    let font_size_raw = state.ebook_font_size.get_untracked();
    let font_size_pt = font_size_raw
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(11.0)
        .clamp(6.0, 48.0);

    let family_raw = state.ebook_font_family.get_untracked();
    let font_family = {
        let trimmed = family_raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    };

    let orientation = if state.ebook_landscape.get_untracked() {
        PageOrientation::Landscape
    } else {
        PageOrientation::Portrait
    };

    EbookPdfOptions {
        paper: state.ebook_paper.get_untracked().to_paper(),
        orientation,
        margins_pt: [margin, margin, margin, margin],
        font_size_pt,
        font_family,
        pages: parse_converter_page_range(&state.ebook_pages.get_untracked()),
    }
}

/// Suggests the most relevant Tool 2 converter tab for a given file path based on its extension.
#[must_use]
pub(crate) fn suggest_converter_mode_for_path(path: &Path) -> ConverterSourceMode {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "djvu" | "djv" => ConverterSourceMode::ConvertDjvu,
        "epub" | "mobi" | "prc" | "fb2" | "xps" | "oxps" | "cbz" | "svg" | "md" | "markdown"
        | "mkd" | "mdown" | "html" | "htm" | "xhtml" => ConverterSourceMode::EbookToPdf,
        _ => ConverterSourceMode::ActivePdf,
    }
}

/// Parses a persisted comma-separated slug list into deduplicated [`ProToolId`]s.
#[must_use]
pub(crate) fn parse_pinned_slugs(raw: Option<&str>) -> Vec<ProToolId> {
    let Some(text) = raw else {
        return ProToolId::DEFAULT_PINNED.to_vec();
    };
    let mut out = Vec::new();
    for token in text.split(',') {
        if let Some(tool) = ProToolId::from_slug(token)
            && !out.contains(&tool)
        {
            out.push(tool);
        }
    }
    out
}

/// Serializes pinned tools into the `settings.toml` string value.
#[must_use]
pub(crate) fn serialize_pinned_slugs(tools: &[ProToolId]) -> String {
    tools
        .iter()
        .map(|t| t.slug())
        .collect::<Vec<_>>()
        .join(",")
}

/// Reads the user's pinned Quick Access tools from live settings.
#[must_use]
pub(crate) fn pinned_tools(live: Live) -> Vec<ProToolId> {
    live.read(|s| parse_pinned_slugs(s.text(PRO_TOOLS_PINNED_KEY)))
}

/// Toggles whether `tool` is pinned to the Quick Access rail and persists to `settings.toml`.
pub(crate) fn toggle_pin(state: AllToolsUiState, tool: ProToolId, live: Live) {
    let mut list = pinned_tools(live);
    if let Some(pos) = list.iter().position(|&t| t == tool) {
        list.remove(pos);
    } else {
        list.push(tool);
    }
    let encoded = serialize_pinned_slugs(&list);
    live.change(|s| s.set_text(PRO_TOOLS_PINNED_KEY, Some(&encoded)));
    state.pinned_rev.update(|r| *r = r.wrapping_add(1));
}

/// Pure filter matching all 30 tools by category, number (`#01`..`#30`), slug, keywords, and
/// caller-supplied `(title, description)` strings (testable outside a reactive NSH runtime).
#[must_use]
pub(crate) fn filter_tools_with(
    query: &str,
    category: Option<ProToolCategory>,
    mut text_for: impl FnMut(ProToolId) -> (String, String),
) -> Vec<ProToolId> {
    let q = query.trim().to_ascii_lowercase();
    ProToolId::ALL
        .into_iter()
        .filter(|&tool| {
            if let Some(cat) = category
                && tool.category() != cat
            {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            let num_plain = tool.number().to_string();
            let num_pad = format!("{:02}", tool.number());
            let num_hash = format!("#{num_pad}");
            let (raw_title, raw_desc) = text_for(tool);
            let title = raw_title.to_ascii_lowercase();
            let desc = raw_desc.to_ascii_lowercase();
            let kw = tool.search_keywords();
            num_plain == q
                || num_pad == q
                || num_hash == q
                || title.contains(&q)
                || desc.contains(&q)
                || kw.contains(&q)
                || tool.slug().contains(&q)
        })
        .collect()
}

/// Filters all 30 tools by optional category and live search query using localized titles.
#[must_use]
pub(crate) fn filter_tools(query: &str, category: Option<ProToolCategory>) -> Vec<ProToolId> {
    filter_tools_with(query, category, |tool| {
        (t!(tool.title_key()), t!(tool.desc_key()))
    })
}

/// Renders the full-window Acrobat-Pro-style All Tools Hub workspace overlay.
pub(crate) fn all_tools_workspace(
    state: AllToolsUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let always = KeyOptions {
        when: nsh_core::keymap::When::Always,
        ..KeyOptions::default()
    };
    on_key_with("escape", always, move |_| {
        if state.active_tool.get_untracked().is_some() {
            state.active_tool.set(None);
            state.banner.set(BannerState::Idle);
        } else {
            state.close();
        }
    });

    view()
        .absolute()
        .inset_0()
        .z_index(28)
        .flex_1()
        .size_full()
        .direction(move || live.read(crate::l10n::direction))
        .bg(move || theme().background)
        .overflow_hidden()
        .child(hub_header_bar(state, panes, live))
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex_row()
                .overflow_hidden()
                .child(hub_left_rail(state, live))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(dynamic(move || {
                            if let Some(tool) = state.active_tool.get() {
                                tool_workspace_frame(state, tool, panes, workspaces, live, run)
                                    .into_element()
                            } else {
                                hub_catalog_grid(state, live).into_element()
                            }
                        })),
                ),
        )
}

fn hub_header_bar(state: AllToolsUiState, panes: Panes, live: Live) -> impl IntoElement {
    view()
        .h(px(54.0))
        .w_full()
        .flex_shrink(0.0)
        .flex_row()
        .items_center()
        .justify_between()
        .px_4()
        .gap_3()
        .bg(move || theme().card)
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .flex_shrink_0()
                .child(when(
                    move || state.active_tool.get().is_some(),
                    move || {
                        button()
                            .accessibility_label(t!("pro_tools.hub.back"))
                            .on_press(move || {
                                state.active_tool.set(None);
                                state.banner.set(BannerState::Idle);
                            })
                            .h(px(30.0))
                            .px_2p5()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().secondary)
                            .hover(|s| s.opacity(0.88))
                            .child(
                                text(format!("< {}", t!("pro_tools.hub.back")))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || theme().secondary_foreground),
                            )
                    },
                ))
                .child(dynamic(move || {
                    let pack = ProToolIconPack::from_live(live);
                    ProToolId::OrganizePages.icon_element_for(pack, 22.0)
                }))
                .child(
                    text(t!("pro_tools.hub.title"))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    view()
                        .px_2()
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(move || theme().secondary)
                        .child(
                            text(ProToolId::ALL.len().to_string())
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(
            view()
                .flex_1()
                .max_w(px(420.0))
                .min_w(px(160.0))
                .child(field(
                    input()
                        .value(move || state.search_query.get())
                        .on_change(move |v: &str| {
                            state.search_query.set(v.to_owned());
                            if !v.trim().is_empty() && state.active_tool.get_untracked().is_some() {
                                state.active_tool.set(None);
                            }
                        })
                        .placeholder(t!("pro_tools.hub.search_placeholder"))
                        .label(t!("pro_tools.hub.search_placeholder")),
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(
                    view()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(move || theme().secondary)
                        .border_1()
                        .border_color(move || theme().border)
                        .child(
                            text(move || {
                                let pane = panes.active();
                                if let Some(path) = pane.tabs.shown_path() {
                                    let name = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("Document.pdf");
                                    let pages = pane.pages.count();
                                    if pages > 0 {
                                        format!("{name} ({pages}p)")
                                    } else {
                                        name.to_owned()
                                    }
                                } else {
                                    t!("pro_tools.hub.no_document")
                                }
                            })
                            .text_size(px(11.5))
                            .number_of_lines(1u32)
                            .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(close_x_button(
                    t!("pro_tools.hub.close"),
                    30.0,
                    14.0,
                    6.0,
                    move || state.close(),
                )),
        )
}

fn hub_left_rail(state: AllToolsUiState, live: Live) -> impl IntoElement {
    let rail_body = view()
        .w_full()
        .p_3()
        .gap_2p5()
        .child(
            text(t!("pro_tools.hub.categories"))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(category_rail_button(state, None, ProToolId::ALL.len()))
        .children(ProToolCategory::ALL.into_iter().map(|cat| {
            let count = ProToolId::ALL
                .into_iter()
                .filter(|t| t.category() == cat)
                .count();
            category_rail_button(state, Some(cat), count)
        }))
        .child(view().h(px(1.0)).w_full().my_1().bg(move || theme().border))
        .child(
            text(t!("pro_tools.hub.pinned"))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().muted_foreground),
        )
        .child(dynamic(move || {
            let _rev = state.pinned_rev.get();
            let icon_pack = ProToolIconPack::from_live(live);
            let pinned = pinned_tools(live);
            view()
                .w_full()
                .gap_1()
                .children(pinned.into_iter().map(|tool| {
                    let is_active = move || state.active_tool.get() == Some(tool);
                    button()
                        .accessibility_label(t!(tool.title_key()))
                        .on_press(move || state.open_tool(tool))
                        .w_full()
                        .h(px(34.0))
                        .px_2()
                        .rounded(px(6.0))
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .bg(move || {
                            if is_active() {
                                theme().sidebar_accent
                            } else {
                                AdaptiveColor::from(transparent_black())
                            }
                        })
                        .hover(|s| s.bg(move || theme().accent))
                        .child(tool.icon_element_for(icon_pack, 18.0))
                        .child(
                            text(t!(tool.title_key()))
                                .flex_1()
                                .min_w(px(0.0))
                                .number_of_lines(1u32)
                                .text_size(px(12.5))
                                .text_color(move || theme().foreground),
                        )
                }))
                .into_element()
        }));

    view()
        .w(px(HUB_RAIL_WIDTH))
        .flex_shrink(0.0)
        .h_full()
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_color(move || theme().border)
        .child(popup_scroll(rail_body).flex_1().min_h(px(0.0)))
}

fn category_rail_button(
    state: AllToolsUiState,
    category: Option<ProToolCategory>,
    count: usize,
) -> impl IntoElement {
    let label = match category {
        Some(cat) => t!(cat.label_key()),
        None => t!("pro_tools.hub.all_categories"),
    };
    let dot_color = category.map(ProToolCategory::accent_hsla);
    let active = move || {
        state.selected_category.get() == category && state.active_tool.get().is_none()
    };

    button()
        .accessibility_label(label.clone())
        .on_press(move || {
            state.selected_category.set(category);
            state.active_tool.set(None);
        })
        .w_full()
        .h(px(34.0))
        .px_2p5()
        .rounded(px(7.0))
        .flex_row()
        .items_center()
        .gap_2()
        .bg(move || {
            if active() {
                theme().sidebar_accent
            } else {
                AdaptiveColor::from(transparent_black())
            }
        })
        .hover(|s| s.bg(move || theme().accent))
        .child(
            view()
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(999.0))
                .flex_shrink_0()
                .bg(move || match dot_color {
                    Some(c) => AdaptiveColor::from(c),
                    None => theme().primary,
                }),
        )
        .child(
            text(label)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1u32)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
        )
        .child(
            text(count.to_string())
                .text_size(px(11.0))
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        )
}

fn hub_catalog_grid(state: AllToolsUiState, live: Live) -> impl IntoElement {
    let grid_body = dynamic(move || {
        let query = state.search_query.get();
        let selected_cat = state.selected_category.get();
        let _pin_rev = state.pinned_rev.get();
        let icon_pack = ProToolIconPack::from_live(live);
        let pinned = pinned_tools(live);
        let filtered = filter_tools(&query, selected_cat);

        if filtered.is_empty() {
            return view()
                .w_full()
                .p_8()
                .items_center()
                .justify_center()
                .child(
                    text(t!("pro_tools.hub.no_results"))
                        .text_size(px(14.0))
                        .text_color(move || theme().muted_foreground),
                )
                .into_element();
        }

        let show_grouped = query.trim().is_empty() && selected_cat.is_none();
        let mut container = view().w_full().p_5().gap_5();

        if show_grouped {
            for cat in ProToolCategory::ALL {
                let items: Vec<ProToolId> = filtered
                    .iter()
                    .copied()
                    .filter(|t| t.category() == cat)
                    .collect();
                if items.is_empty() {
                    continue;
                }
                container = container.child(category_section(
                    state, cat, &items, &pinned, icon_pack, live,
                ));
            }
        } else {
            container = container.child(tool_rows_grid(state, &filtered, &pinned, icon_pack, live));
        }
        container.into_element()
    });

    popup_scroll(grid_body).flex_1().min_h(px(0.0)).w_full()
}

fn category_section(
    state: AllToolsUiState,
    cat: ProToolCategory,
    items: &[ProToolId],
    pinned: &[ProToolId],
    icon_pack: ProToolIconPack,
    live: Live,
) -> impl IntoElement {
    let accent = cat.accent_hsla();
    view()
        .w_full()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    view()
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded(px(3.0))
                        .bg(move || accent),
                )
                .child(
                    text(t!(cat.label_key()))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(format!("({})", items.len()))
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(tool_rows_grid(state, items, pinned, icon_pack, live))
}

fn tool_rows_grid(
    state: AllToolsUiState,
    items: &[ProToolId],
    pinned: &[ProToolId],
    icon_pack: ProToolIconPack,
    live: Live,
) -> impl IntoElement {
    let mut rows = view().w_full().gap_3();
    for chunk in items.chunks(3) {
        let mut row = view().w_full().flex_row().gap_3();
        for &tool in chunk {
            let is_pinned = pinned.contains(&tool);
            row = row.child(tool_card(state, tool, is_pinned, icon_pack, live));
        }
        for _ in chunk.len()..3 {
            row = row.child(view().flex_1().min_w(px(0.0)));
        }
        rows = rows.child(row);
    }
    rows
}

fn tool_card(
    state: AllToolsUiState,
    tool: ProToolId,
    is_pinned: bool,
    icon_pack: ProToolIconPack,
    live: Live,
) -> impl IntoElement {
    let accent = tool.category().accent_hsla();
    let well_bg = tool.category().tint_hsla(0.13);
    let badge_num = format!("#{:02}", tool.number());
    let title = t!(tool.title_key());
    let desc = t!(tool.desc_key());

    view()
        .flex_1()
        .min_w(px(0.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .overflow_hidden()
        .hover(move |s| s.border_color(move || accent))
        .child(view().w_full().h(px(3.0)).bg(move || accent))
        .child(
            view()
                .p_3()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            button()
                                .accessibility_label(title.clone())
                                .on_press(move || state.open_tool(tool))
                                .flex_1()
                                .min_w(px(0.0))
                                .flex_row()
                                .items_center()
                                .gap_2p5()
                                .cursor(Cursor::Pointer)
                                .child(
                                    view()
                                        .w(px(40.0))
                                        .h(px(40.0))
                                        .rounded(px(9.0))
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .bg(move || well_bg)
                                        .child(tool.icon_element_for(icon_pack, 28.0)),
                                )
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            text(badge_num)
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || accent),
                                        )
                                        .child(
                                            text(title.clone())
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .number_of_lines(1u32)
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || theme().foreground),
                                        ),
                                ),
                        )
                        .child(
                            button()
                                .accessibility_label(if is_pinned {
                                    t!("pro_tools.hub.unpin")
                                } else {
                                    t!("pro_tools.hub.pin")
                                })
                                .on_press(move || toggle_pin(state, tool, live))
                                .h(px(24.0))
                                .px_2()
                                .rounded(px(5.0))
                                .items_center()
                                .justify_center()
                                .bg(move || {
                                    if is_pinned {
                                        AdaptiveColor::from(well_bg)
                                    } else {
                                        theme().secondary
                                    }
                                })
                                .hover(|s| s.opacity(0.85))
                                .child(
                                    text(if is_pinned { "Pinned" } else { "Pin" })
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || {
                                            if is_pinned {
                                                AdaptiveColor::from(accent)
                                            } else {
                                                theme().muted_foreground
                                            }
                                        }),
                                ),
                        ),
                )
                .child(
                    button()
                        .accessibility_label(title)
                        .on_press(move || state.open_tool(tool))
                        .w_full()
                        .cursor(Cursor::Pointer)
                        .child(
                            text(desc)
                                .text_size(px(11.8))
                                .number_of_lines(2u32)
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
}

fn tool_workspace_frame(
    state: AllToolsUiState,
    tool: ProToolId,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
    run: impl Fn(CommandId) + Copy + 'static,
) -> impl IntoElement {
    let accent = tool.category().accent_hsla();
    let well_bg = tool.category().tint_hsla(0.14);
    let err_red = Hsla::parse_hex("#dc2626").unwrap_or_default();
    let ok_green = Hsla::parse_hex("#059669").unwrap_or_default();

    let header = view()
        .w_full()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    view()
                        .w(px(46.0))
                        .h(px(46.0))
                        .rounded(px(10.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .bg(move || well_bg)
                        .child(dynamic(move || {
                            let icon_pack = ProToolIconPack::from_live(live);
                            tool.icon_element_for(icon_pack, 32.0)
                        })),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    view()
                                        .px_2()
                                        .py(px(1.5))
                                        .rounded(px(999.0))
                                        .bg(move || accent)
                                        .child(
                                            text(format!("#{:02}", tool.number()))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || AdaptiveColor::from(white())),
                                        ),
                                )
                                .child(
                                    text(t!(tool.title_key()))
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || theme().foreground),
                                )
                                .child(
                                    text(t!(tool.category().label_key()))
                                        .text_size(px(11.5))
                                        .text_color(move || accent),
                                ),
                        )
                        .child(
                            text(t!(tool.desc_key()))
                                .text_size(px(12.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(dynamic(move || {
            let _rev = state.pinned_rev.get();
            let is_pinned = pinned_tools(live).contains(&tool);
            button()
                .accessibility_label(if is_pinned {
                    t!("pro_tools.hub.unpin")
                } else {
                    t!("pro_tools.hub.pin")
                })
                .on_press(move || toggle_pin(state, tool, live))
                .h(px(30.0))
                .px_3()
                .rounded(px(6.0))
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .hover(|s| s.opacity(0.88))
                .child(
                    text(if is_pinned { "Pinned" } else { "Pin to Rail" })
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().secondary_foreground),
                )
                .into_element()
        }));

    let status_banner = when(
        move || !matches!(state.banner.get(), BannerState::Idle),
        move || {
            view()
                .w_full()
                .px_3()
                .py_2()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || match state.banner.get() {
                    BannerState::Working => theme().primary,
                    BannerState::Error(_) => AdaptiveColor::from(err_red),
                    BannerState::Success(_) | BannerState::Idle => AdaptiveColor::from(ok_green),
                })
                .bg(move || theme().card)
                .child(
                    text(move || match state.banner.get() {
                        BannerState::Idle => String::new(),
                        BannerState::Working => t!("pro_tools.hub.working"),
                        BannerState::Success(msg) | BannerState::Error(msg) => msg,
                    })
                    .text_size(px(12.5))
                    .text_color(move || match state.banner.get() {
                        BannerState::Error(_) => AdaptiveColor::from(err_red),
                        _ => theme().foreground,
                    }),
                )
        },
    );

    let panel = all_tools_panels::render_tool_panel(state, tool, panes, workspaces, live, run);

    let body = view()
        .w_full()
        .max_w(px(980.0))
        .p_5()
        .gap_4()
        .child(header)
        .child(status_banner)
        .child(panel);

    popup_scroll(body).flex_1().min_h(px(0.0)).w_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_slugs_round_trip_and_default() {
        assert_eq!(parse_pinned_slugs(None), ProToolId::DEFAULT_PINNED.to_vec());
        let custom = vec![
            ProToolId::CreatePdf,
            ProToolId::BatesNumbering,
            ProToolId::Accessibility,
        ];
        let encoded = serialize_pinned_slugs(&custom);
        assert_eq!(parse_pinned_slugs(Some(&encoded)), custom);
        assert_eq!(parse_pinned_slugs(Some("")), Vec::<ProToolId>::new());
    }

    #[test]
    fn all_34_tools_reachable_across_seven_categories() {
        let no_l10n = |_: ProToolId| (String::new(), String::new());
        let mut total = 0usize;
        for cat in ProToolCategory::ALL {
            let matches = filter_tools_with("", Some(cat), no_l10n);
            assert!(!matches.is_empty(), "category {cat:?} must not be empty");
            total += matches.len();
        }
        assert_eq!(total, 34);
        assert_eq!(
            filter_tools_with("#11", None, no_l10n),
            vec![ProToolId::BatesNumbering]
        );
        assert_eq!(
            filter_tools_with("#32", None, no_l10n),
            vec![ProToolId::ActionWizard]
        );
        assert!(filter_tools_with("pdf/a", None, no_l10n).contains(&ProToolId::PdfStandards));
        assert!(filter_tools_with("wcag", None, no_l10n).contains(&ProToolId::Accessibility));
        assert!(
            filter_tools_with("javascript", None, no_l10n).contains(&ProToolId::JavaScriptTools)
        );
        assert!(filter_tools_with("index", None, no_l10n).contains(&ProToolId::IndexCatalog));
    }

    #[test]
    fn parse_converter_page_range_handles_valid_duplicate_and_invalid_inputs() {
        assert_eq!(parse_converter_page_range(""), None);
        assert_eq!(parse_converter_page_range("   "), None);
        assert_eq!(parse_converter_page_range("1"), Some(vec![0]));
        assert_eq!(parse_converter_page_range("1-3, 5"), Some(vec![0, 1, 2, 4]));
        assert_eq!(
            parse_converter_page_range("5, 2-4, 3, 1-2"),
            Some(vec![0, 1, 2, 3, 4])
        );
        assert_eq!(parse_converter_page_range("5-2"), None);
        assert_eq!(parse_converter_page_range("0"), None);
        assert_eq!(parse_converter_page_range("0-3"), None);
        assert_eq!(parse_converter_page_range("abc, -2, 4-"), None);
        assert_eq!(
            parse_converter_page_range("5-2, abc, 7, 2-3"),
            Some(vec![1, 2, 6])
        );
    }

    #[test]
    fn suggest_converter_mode_matches_extensions() {
        assert_eq!(
            suggest_converter_mode_for_path(Path::new("book.djvu")),
            ConverterSourceMode::ConvertDjvu
        );
        assert_eq!(
            suggest_converter_mode_for_path(Path::new("scan.DJV")),
            ConverterSourceMode::ConvertDjvu
        );
        for name in [
            "novel.epub",
            "guide.mobi",
            "legacy.prc",
            "fiction.fb2",
            "report.xps",
            "report.oxps",
            "comic.cbz",
            "diagram.svg",
            "notes.md",
            "page.html",
            "page.htm",
        ] {
            assert_eq!(
                suggest_converter_mode_for_path(Path::new(name)),
                ConverterSourceMode::EbookToPdf,
                "expected EbookToPdf for {name}"
            );
        }
        assert_eq!(
            suggest_converter_mode_for_path(Path::new("document.pdf")),
            ConverterSourceMode::ActivePdf
        );
        assert_eq!(
            suggest_converter_mode_for_path(Path::new("notes.txt")),
            ConverterSourceMode::ActivePdf
        );
    }

    #[test]
    fn djvu_mask_choice_and_ebook_paper_choice_map_correctly() {
        assert_eq!(DjvuMaskChoice::Auto.to_option(), None);
        assert_eq!(DjvuMaskChoice::Jbig2.to_option(), Some(MaskCodec::Jbig2));
        assert_eq!(
            DjvuMaskChoice::CcittG4.to_option(),
            Some(MaskCodec::CcittG4)
        );
        assert_eq!(DjvuMaskChoice::Flate.to_option(), Some(MaskCodec::Flate));

        assert_eq!(EbookPaperChoice::A4.to_paper(), PdfPaperSize::A4);
        assert_eq!(EbookPaperChoice::Letter.to_paper(), PdfPaperSize::Letter);
        assert_eq!(EbookPaperChoice::Legal.to_paper(), PdfPaperSize::Legal);
        assert_eq!(EbookPaperChoice::A3.to_paper(), PdfPaperSize::A3);
        assert_eq!(
            EbookPaperChoice::A5.to_paper(),
            PdfPaperSize::Custom {
                width_pt: 419.53,
                height_pt: 595.28,
            }
        );
        assert_eq!(EbookPaperChoice::A5.label(), "A5");
    }

    #[test]
    fn all_tools_ui_state_converter_defaults_and_option_builders() {
        use std::time::Duration;

        #[component]
        fn Probe() -> impl IntoElement {
            let state = AllToolsUiState::new();
            let djvu_opts = build_djvu_convert_options(state, None);
            let ebook_opts = build_ebook_pdf_options(state);
            let summary = format!(
                "mode={:?} fmt={:?} epub={:?} preset={:?} ocr={:?} paper={:?} orient={:?} font={:.0}",
                state.converter_mode.get_untracked(),
                djvu_opts.format,
                djvu_opts.epub_layout,
                djvu_opts.preset,
                djvu_opts.ocr_mode,
                ebook_opts.paper,
                ebook_opts.orientation,
                ebook_opts.font_size_pt,
            );
            view().w(px(320.0)).h(px(120.0)).child(text(summary))
        }

        let root = nsh_core::element::Root::of::<Probe>();
        let mut config = nsh_engine::EngineConfig::new(root);
        config.viewport = nsh_core::geometry::size(
            nsh_core::geometry::px(360.0),
            nsh_core::geometry::px(160.0),
        );
        let mut app = nsh_testing::Headless::start(config).expect("headless runtime starts");
        app.wait_for_within(
            "text:mode=ActivePdf fmt=Pdf epub=Fixed preset=Balanced ocr=Off paper=A4 orient=Portrait font=11",
            Duration::from_secs(3),
        )
        .expect("AllToolsUiState default converter values match spec");
    }
}
