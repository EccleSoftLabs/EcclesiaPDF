//! Dictionary & Study UI settings keys, style enums, typography helpers, and storage paths.

use std::path::PathBuf;

use ecclesia_features::dictionary::BOOKMARKS_FILE_NAME;

use crate::settings::{self, Settings};

/// `settings.toml` key selecting one of the 3 Dictionary & Study visual prototypes.
pub(crate) const DICTIONARY_STYLE: &str = "dictionary_style";

/// `settings.toml` key for the dictionary display font family (empty = theme default).
pub(crate) const DICTIONARY_FONT_FAMILY: &str = "dictionary_font_family";

/// `settings.toml` key for the dictionary body font size in logical pixels.
pub(crate) const DICTIONARY_FONT_SIZE: &str = "dictionary_font_size";

/// `settings.toml` key for dictionary line spacing multiplier (`1.15..=2.20`).
pub(crate) const DICTIONARY_LINE_SPACING: &str = "dictionary_line_spacing";

/// `settings.toml` key for the user-configured directory where downloaded `.edp` packs live.
pub(crate) const DICTIONARY_DOWNLOAD_DIR: &str = "dictionary_download_dir";

/// `settings.toml` key for the portable directory where `dictionary_bookmarks.json` is stored.
pub(crate) const DICTIONARY_BOOKMARKS_DIR: &str = "dictionary_bookmarks_dir";

/// `settings.toml` key controlling Word Wise inline reading gloss density.
pub(crate) const DICTIONARY_WORD_WISE: &str = "dictionary_word_wise";

/// `settings.toml` key controlling whether Synonyms/Antonyms/Related show above the fold.
pub(crate) const DICTIONARY_SHOW_RELATIONS: &str = "dictionary_show_relations";

/// `settings.toml` key enabling rich semantic color coding inside the Dictionary window.
pub(crate) const DICTIONARY_COLOR_CODING: &str = "dictionary_color_coding";

/// `settings.toml` key enabling live LingQ 1-5 word mastery highlights on the PDF page canvas.
pub(crate) const DICTIONARY_PDF_HIGHLIGHTS: &str = "dictionary_pdf_highlights";

/// `settings.toml` key holding comma-separated `.edp` pack IDs disabled by the user.
pub(crate) const DICTIONARY_DISABLED_PACKS: &str = "dictionary_disabled_packs";

/// Default dictionary body font size in logical pixels.
pub(crate) const DEFAULT_DICTIONARY_FONT_SIZE: f32 = 14.0;

/// Minimum allowed dictionary body font size in logical pixels.
pub(crate) const MIN_DICTIONARY_FONT_SIZE: f32 = 11.0;

/// Maximum allowed dictionary body font size in logical pixels.
pub(crate) const MAX_DICTIONARY_FONT_SIZE: f32 = 24.0;

/// Default line spacing multiplier for dictionary definitions and examples.
pub(crate) const DEFAULT_DICTIONARY_LINE_SPACING: f32 = 1.55;

/// Line spacing presets offered in Settings -> Dictionary.
pub(crate) const LINE_SPACING_PRESETS: [f32; 5] = [1.25, 1.40, 1.55, 1.70, 1.90];

/// The 4 selectable Dictionary Popup & Study Area layouts built into EcclesiaPDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DictionaryStyle {
    /// Default Hybrid combining Codex Marginalia editorial calm, Lumina Word Wise + IPA + Synonym
    /// Sprint, and Lexicon Workbench LingQ 1-5 familiarity + simultaneous stacked multi-dict view.
    #[default]
    EcclesiaHybrid,
    /// Prototype 1: Editorial Swiss-Oxford marginal gloss, source tabs & Scholar's Study Desk.
    CodexMarginalia,
    /// Prototype 2: Compact frosted lens, 4 segmented tabs, Word Wise density & Focus Bento Studio.
    LuminaLens,
    /// Prototype 3: GoldenDict simultaneous multi-dict stack, LingQ 1-5 mastery & 3-pane Workbench.
    LexiconWorkbench,
}

