//! Registry and embedded full-color SVG icons for all 34 EcclesiaPDF Pro Tools (`[1..=34]`).
//!
//! Embeds all four switchable vector icon packs selectable in Settings (`pro_tools_icon_pack`):
//! - [`ProToolIconPack::EcclesiaModel`] (Default): Ecclesia Model Icons
//!   (`assets/pro_tools_model/`).
//! - [`ProToolIconPack::StudioFaceted`]: Studio Faceted solid vector icons
//!   (`assets/pro_tools_faceted/`).
//! - [`ProToolIconPack::EcclesiaV2`]: Razor-sharp EcclesiaPDF v2 category-colored icons
//!   (`assets/pro_tools_v2/`).
//! - [`ProToolIconPack::EcclesiaV1`]: Original EcclesiaPDF v1 (Set A) gradient vector icons
//!   (`assets/pro_tools/`).

use std::sync::OnceLock;

use base64::Engine as _;
use nsh_core::prelude::*;

use crate::settings::{Live, Settings};

/// `settings.toml` key selecting which embedded Pro Tools vector icon pack is displayed.
pub(crate) const PRO_TOOLS_ICON_PACK: &str = "pro_tools_icon_pack";

/// Total number of Pro Tools (`1..=34`).
const TOOL_COUNT: usize = 34;

/// Total number of embedded switchable Pro Tools icon packs.
const PACK_COUNT: usize = 4;

/// Switchable vector icon packs for the 34 Pro Tools in the All Tools Hub and quick rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum ProToolIconPack {
    /// Ecclesia Model Icons (default).
    #[default]
    EcclesiaModel,
    /// Studio Faceted solid vector icons.
    StudioFaceted,
    /// Sharp EcclesiaPDF v2 category-colored vector icons.
    EcclesiaV2,
    /// Original EcclesiaPDF v1 (Set A) rounded gradient vector icons.
    EcclesiaV1,
}

impl ProToolIconPack {
    /// All four selectable icon packs in Settings display order.
    pub(crate) const ALL: [Self; PACK_COUNT] = [
        Self::EcclesiaModel,
        Self::StudioFaceted,
        Self::EcclesiaV2,
        Self::EcclesiaV1,
    ];

    /// Parses a persisted `pro_tools_icon_pack` value (unknown or absent defaults to `EcclesiaModel`).
    #[must_use]
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("studio_faceted" | "studio-faceted" | "faceted") => Self::StudioFaceted,
            Some("ecclesia_v2" | "ecclesia-v2" | "v2") => Self::EcclesiaV2,
            Some("ecclesia_v1" | "ecclesia-v1" | "v1" | "set_a") => Self::EcclesiaV1,
            _ => Self::EcclesiaModel,
        }
    }

    /// Reads the configured icon pack from [`Settings`].
    #[must_use]
    pub(crate) fn from_settings(settings: &Settings) -> Self {
        Self::parse(settings.text(PRO_TOOLS_ICON_PACK))
    }

    /// Reads the configured icon pack reactively from [`Live`] settings.
    #[must_use]
    pub(crate) fn from_live(live: Live) -> Self {
        live.read(Self::from_settings)
    }

    /// Persisted `settings.toml` string value (`None` clears to default `EcclesiaModel`).
    #[must_use]
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::EcclesiaModel => None,
            Self::StudioFaceted => Some("studio_faceted"),
            Self::EcclesiaV2 => Some("ecclesia_v2"),
            Self::EcclesiaV1 => Some("ecclesia_v1"),
        }
    }

    /// Localization key for the Settings segmented selector.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::EcclesiaModel => "settings.pro_tools_icon_pack.ecclesia_model",
            Self::StudioFaceted => "settings.pro_tools_icon_pack.studio_faceted",
            Self::EcclesiaV2 => "settings.pro_tools_icon_pack.ecclesia_v2",
            Self::EcclesiaV1 => "settings.pro_tools_icon_pack.ecclesia_v1",
        }
    }

    /// Zero-based pack slot (`0..4`) for the URI cache.
    #[must_use]
    const fn cache_slot(self) -> usize {
        match self {
            Self::EcclesiaModel => 0,
            Self::StudioFaceted => 1,
            Self::EcclesiaV2 => 2,
            Self::EcclesiaV1 => 3,
        }
    }
}