impl DictionaryStyle {
    /// Parses a persisted `settings.toml` token, defaulting to [`Self::EcclesiaHybrid`].
    #[must_use]
    pub(crate) fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("codex_marginalia") => Self::CodexMarginalia,
            Some("lumina_lens") => Self::LuminaLens,
            Some("lexicon_workbench") => Self::LexiconWorkbench,
            _ => Self::EcclesiaHybrid,
        }
    }

    /// Stable `settings.toml` value (`None` for the default style so default files stay minimal).
    #[must_use]
    pub(crate) const fn to_setting(self) -> Option<&'static str> {
        match self {
            Self::EcclesiaHybrid => None,
            Self::CodexMarginalia => Some("codex_marginalia"),
            Self::LuminaLens => Some("lumina_lens"),
            Self::LexiconWorkbench => Some("lexicon_workbench"),
        }
    }

    /// Localization key for this style's label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::EcclesiaHybrid => "settings.dict_style.hybrid",
            Self::CodexMarginalia => "settings.dict_style.codex",
            Self::LuminaLens => "settings.dict_style.lumina",
            Self::LexiconWorkbench => "settings.dict_style.workbench",
        }
    }
}

/// Inline Word Wise reading-assist density setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum WordWiseDensity {
    /// Do not show inline reading glosses.
    Off,
    /// Show hints only for rare C2 scholarly words.
    #[default]
    RareC2,
    /// Show hints for C1 and C2 academic vocabulary.
    AcademicC1,
    /// Show hints for all indexed scholarly terms.
    All,
}

impl WordWiseDensity {
    /// Parses a persisted `settings.toml` token.
    #[must_use]
    pub(crate) fn from_setting(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("off") => Self::Off,
            Some("academic_c1") => Self::AcademicC1,
            Some("all") => Self::All,
            _ => Self::RareC2,
        }
    }

    /// Stable `settings.toml` token (`None` for default `RareC2`).
    #[must_use]
    pub(crate) const fn to_setting(self) -> Option<&'static str> {
        match self {
            Self::Off => Some("off"),
            Self::RareC2 => None,
            Self::AcademicC1 => Some("academic_c1"),
            Self::All => Some("all"),
        }
    }

    /// Wire token sent to the PDF page canvas `dictionaryOverlay` prop.
    #[must_use]
    pub(crate) const fn overlay_token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::RareC2 => "rare_c2",
            Self::AcademicC1 => "academic_c1",
            Self::All => "all",
        }
    }
}

/// Resolved typography configuration applied live inside the Dictionary & Study views.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DictionaryTypography {
    /// Optional custom font family name (e.g. `"Georgia"` or `"Segoe UI"`).
    pub(crate) font_family: Option<String>,
    /// Body font size in logical pixels (`11.0..=24.0`).
    pub(crate) font_size: f32,
    /// Line spacing multiplier (`1.15..=2.20`).
    pub(crate) line_spacing: f32,
}

impl DictionaryTypography {
    /// Reads live typography settings from [`Settings`].
    #[must_use]
    pub(crate) fn from_settings(s: &Settings) -> Self {
        let font_family = s
            .text(DICTIONARY_FONT_FAMILY)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let font_size = s
            .number(DICTIONARY_FONT_SIZE)
            .map(|n| (n as f32).clamp(MIN_DICTIONARY_FONT_SIZE, MAX_DICTIONARY_FONT_SIZE))
            .unwrap_or(DEFAULT_DICTIONARY_FONT_SIZE);
        let line_spacing = s
            .number(DICTIONARY_LINE_SPACING)
            .map(|n| (n as f32).clamp(1.15, 2.20))
            .unwrap_or(DEFAULT_DICTIONARY_LINE_SPACING);
        Self {
            font_family,
            font_size,
            line_spacing,
        }
    }

    /// Computed line height in logical pixels for body text.
    #[must_use]
    pub(crate) fn body_line_height(&self) -> f32 {
        (self.font_size * self.line_spacing).max(self.font_size + 2.0)
    }

    /// Computed headword display size scaled proportionally to the body font size.
    #[must_use]
    pub(crate) fn headword_size(&self) -> f32 {
        (self.font_size * 1.55).clamp(18.0, 34.0)
    }

    /// Computed secondary caption/meta size scaled proportionally to the body font size.
    #[must_use]
    pub(crate) fn meta_size(&self) -> f32 {
        (self.font_size * 0.84).clamp(10.5, 16.0)
    }
}

/// Default folder where downloaded `.edp` dictionaries are stored.
#[must_use]
pub(crate) fn default_download_dir() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-dictionaries"))
        .join("dictionaries")
}

/// Resolves the active directory where downloaded/installed `.edp` dictionaries are loaded from.
#[must_use]
pub(crate) fn resolved_download_dir(s: &Settings) -> PathBuf {
    if let Some(custom) = s
        .text(DICTIONARY_DOWNLOAD_DIR)
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        return PathBuf::from(custom);
    }
    let default_dir = default_download_dir();
    if default_dir.is_dir() {
        return default_dir;
    }
    // Convenience fallback when running from a local dev checkout containing packed offline packs.
    if let Ok(cwd) = std::env::current_dir() {
        let dev_packed = cwd.join("Dictionaries").join("packed-edp").join("installed");
        if dev_packed.is_dir() {
            return dev_packed;
        }
    }
    default_dir
}