/// One of the seven tool categories in the All Tools Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ProToolCategory {
    /// Category A (`#DC2626`): Create, Export, Combine, and Portfolio.
    CreateConvert,
    /// Category B (`#2563EB`): Edit text/images, links, crop, overlays, Bates, attachments, threads.
    EditPdf,
    /// Category C (`#059669`): Organize pages, scan enhancement, and OCR text recognition.
    OrganizeScanOcr,
    /// Category D (`#7C3AED`): Fill & Sign, Prepare Form, Form Data, Certificates, and Local E-Sign.
    FormsSignatures,
    /// Category E (`#B91C1C`): Protect/Encrypt, Redact & Sanitize, Optimize, and PDF/A & PDF/X Standards.
    ProtectOptimize,
    /// Category F (`#0284C7`): Comment & Markup, Compare, Measure, Print Production, and Accessibility.
    ReviewPrintA11y,
    /// Category G (`#D97706`): Create Custom Tool, Action Wizard, Index, and JavaScript.
    Customize,
}

impl ProToolCategory {
    /// All seven categories in All Tools Hub display order.
    pub(crate) const ALL: [Self; 7] = [
        Self::CreateConvert,
        Self::EditPdf,
        Self::OrganizeScanOcr,
        Self::FormsSignatures,
        Self::ProtectOptimize,
        Self::ReviewPrintA11y,
        Self::Customize,
    ];

    /// Localization key for the category filter chip and section header.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::CreateConvert => "pro_tools.cat.create_convert",
            Self::EditPdf => "pro_tools.cat.edit_pdf",
            Self::OrganizeScanOcr => "pro_tools.cat.organize_scan_ocr",
            Self::FormsSignatures => "pro_tools.cat.forms_signatures",
            Self::ProtectOptimize => "pro_tools.cat.protect_optimize",
            Self::ReviewPrintA11y => "pro_tools.cat.review_print_a11y",
            Self::Customize => "pro_tools.cat.customize",
        }
    }

    /// Primary hex accent color for category badges and highlights.
    #[must_use]
    pub(crate) const fn accent_hex(self) -> &'static str {
        match self {
            Self::CreateConvert => "#dc2626",
            Self::EditPdf => "#2563eb",
            Self::OrganizeScanOcr => "#059669",
            Self::FormsSignatures => "#7c3aed",
            Self::ProtectOptimize => "#b91c1c",
            Self::ReviewPrintA11y => "#0284c7",
            Self::Customize => "#d97706",
        }
    }

    /// Accent color parsed as [`Hsla`].
    #[must_use]
    pub(crate) fn accent_hsla(self) -> Hsla {
        Hsla::parse_hex(self.accent_hex()).unwrap_or_default()
    }

    /// Soft translucent category wash suitable for icon wells and active filter pills.
    #[must_use]
    pub(crate) fn tint_hsla(self, alpha: f32) -> Hsla {
        let mut c = self.accent_hsla();
        c.a = alpha;
        c
    }
}

/// Identifier for each of the 34 professional tools in the EcclesiaPDF All Tools Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum ProToolId {
    /// Tool 1: Create PDF (blank, text/Markdown/HTML, clipboard, multi-file).
    CreatePdf = 1,
    /// Tool 2: Export / Convert PDF (DOCX, XLSX, PPTX, RTF, HTML, TXT, MD, PNG/JPEG/TIFF).
    ExportPdf = 2,
    /// Tool 3: Combine Files (staged multi-file merge, page ranges, auto-bookmarks).
    CombineFiles = 3,
    /// Tool 4: PDF Portfolio (create, list, extract, remove embedded portfolio items).
    PdfPortfolio = 4,
    /// Tool 5: Edit Text & Images (interactive text-block editor & image transform/replace).
    EditPdf = 5,
    /// Tool 6: Add / Edit Links & Auto-Detect URLs.
    EditLinks = 6,
    /// Tool 7: Crop Pages & Set Page Boxes (Media/Crop/Bleed/Trim/Art + Scale).
    CropBoxes = 7,
    /// Tool 8: Header & Footer (6-zone templates, shrink-to-fit, remove).
    HeaderFooter = 8,
    /// Tool 9: Watermark (text & image watermarks, opacity/angle/layer, remove).
    Watermark = 9,
    /// Tool 10: Page Background (solid color or image background, remove).
    Background = 10,
    /// Tool 11: Bates Numbering (single & multi-file batch Bates, remove).
    BatesNumbering = 11,
    /// Tool 12: Attach Files Manager (add, list, extract, remove embedded attachments).
    Attachments = 12,
    /// Tool 13: Article Threads (create, inspect, delete reading flow beads).
    ArticleThreads = 13,
    /// Tool 14: Organize Pages (full-workspace Page Organizer, Replace Pages & Split by MB).
    OrganizePages = 14,
    /// Tool 15: Scan & Enhance PDF (deskew, despeckle, background cleanup, shadow removal).
    EnhanceScans = 15,
    /// Tool 16: Recognize Text / OCR (searchable vs editable mode, batch queue, suspect reviewer).
    RecognizeText = 16,
    /// Tool 17: Fill & Sign (flat-page text, checkmark, cross, circle, initials, signature).
    FillSign = 17,
    /// Tool 18: Prepare Form (auto-detect fields, add/edit/align/tab-order AcroForm widgets).
    PrepareForm = 18,
    /// Tool 19: Form Data Management (Import/Export FDF/XFDF/CSV/JSON, Batch Merge to CSV).
    FormData = 19,
    /// Tool 20: Certificates & Digital Signatures (Digital IDs, PKCS#12/PAdES signing, verify).
    Certificates = 20,
    /// Tool 21: Local E-Sign Request Package (offline `.exsign` multi-signer envelopes & audit).
    RequestEsign = 21,
    /// Tool 22: Protect / Encrypt PDF (AES-256 passwords, permissions, policy presets).
    ProtectPdf = 22,
    /// Tool 23: Redact & Sanitize PDF (pattern presets, overlay text, Hidden Info inspector).
    RedactPdf = 23,
    /// Tool 24: Optimize PDF & Audit Space Usage (visual breakdown bar & granular optimizer).
    OptimizePdf = 24,
    /// Tool 25: Save as Standards (PDF/A-2b archival & PDF/X-4 print conversion).
    PdfStandards = 25,
    /// Tool 26: Comment & Markup (switches to Annotate mode / annotations tools & list).
    CommentMarkup = 26,
    /// Tool 27: Compare Files (side-by-side visual + text diff viewer & report export).
    CompareFiles = 27,
    /// Tool 28: Measure Tool (calibrated distance/perimeter/area/angle, ortho/snap, scale).
    MeasureTool = 28,
    /// Tool 29: Print Production (CMYK/TAC Output Preview, Preflight Fixups, Printer Marks).
    PrintProduction = 29,
    /// Tool 30: Accessibility / PDF-UA (WCAG/PDF-UA check, Autotag, Lang/Title, Alt-Text, Reading Order).
    Accessibility = 30,
    /// Tool 31: Create Custom Tool (named custom tool sets grouping any subset of Tools 1-34).
    CreateCustomTool = 31,
    /// Tool 32: Action Wizard (multi-step batch PDF processing pipelines & presets).
    ActionWizard = 32,
    /// Tool 33: Index (portable multi-PDF full-text catalog indexer & instant search).
    IndexCatalog = 33,
    /// Tool 34: JavaScript (document-level scripts, lifecycle triggers, validator & stripper).
    JavaScriptTools = 34,
}