/// Resolves the portable folder where `dictionary_bookmarks.json` is stored for backup & transfer.
#[must_use]
pub(crate) fn resolved_bookmarks_dir(s: &Settings) -> PathBuf {
    if let Some(custom) = s
        .text(DICTIONARY_BOOKMARKS_DIR)
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        return PathBuf::from(custom);
    }
    resolved_download_dir(s)
}

/// Full path to the portable `dictionary_bookmarks.json` file.
#[must_use]
pub(crate) fn resolved_bookmarks_file(s: &Settings) -> PathBuf {
    resolved_bookmarks_dir(s).join(BOOKMARKS_FILE_NAME)
}

/// Returns whether above-the-fold Synonyms / Antonyms / Related chips are enabled (default `true`).
#[must_use]
pub(crate) fn show_relations_upfront(s: &Settings) -> bool {
    s.value(DICTIONARY_SHOW_RELATIONS)
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// Returns whether rich semantic color coding is enabled inside the Dictionary window (default `true`).
#[must_use]
pub(crate) fn color_coding_enabled(s: &Settings) -> bool {
    s.value(DICTIONARY_COLOR_CODING)
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// Returns whether live LingQ 1-5 word mastery highlights are enabled on the PDF canvas (default `true`).
#[must_use]
pub(crate) fn pdf_highlights_enabled(s: &Settings) -> bool {
    s.value(DICTIONARY_PDF_HIGHLIGHTS)
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// Parses the comma-separated list of disabled `.edp` pack IDs from [`Settings`].
#[must_use]
pub(crate) fn disabled_pack_ids(s: &Settings) -> Vec<String> {
    s.text(DICTIONARY_DISABLED_PACKS)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Toggles whether `pack_id` is enabled in `DICTIONARY_DISABLED_PACKS`.
pub(crate) fn toggle_pack_enabled(s: &mut Settings, pack_id: &str) {
    let mut ids = disabled_pack_ids(s);
    if let Some(pos) = ids.iter().position(|id| id.eq_ignore_ascii_case(pack_id)) {
        ids.remove(pos);
    } else {
        ids.push(pack_id.to_owned());
        ids.sort();
        ids.dedup();
    }
    if ids.is_empty() {
        s.set_text(DICTIONARY_DISABLED_PACKS, None);
    } else {
        let joined = ids.join(",");
        s.set_text(DICTIONARY_DISABLED_PACKS, Some(&joined));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_style_and_typography_roundtrip() {
        let mut s = Settings::default();
        assert_eq!(
            DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)),
            DictionaryStyle::EcclesiaHybrid
        );
        s.set_text(
            DICTIONARY_STYLE,
            DictionaryStyle::CodexMarginalia.to_setting(),
        );
        assert_eq!(
            DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)),
            DictionaryStyle::CodexMarginalia
        );
        s.set_text(DICTIONARY_STYLE, DictionaryStyle::LuminaLens.to_setting());
        assert_eq!(
            DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)),
            DictionaryStyle::LuminaLens
        );
        s.set_text(
            DICTIONARY_STYLE,
            DictionaryStyle::LexiconWorkbench.to_setting(),
        );
        assert_eq!(
            DictionaryStyle::from_setting(s.text(DICTIONARY_STYLE)),
            DictionaryStyle::LexiconWorkbench
        );

        s.set_text(DICTIONARY_FONT_FAMILY, Some("Georgia"));
        s.set_number(DICTIONARY_FONT_SIZE, Some(16.0));
        s.set_number(DICTIONARY_LINE_SPACING, Some(1.7));
        let typo = DictionaryTypography::from_settings(&s);
        assert_eq!(typo.font_family.as_deref(), Some("Georgia"));
        assert!((typo.font_size - 16.0).abs() < 0.01);
        assert!((typo.line_spacing - 1.7).abs() < 0.01);

        toggle_pack_enabled(&mut s, "moby-thesaurus");
        assert_eq!(disabled_pack_ids(&s), vec!["moby-thesaurus".to_owned()]);
        toggle_pack_enabled(&mut s, "moby-thesaurus");
        assert!(disabled_pack_ids(&s).is_empty());
    }
}