macro_rules! embed_pack {
    ($dir:literal) => {
        [
            include_bytes!(concat!("../assets/", $dir, "/01-create-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/02-export-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/03-combine-files.svg")),
            include_bytes!(concat!("../assets/", $dir, "/04-pdf-portfolio.svg")),
            include_bytes!(concat!("../assets/", $dir, "/05-edit-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/06-edit-links.svg")),
            include_bytes!(concat!("../assets/", $dir, "/07-crop-boxes.svg")),
            include_bytes!(concat!("../assets/", $dir, "/08-header-footer.svg")),
            include_bytes!(concat!("../assets/", $dir, "/09-watermark.svg")),
            include_bytes!(concat!("../assets/", $dir, "/10-background.svg")),
            include_bytes!(concat!("../assets/", $dir, "/11-bates-numbering.svg")),
            include_bytes!(concat!("../assets/", $dir, "/12-attachments.svg")),
            include_bytes!(concat!("../assets/", $dir, "/13-article-threads.svg")),
            include_bytes!(concat!("../assets/", $dir, "/14-organize-pages.svg")),
            include_bytes!(concat!("../assets/", $dir, "/15-enhance-scans.svg")),
            include_bytes!(concat!("../assets/", $dir, "/16-recognize-text.svg")),
            include_bytes!(concat!("../assets/", $dir, "/17-fill-sign.svg")),
            include_bytes!(concat!("../assets/", $dir, "/18-prepare-form.svg")),
            include_bytes!(concat!("../assets/", $dir, "/19-form-data.svg")),
            include_bytes!(concat!("../assets/", $dir, "/20-certificates.svg")),
            include_bytes!(concat!("../assets/", $dir, "/21-request-esign.svg")),
            include_bytes!(concat!("../assets/", $dir, "/22-protect-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/23-redact-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/24-optimize-pdf.svg")),
            include_bytes!(concat!("../assets/", $dir, "/25-pdf-standards.svg")),
            include_bytes!(concat!("../assets/", $dir, "/26-comment-markup.svg")),
            include_bytes!(concat!("../assets/", $dir, "/27-compare-files.svg")),
            include_bytes!(concat!("../assets/", $dir, "/28-measure-tool.svg")),
            include_bytes!(concat!("../assets/", $dir, "/29-print-production.svg")),
            include_bytes!(concat!("../assets/", $dir, "/30-accessibility.svg")),
            include_bytes!(concat!("../assets/", $dir, "/31-custom-tool.svg")),
            include_bytes!(concat!("../assets/", $dir, "/32-action-wizard.svg")),
            include_bytes!(concat!("../assets/", $dir, "/33-index.svg")),
            include_bytes!(concat!("../assets/", $dir, "/34-javascript.svg")),
        ]
    };
}

const PACK_ECCLESIA_MODEL: [&[u8]; TOOL_COUNT] = embed_pack!("pro_tools_model");
const PACK_STUDIO_FACETED: [&[u8]; TOOL_COUNT] = embed_pack!("pro_tools_faceted");
const PACK_ECCLESIA_V2: [&[u8]; TOOL_COUNT] = embed_pack!("pro_tools_v2");
const PACK_ECCLESIA_V1: [&[u8]; TOOL_COUNT] = embed_pack!("pro_tools");

impl ProToolId {
    /// All 34 Pro Tools in canonical order (`1..=34`).
    pub(crate) const ALL: [Self; TOOL_COUNT] = [
        Self::CreatePdf,
        Self::ExportPdf,
        Self::CombineFiles,
        Self::PdfPortfolio,
        Self::EditPdf,
        Self::EditLinks,
        Self::CropBoxes,
        Self::HeaderFooter,
        Self::Watermark,
        Self::Background,
        Self::BatesNumbering,
        Self::Attachments,
        Self::ArticleThreads,
        Self::OrganizePages,
        Self::EnhanceScans,
        Self::RecognizeText,
        Self::FillSign,
        Self::PrepareForm,
        Self::FormData,
        Self::Certificates,
        Self::RequestEsign,
        Self::ProtectPdf,
        Self::RedactPdf,
        Self::OptimizePdf,
        Self::PdfStandards,
        Self::CommentMarkup,
        Self::CompareFiles,
        Self::MeasureTool,
        Self::PrintProduction,
        Self::Accessibility,
        Self::CreateCustomTool,
        Self::ActionWizard,
        Self::IndexCatalog,
        Self::JavaScriptTools,
    ];

    /// Default tools pinned to the Quick Access rail for first-time users.
    pub(crate) const DEFAULT_PINNED: [Self; 6] = [
        Self::CreatePdf,
        Self::EditPdf,
        Self::OrganizePages,
        Self::FillSign,
        Self::RedactPdf,
        Self::ActionWizard,
    ];

    /// 1-based canonical tool number (`1..=34`).
    #[must_use]
    pub(crate) const fn number(self) -> u8 {
        self as u8
    }

    /// 0-based index (`0..34`).
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        (self as usize) - 1
    }

    /// Looks up a [`ProToolId`] by its 1-based canonical tool number (`1..=34`).
    #[must_use]
    pub(crate) fn from_number(num: u8) -> Option<Self> {
        let idx = usize::from(num).checked_sub(1)?;
        Self::ALL.get(idx).copied()
    }

    /// Stable slug used to persist pinned tools in `settings.toml`.
    #[must_use]
    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::CreatePdf => "create_pdf",
            Self::ExportPdf => "export_pdf",
            Self::CombineFiles => "combine_files",
            Self::PdfPortfolio => "pdf_portfolio",
            Self::EditPdf => "edit_pdf",
            Self::EditLinks => "edit_links",
            Self::CropBoxes => "crop_boxes",
            Self::HeaderFooter => "header_footer",
            Self::Watermark => "watermark",
            Self::Background => "background",
            Self::BatesNumbering => "bates_numbering",
            Self::Attachments => "attachments",
            Self::ArticleThreads => "article_threads",
            Self::OrganizePages => "organize_pages",
            Self::EnhanceScans => "enhance_scans",
            Self::RecognizeText => "recognize_text",
            Self::FillSign => "fill_sign",
            Self::PrepareForm => "prepare_form",
            Self::FormData => "form_data",
            Self::Certificates => "certificates",
            Self::RequestEsign => "request_esign",
            Self::ProtectPdf => "protect_pdf",
            Self::RedactPdf => "redact_pdf",
            Self::OptimizePdf => "optimize_pdf",
            Self::PdfStandards => "pdf_standards",
            Self::CommentMarkup => "comment_markup",
            Self::CompareFiles => "compare_files",
            Self::MeasureTool => "measure_tool",
            Self::PrintProduction => "print_production",
            Self::Accessibility => "accessibility",
            Self::CreateCustomTool => "create_custom_tool",
            Self::ActionWizard => "action_wizard",
            Self::IndexCatalog => "index_catalog",
            Self::JavaScriptTools => "javascript_tools",
        }
    }

    /// Parses a persisted slug back into a [`ProToolId`].
    #[must_use]
    pub(crate) fn from_slug(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|tool| tool.slug() == norm)
    }

    /// Category this tool belongs to.
    #[must_use]
    pub(crate) const fn category(self) -> ProToolCategory {
        match self {
            Self::CreatePdf | Self::ExportPdf | Self::CombineFiles | Self::PdfPortfolio => {
                ProToolCategory::CreateConvert
            }
            Self::EditPdf
            | Self::EditLinks
            | Self::CropBoxes
            | Self::HeaderFooter
            | Self::Watermark
            | Self::Background
            | Self::BatesNumbering
            | Self::Attachments
            | Self::ArticleThreads => ProToolCategory::EditPdf,
            Self::OrganizePages | Self::EnhanceScans | Self::RecognizeText => {
                ProToolCategory::OrganizeScanOcr
            }
            Self::FillSign
            | Self::PrepareForm
            | Self::FormData
            | Self::Certificates
            | Self::RequestEsign => ProToolCategory::FormsSignatures,
            Self::ProtectPdf | Self::RedactPdf | Self::OptimizePdf | Self::PdfStandards => {
                ProToolCategory::ProtectOptimize
            }
            Self::CommentMarkup
            | Self::CompareFiles
            | Self::MeasureTool
            | Self::PrintProduction
            | Self::Accessibility => ProToolCategory::ReviewPrintA11y,
            Self::CreateCustomTool
            | Self::ActionWizard
            | Self::IndexCatalog
            | Self::JavaScriptTools => ProToolCategory::Customize,
        }
    }

    /// Localization key for the tool's title.
    #[must_use]
    pub(crate) const fn title_key(self) -> &'static str {
        match self {
            Self::CreatePdf => "pro_tools.tool.01.title",
            Self::ExportPdf => "pro_tools.tool.02.title",
            Self::CombineFiles => "pro_tools.tool.03.title",
            Self::PdfPortfolio => "pro_tools.tool.04.title",
            Self::EditPdf => "pro_tools.tool.05.title",
            Self::EditLinks => "pro_tools.tool.06.title",
            Self::CropBoxes => "pro_tools.tool.07.title",
            Self::HeaderFooter => "pro_tools.tool.08.title",
            Self::Watermark => "pro_tools.tool.09.title",
            Self::Background => "pro_tools.tool.10.title",
            Self::BatesNumbering => "pro_tools.tool.11.title",
            Self::Attachments => "pro_tools.tool.12.title",
            Self::ArticleThreads => "pro_tools.tool.13.title",
            Self::OrganizePages => "pro_tools.tool.14.title",
            Self::EnhanceScans => "pro_tools.tool.15.title",
            Self::RecognizeText => "pro_tools.tool.16.title",
            Self::FillSign => "pro_tools.tool.17.title",
            Self::PrepareForm => "pro_tools.tool.18.title",
            Self::FormData => "pro_tools.tool.19.title",
            Self::Certificates => "pro_tools.tool.20.title",
            Self::RequestEsign => "pro_tools.tool.21.title",
            Self::ProtectPdf => "pro_tools.tool.22.title",
            Self::RedactPdf => "pro_tools.tool.23.title",
            Self::OptimizePdf => "pro_tools.tool.24.title",
            Self::PdfStandards => "pro_tools.tool.25.title",
            Self::CommentMarkup => "pro_tools.tool.26.title",
            Self::CompareFiles => "pro_tools.tool.27.title",
            Self::MeasureTool => "pro_tools.tool.28.title",
            Self::PrintProduction => "pro_tools.tool.29.title",
            Self::Accessibility => "pro_tools.tool.30.title",
            Self::CreateCustomTool => "pro_tools.tool.31.title",
            Self::ActionWizard => "pro_tools.tool.32.title",
            Self::IndexCatalog => "pro_tools.tool.33.title",
            Self::JavaScriptTools => "pro_tools.tool.34.title",
        }
    }

    /// Localization key for the tool's short card description.
    #[must_use]
    pub(crate) const fn desc_key(self) -> &'static str {
        match self {
            Self::CreatePdf => "pro_tools.tool.01.desc",
            Self::ExportPdf => "pro_tools.tool.02.desc",
            Self::CombineFiles => "pro_tools.tool.03.desc",
            Self::PdfPortfolio => "pro_tools.tool.04.desc",
            Self::EditPdf => "pro_tools.tool.05.desc",
            Self::EditLinks => "pro_tools.tool.06.desc",
            Self::CropBoxes => "pro_tools.tool.07.desc",
            Self::HeaderFooter => "pro_tools.tool.08.desc",
            Self::Watermark => "pro_tools.tool.09.desc",
            Self::Background => "pro_tools.tool.10.desc",
            Self::BatesNumbering => "pro_tools.tool.11.desc",
            Self::Attachments => "pro_tools.tool.12.desc",
            Self::ArticleThreads => "pro_tools.tool.13.desc",
            Self::OrganizePages => "pro_tools.tool.14.desc",
            Self::EnhanceScans => "pro_tools.tool.15.desc",
            Self::RecognizeText => "pro_tools.tool.16.desc",
            Self::FillSign => "pro_tools.tool.17.desc",
            Self::PrepareForm => "pro_tools.tool.18.desc",
            Self::FormData => "pro_tools.tool.19.desc",
            Self::Certificates => "pro_tools.tool.20.desc",
            Self::RequestEsign => "pro_tools.tool.21.desc",
            Self::ProtectPdf => "pro_tools.tool.22.desc",
            Self::RedactPdf => "pro_tools.tool.23.desc",
            Self::OptimizePdf => "pro_tools.tool.24.desc",
            Self::PdfStandards => "pro_tools.tool.25.desc",
            Self::CommentMarkup => "pro_tools.tool.26.desc",
            Self::CompareFiles => "pro_tools.tool.27.desc",
            Self::MeasureTool => "pro_tools.tool.28.desc",
            Self::PrintProduction => "pro_tools.tool.29.desc",
            Self::Accessibility => "pro_tools.tool.30.desc",
            Self::CreateCustomTool => "pro_tools.tool.31.desc",
            Self::ActionWizard => "pro_tools.tool.32.desc",
            Self::IndexCatalog => "pro_tools.tool.33.desc",
            Self::JavaScriptTools => "pro_tools.tool.34.desc",
        }
    }

    /// English search keywords to make live Hub search forgiving and fast.
    #[must_use]
    pub(crate) const fn search_keywords(self) -> &'static str {
        match self {
            Self::CreatePdf => "create new blank markdown html clipboard images pdf",
            Self::ExportPdf => {
                "export convert docx word xlsx excel pptx powerpoint rtf html txt markdown png jpeg tiff"
            }
            Self::CombineFiles => "combine merge join stitch append ranges bookmarks multi",
            Self::PdfPortfolio => "portfolio package collection bundle embedded files",
            Self::EditPdf => "edit text images replace rotate flip crop block content",
            Self::EditLinks => "link hyperlink url uri auto detect goto page",
            Self::CropBoxes => "crop page boxes media trim bleed art scale resize margins",
            Self::HeaderFooter => "header footer page number date template shrink",
            Self::Watermark => "watermark stamp confidential draft diagonal opacity image",
            Self::Background => "background color tint backdrop wallpaper image",
            Self::BatesNumbering => "bates numbering legal discovery prefix suffix batch serial",
            Self::Attachments => "attach attachment embedded file paperclip extract",
            Self::ArticleThreads => "article threads beads reading flow columns magazine",
            Self::OrganizePages => {
                "organize pages reorder split mb replace rotate delete extract thumbnails"
            }
            Self::EnhanceScans => "scan enhance deskew despeckle shadow cleanup contrast",
            Self::RecognizeText => "ocr recognize text searchable editable suspect batch",
            Self::FillSign => "fill sign checkmark cross circle initials signature stamp",
            Self::PrepareForm => {
                "prepare form acroform fields auto detect checkbox radio dropdown tab order"
            }
            Self::FormData => "form data fdf xfdf csv json import export merge spreadsheet",
            Self::Certificates => "certificate digital signature pkcs12 pades id trust verify",
            Self::RequestEsign => "esign request envelope exsign multi signer audit offline",
            Self::ProtectPdf => "protect encrypt password aes256 permissions security lock decrypt",
            Self::RedactPdf => "redact sanitize ssn email phone credit card hidden info scrub",
            Self::OptimizePdf => "optimize compress shrink space usage audit size reduce",
            Self::PdfStandards => "standards pdf/a pdfa pdf/x pdfx archival iso compliance",
            Self::CommentMarkup => "comment markup annotate highlight sticky note review",
            Self::CompareFiles => "compare diff side by side visual text changes report",
            Self::MeasureTool => "measure distance perimeter area angle ruler scale ortho snap",
            Self::PrintProduction => {
                "print production cmyk tac output preview preflight fixup marks hairline"
            }
            Self::Accessibility => {
                "accessibility wcag pdf/ua pdfua autotag alt text reading order lang title"
            }
            Self::CreateCustomTool => "custom tool set bundle group preset toolbar customize",
            Self::ActionWizard => "action wizard batch automate pipeline workflow macro sequence",
            Self::IndexCatalog => "index catalog full text search folder multi pdf inverted",
            Self::JavaScriptTools => {
                "javascript js script openaction trigger document actions validate strip"
            }
        }
    }

    /// Raw UTF-8 SVG bytes for this tool in the specified [`ProToolIconPack`].
    #[must_use]
    pub(crate) const fn svg_bytes_for(self, pack: ProToolIconPack) -> &'static [u8] {
        let idx = self.index();
        match pack {
            ProToolIconPack::EcclesiaModel => PACK_ECCLESIA_MODEL[idx],
            ProToolIconPack::StudioFaceted => PACK_STUDIO_FACETED[idx],
            ProToolIconPack::EcclesiaV2 => PACK_ECCLESIA_V2[idx],
            ProToolIconPack::EcclesiaV1 => PACK_ECCLESIA_V1[idx],
        }
    }

    /// Lazily cached `data:image/svg+xml;base64,...` URI for this tool in `pack`.
    #[must_use]
    pub(crate) fn icon_uri_for(self, pack: ProToolIconPack) -> String {
        static CACHE: [OnceLock<String>; PACK_COUNT * TOOL_COUNT] =
            [const { OnceLock::new() }; PACK_COUNT * TOOL_COUNT];
        let slot = pack.cache_slot() * TOOL_COUNT + self.index();
        CACHE[slot]
            .get_or_init(|| {
                format!(
                    "data:image/svg+xml;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(self.svg_bytes_for(pack))
                )
            })
            .clone()
    }

    /// Renders this tool's full-color custom vector SVG from `pack` at `size` points square.
    #[must_use]
    pub(crate) fn icon_element_for(self, pack: ProToolIconPack, size: f32) -> AnyElement {
        image(self.icon_uri_for(pack))
            .w(px(size))
            .h(px(size))
            .flex_shrink(0.0)
            .object_fit(ResizeMode::Contain)
            .accessibility_elements_hidden(true)
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_34_tools_across_all_4_packs_rasterize_cleanly() {
        assert_eq!(ProToolId::ALL.len(), 34);
        assert_eq!(ProToolIconPack::ALL.len(), 4);
        assert_eq!(ProToolIconPack::parse(None), ProToolIconPack::EcclesiaModel);
        assert_eq!(
            ProToolIconPack::parse(Some("studio_faceted")),
            ProToolIconPack::StudioFaceted
        );
        assert_eq!(
            ProToolIconPack::parse(Some("ecclesia_v2")),
            ProToolIconPack::EcclesiaV2
        );
        assert_eq!(
            ProToolIconPack::parse(Some("ecclesia_v1")),
            ProToolIconPack::EcclesiaV1
        );

        for (idx, tool) in ProToolId::ALL.into_iter().enumerate() {
            assert_eq!(tool.number() as usize, idx + 1);
            assert_eq!(tool.index(), idx);
            assert_eq!(ProToolId::from_number(tool.number()), Some(tool));
            assert_eq!(ProToolId::from_slug(tool.slug()), Some(tool));

            for pack in ProToolIconPack::ALL {
                let bytes = tool.svg_bytes_for(pack);
                let xml = std::str::from_utf8(bytes).expect("valid UTF-8 SVG");
                assert!(
                    xml.trim_start().starts_with("<svg ") && xml.trim_end().ends_with("</svg>"),
                    "malformed SVG wrapper for {tool:?} in {pack:?}"
                );
                assert!(
                    !xml.contains("currentColor"),
                    "standalone SVG must not contain currentColor: {tool:?} in {pack:?}"
                );
                assert!(
                    !xml.contains("<text"),
                    "pure-vector SVG must not depend on <text> fonts: {tool:?} in {pack:?}"
                );
                assert!(
                    !xml.contains('\u{2014}'),
                    "SVG must not contain em dash: {tool:?} in {pack:?}"
                );

                let uri = tool.icon_uri_for(pack);
                assert!(uri.starts_with("data:image/svg+xml;base64,"));

                let raster = nsh_core::svg::rasterize(bytes, 48).unwrap_or_else(|err| {
                    panic!("failed to rasterize {tool:?} in {pack:?}: {err}")
                });
                assert!(raster.width > 0 && raster.height > 0);
                assert!(
                    raster.pixels.iter().skip(3).step_by(4).any(|&a| a > 128),
                    "rasterized SVG for {tool:?} in {pack:?} produced blank output"
                );
            }
        }
    }
}
