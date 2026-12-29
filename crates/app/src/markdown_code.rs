//! Hybrid Pygments and pure-Rust syntax highlighting engine for Markdown code blocks,
//! plus pure-Rust Markdown table export formatting helpers.
//!
//! Built-in highlighting uses `syntect` with `two-face`'s bundled grammar set so code
//! renders colored immediately without waiting for external processes. When a local
//! Pygments installation (`pygmentize` CLI or `python -m pygments`) is available,
//! background highlighting enriches blocks with Pygments' 600+ lexers and caches results
//! in a bounded LRU so subsequent renders hit memory immediately.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use ecclesia_core::darkmode::themes::{AA_TEXT, contrast};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// Settings key for the Markdown code block syntax color style (`"auto"` default, or a named Pygments style).
pub(crate) const MARKDOWN_CODE_STYLE: &str = "markdown_code_style";

/// Settings key for an optional custom path to `pygmentize` or a Python interpreter with Pygments installed.
pub(crate) const MARKDOWN_PYGMENTS_PATH: &str = "markdown_pygments_path";

/// Maximum source size (256 KiB) sent to an external Pygments subprocess so highlighting stays responsive.
const MAX_PYGMENTS_SOURCE_BYTES: usize = 256 * 1024;

/// Maximum source size (512 KiB) highlighted by the synchronous pure-Rust highlighter.
const MAX_BUILTIN_SOURCE_BYTES: usize = 512 * 1024;

/// Maximum cached external Pygments highlight results.
const PYGMENTS_LRU_CAPACITY: usize = 256;

/// Maximum cached pure-Rust built-in highlight results.
const BUILTIN_LRU_CAPACITY: usize = 128;

/// Maximum sanitized length of a language token passed to `-l`.
const MAX_LANGUAGE_LEN: usize = 64;

/// Display name used for unhighlighted plain text blocks.
const PLAIN_TEXT_NAME: &str = "Plain Text";

/// Syntax token category matching the Pygments token hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PygmentsToken {
    /// Plain unstyled source text or whitespace.
    Plain,
    /// Line, block, or documentation comments.
    Comment,
    /// Language keywords (`if`, `fn`, `def`, `return`, `class`, `async`).
    Keyword,
    /// Built-in primitive or keyword type names (`int`, `u32`, `void`, `bool`).
    KeywordType,
    /// Symbolic operators (`+`, `==`, `->`, `::`).
    Operator,
    /// Word operators (`and`, `or`, `not`, `in`, `is`, `as`, `typeof`).
    OperatorWord,
    /// Function and method definitions or invocations.
    NameFunction,
    /// Class, struct, enum, trait, or exception type names.
    NameClass,
    /// Decorators, annotations, attributes, and macro invocations.
    NameDecorator,
    /// Built-in functions and standard runtime identifiers (`len`, `print`, `str`).
    NameBuiltin,
    /// Object keys, struct fields, and markup attribute names.
    NameAttribute,
    /// Markup tags and structured configuration keys.
    NameTag,
    /// Explicit variables, parameters, and special bindings (`self`, `this`, `$VAR`).
    NameVariable,
    /// Module, crate, package, and namespace names.
    NameNamespace,
    /// String, character, regex, and template literals.
    StringLit,
    /// Escape sequences inside literals (`\n`, `\xHH`, `\uHHHH`).
    StringEscape,
    /// Numeric and constant literals (`42`, `3.14`, `0xff`).
    Number,
    /// Structural punctuation (`(`, `)`, `{`, `}`, `,`, `;`, `:`).
    Punctuation,
    /// Diff inserted lines (`+ ...`).
    GenericInserted,
    /// Diff deleted lines (`- ...`).
    GenericDeleted,
    /// Document or section headings (`# Heading`, diff file headers).
    GenericHeading,
    /// Lexer error or invalid syntax span.
    Error,
}

impl PygmentsToken {
    /// Returns whether this token should be rendered in italics.
    #[must_use]
    pub(crate) const fn is_italic(self) -> bool {
        matches!(self, Self::Comment)
    }

    /// Returns whether this token should be rendered in bold weight.
    #[must_use]
    pub(crate) const fn is_bold(self) -> bool {
        matches!(
            self,
            Self::Keyword | Self::OperatorWord | Self::GenericHeading
        )
    }

    /// Maps a Pygments raw formatter token path (e.g. `"Token.Literal.String.Single"`) into a [`PygmentsToken`].
    #[must_use]
    fn from_pygments_path(token_path: &str) -> Self {
        let trimmed = token_path.trim();
        let rest = trimmed.strip_prefix("Token.").unwrap_or(trimmed);
        if rest.is_empty()
            || has_dot_prefix(rest, "Text")
            || has_dot_prefix(rest, "Other")
            || rest == "Token"
        {
            return Self::Plain;
        }
        if has_dot_prefix(rest, "Comment") {
            return Self::Comment;
        }
        if has_dot_prefix(rest, "Keyword.Type") {
            return Self::KeywordType;
        }
        if has_dot_prefix(rest, "Keyword") {
            return Self::Keyword;
        }
        if has_dot_prefix(rest, "Operator.Word") {
            return Self::OperatorWord;
        }
        if has_dot_prefix(rest, "Operator") {
            return Self::Operator;
        }
        if has_dot_prefix(rest, "Name.Function") {
            return Self::NameFunction;
        }
        if has_dot_prefix(rest, "Name.Class") || has_dot_prefix(rest, "Name.Exception") {
            return Self::NameClass;
        }
        if has_dot_prefix(rest, "Name.Decorator") {
            return Self::NameDecorator;
        }
        if has_dot_prefix(rest, "Name.Builtin") {
            return Self::NameBuiltin;
        }
        if has_dot_prefix(rest, "Name.Attribute") || has_dot_prefix(rest, "Name.Property") {
            return Self::NameAttribute;
        }
        if has_dot_prefix(rest, "Name.Tag") {
            return Self::NameTag;
        }
        if has_dot_prefix(rest, "Name.Namespace") {
            return Self::NameNamespace;
        }
        if has_dot_prefix(rest, "Name.Variable")
            || has_dot_prefix(rest, "Name.Constant")
            || has_dot_prefix(rest, "Name.Label")
        {
            return Self::NameVariable;
        }
        if has_dot_prefix(rest, "Name") {
            return Self::Plain;
        }
        if has_dot_prefix(rest, "Literal.String.Escape") || has_dot_prefix(rest, "String.Escape") {
            return Self::StringEscape;
        }
        if has_dot_prefix(rest, "Literal.String") || has_dot_prefix(rest, "String") {
            return Self::StringLit;
        }
        if has_dot_prefix(rest, "Literal.Number") || has_dot_prefix(rest, "Number") {
            return Self::Number;
        }
        if has_dot_prefix(rest, "Literal") {
            return Self::StringLit;
        }
        if has_dot_prefix(rest, "Punctuation") {
            return Self::Punctuation;
        }
        if has_dot_prefix(rest, "Generic.Inserted") {
            return Self::GenericInserted;
        }
        if has_dot_prefix(rest, "Generic.Deleted") {
            return Self::GenericDeleted;
        }
        if has_dot_prefix(rest, "Generic.Heading") || has_dot_prefix(rest, "Generic.Subheading") {
            return Self::GenericHeading;
        }
        if has_dot_prefix(rest, "Generic.Error") || has_dot_prefix(rest, "Error") {
            return Self::Error;
        }
        Self::Plain
    }
}

/// Named Pygments color palette for Markdown code blocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum PygmentsStyle {
    /// Automatically chooses Pygments Default on light paper and GitHub Dark on dark paper.
    #[default]
    Auto,
    /// Classic Pygments light palette.
    Default,
    /// GitHub Dark palette.
    GitHubDark,
    /// Monokai palette.
    Monokai,
    /// Solarized Light palette.
    SolarizedLight,
    /// Solarized Dark palette.
    SolarizedDark,
    /// One Dark palette.
    OneDark,
    /// Nord palette.
    Nord,
    /// Pygments Friendly light palette.
    Friendly,
    /// Visual Studio light palette.
    Vs,
    /// Xcode light palette.
    Xcode,
}

impl PygmentsStyle {
    /// All selectable code color styles in Settings display order.
    pub(crate) const ALL: [Self; 11] = [
        Self::Auto,
        Self::Default,
        Self::GitHubDark,
        Self::Monokai,
        Self::SolarizedLight,
        Self::SolarizedDark,
        Self::OneDark,
        Self::Nord,
        Self::Friendly,
        Self::Vs,
        Self::Xcode,
    ];

    /// Parses a persisted setting string into a [`PygmentsStyle`], defaulting to [`Self::Auto`].
    #[must_use]
    pub(crate) fn parse(value: Option<&str>) -> Self {
        let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Auto;
        };
        match raw.to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "default" => Self::Default,
            "github_dark" | "github-dark" | "githubdark" => Self::GitHubDark,
            "monokai" => Self::Monokai,
            "solarized_light" | "solarized-light" | "solarizedlight" => Self::SolarizedLight,
            "solarized_dark" | "solarized-dark" | "solarizeddark" => Self::SolarizedDark,
            "one_dark" | "one-dark" | "onedark" => Self::OneDark,
            "nord" => Self::Nord,
            "friendly" => Self::Friendly,
            "vs" | "visual_studio" | "visual-studio" => Self::Vs,
            "xcode" => Self::Xcode,
            _ => Self::Auto,
        }
    }

    /// Returns the persisted setting string (`None` for the default [`Self::Auto`]).
    #[must_use]
    pub(crate) const fn setting_value(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Default => Some("default"),
            Self::GitHubDark => Some("github_dark"),
            Self::Monokai => Some("monokai"),
            Self::SolarizedLight => Some("solarized_light"),
            Self::SolarizedDark => Some("solarized_dark"),
            Self::OneDark => Some("one_dark"),
            Self::Nord => Some("nord"),
            Self::Friendly => Some("friendly"),
            Self::Vs => Some("vs"),
            Self::Xcode => Some("xcode"),
        }
    }

    /// Returns the localization key for this style's label in Settings.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Auto => "settings.markdown_code_style.auto",
            Self::Default => "settings.markdown_code_style.default",
            Self::GitHubDark => "settings.markdown_code_style.github_dark",
            Self::Monokai => "settings.markdown_code_style.monokai",
            Self::SolarizedLight => "settings.markdown_code_style.solarized_light",
            Self::SolarizedDark => "settings.markdown_code_style.solarized_dark",
            Self::OneDark => "settings.markdown_code_style.one_dark",
            Self::Nord => "settings.markdown_code_style.nord",
            Self::Friendly => "settings.markdown_code_style.friendly",
            Self::Vs => "settings.markdown_code_style.vs",
            Self::Xcode => "settings.markdown_code_style.xcode",
        }
    }

    /// Resolves the RGB color for `token` on `paper_rgb`, softly blending toward `ink_rgb`
    /// whenever needed to satisfy WCAG AA (`>= 4.5`) readability against `paper_rgb`.
    #[must_use]
    pub(crate) fn token_rgb(
        self,
        token: PygmentsToken,
        paper_is_dark: bool,
        paper_rgb: (u8, u8, u8),
        ink_rgb: (u8, u8, u8),
    ) -> (u8, u8, u8) {
        if matches!(token, PygmentsToken::Plain | PygmentsToken::Punctuation) {
            return ensure_readable_contrast(ink_rgb, paper_rgb, ink_rgb);
        }
        let resolved = match self {
            Self::Auto if paper_is_dark => Self::GitHubDark,
            Self::Auto => Self::Default,
            other => other,
        };
        let raw = resolved.raw_token_rgb(token, ink_rgb);
        ensure_readable_contrast(raw, paper_rgb, ink_rgb)
    }

    /// Returns the unadjusted palette RGB for `token` in a concrete style.
    const fn raw_token_rgb(self, token: PygmentsToken, ink_rgb: (u8, u8, u8)) -> (u8, u8, u8) {
        use PygmentsToken as T;
        match self {
            Self::Auto | Self::Default => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x3D, 0x7B, 0x7B),
                T::Keyword | T::NameBuiltin | T::NameTag => (0x00, 0x80, 0x00),
                T::KeywordType => (0xB0, 0x00, 0x40),
                T::Operator | T::Number => (0x66, 0x66, 0x66),
                T::OperatorWord | T::NameDecorator => (0xAA, 0x22, 0xFF),
                T::NameFunction | T::NameClass | T::NameNamespace => (0x00, 0x00, 0xFF),
                T::NameAttribute => (0x68, 0x78, 0x22),
                T::NameVariable => (0x19, 0x17, 0x7C),
                T::StringLit => (0xBA, 0x21, 0x21),
                T::StringEscape => (0xAA, 0x5D, 0x1F),
                T::GenericInserted => (0x00, 0x84, 0x00),
                T::GenericDeleted => (0xA0, 0x00, 0x00),
                T::GenericHeading => (0x00, 0x00, 0x80),
                T::Error => (0xC0, 0x00, 0x00),
            },
            Self::GitHubDark => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x8B, 0x94, 0x9E),
                T::Keyword | T::KeywordType | T::Operator | T::OperatorWord => (0xFF, 0x7B, 0x72),
                T::NameFunction | T::NameDecorator => (0xD2, 0xA8, 0xFF),
                T::NameClass => (0xF0, 0x88, 0x3E),
                T::NameBuiltin
                | T::NameAttribute
                | T::NameVariable
                | T::StringEscape
                | T::Number
                | T::GenericHeading => (0x79, 0xC0, 0xFF),
                T::NameTag => (0x7E, 0xE7, 0x87),
                T::NameNamespace => (0xFF, 0xA6, 0x57),
                T::StringLit => (0xA5, 0xD6, 0xFF),
                T::GenericInserted => (0x56, 0xD3, 0x64),
                T::GenericDeleted => (0xFF, 0xA1, 0x98),
                T::Error => (0xF8, 0x51, 0x49),
            },
            Self::Monokai => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x95, 0x90, 0x77),
                T::Keyword | T::KeywordType | T::NameBuiltin | T::GenericHeading => {
                    (0x66, 0xD9, 0xEF)
                }
                T::Operator | T::OperatorWord | T::NameTag | T::GenericDeleted | T::Error => {
                    (0xFF, 0x46, 0x89)
                }
                T::NameFunction
                | T::NameClass
                | T::NameDecorator
                | T::NameAttribute
                | T::GenericInserted => (0xA6, 0xE2, 0x2E),
                T::NameVariable | T::NameNamespace => (0xF8, 0xF8, 0xF2),
                T::StringLit => (0xE6, 0xDB, 0x74),
                T::StringEscape | T::Number => (0xAE, 0x81, 0xFF),
            },
            Self::SolarizedLight => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment | T::Operator => (0x58, 0x6E, 0x75),
                T::Keyword | T::OperatorWord | T::GenericInserted => (0x85, 0x99, 0x00),
                T::KeywordType | T::NameNamespace | T::StringEscape | T::GenericHeading => {
                    (0xCB, 0x4B, 0x16)
                }
                T::NameFunction
                | T::NameClass
                | T::NameDecorator
                | T::NameBuiltin
                | T::NameTag
                | T::NameVariable => (0x26, 0x8B, 0xD2),
                T::NameAttribute => (0x65, 0x7B, 0x83),
                T::StringLit | T::Number => (0x2A, 0xA1, 0x98),
                T::GenericDeleted | T::Error => (0xDC, 0x32, 0x2F),
            },
            Self::SolarizedDark => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x83, 0x94, 0x96),
                T::Keyword | T::OperatorWord | T::GenericInserted => (0x85, 0x99, 0x00),
                T::KeywordType => (0xB5, 0x89, 0x00),
                T::Operator | T::NameAttribute => (0x93, 0xA1, 0xA1),
                T::NameFunction
                | T::NameDecorator
                | T::NameBuiltin
                | T::NameTag
                | T::NameVariable => (0x26, 0x8B, 0xD2),
                T::NameClass | T::NameNamespace | T::StringEscape | T::GenericHeading => {
                    (0xCB, 0x4B, 0x16)
                }
                T::StringLit | T::Number => (0x2A, 0xA1, 0x98),
                T::GenericDeleted | T::Error => (0xDC, 0x32, 0x2F),
            },
            Self::OneDark => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x7F, 0x84, 0x8E),
                T::Keyword | T::OperatorWord => (0xC6, 0x78, 0xDD),
                T::KeywordType | T::NameClass | T::NameBuiltin | T::NameNamespace => {
                    (0xE5, 0xC0, 0x7B)
                }
                T::Operator | T::StringEscape => (0x56, 0xB6, 0xC2),
                T::NameFunction | T::NameDecorator | T::GenericHeading => (0x61, 0xAF, 0xEF),
                T::NameAttribute | T::Number => (0xD1, 0x9A, 0x66),
                T::NameTag | T::NameVariable | T::GenericDeleted | T::Error => (0xE0, 0x6C, 0x75),
                T::StringLit | T::GenericInserted => (0x98, 0xC3, 0x79),
            },
            Self::Nord => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x61, 0x6E, 0x88),
                T::Keyword
                | T::KeywordType
                | T::Operator
                | T::OperatorWord
                | T::NameBuiltin
                | T::NameTag => (0x81, 0xA1, 0xC1),
                T::NameFunction | T::GenericHeading => (0x88, 0xC0, 0xD0),
                T::NameClass | T::NameAttribute | T::NameNamespace => (0x8F, 0xBC, 0xBB),
                T::NameDecorator => (0xD0, 0x87, 0x70),
                T::NameVariable => (0xD8, 0xDE, 0xE9),
                T::StringLit | T::GenericInserted => (0xA3, 0xBE, 0x8C),
                T::StringEscape => (0xEB, 0xCB, 0x8B),
                T::Number => (0xB4, 0x8E, 0xAD),
                T::GenericDeleted | T::Error => (0xBF, 0x61, 0x6A),
            },
            Self::Friendly => match token {
                T::Plain | T::Punctuation => ink_rgb,
                T::Comment => (0x40, 0x80, 0x90),
                T::Keyword | T::OperatorWord | T::NameBuiltin => (0x00, 0x70, 0x20),
                T::KeywordType => (0x90, 0x20, 0x00),
                T::Operator => (0x66, 0x66, 0x66),
                T::NameFunction => (0x06, 0x28, 0x7E),
                T::NameClass | T::NameNamespace => (0x0E, 0x84, 0xB5),
                T::NameDecorator => (0x55, 0x55, 0x55),
                T::NameAttribute | T::StringLit | T::StringEscape => (0x40, 0x70, 0xA0),
                T::NameTag => (0x06, 0x28, 0x73),
                T::NameVariable => (0xBB, 0x60, 0xD5),
                T::Number => (0x20, 0x80, 0x50),
                T::GenericInserted => (0x00, 0xA0, 0x00),
                T::GenericDeleted => (0xA0, 0x00, 0x00),
                T::GenericHeading => (0x00, 0x00, 0x80),
                T::Error => (0xC0, 0x00, 0x00),
            },
            Self::Vs => match token {
                T::Plain | T::Operator | T::NameFunction | T::NameVariable | T::Punctuation => {
                    ink_rgb
                }
                T::Comment | T::GenericInserted => (0x00, 0x80, 0x00),
                T::Keyword | T::OperatorWord | T::NameBuiltin => (0x00, 0x00, 0xFF),
                T::KeywordType | T::NameClass | T::NameDecorator | T::NameNamespace => {
                    (0x2B, 0x91, 0xAF)
                }
                T::NameAttribute => (0xFF, 0x00, 0x00),
                T::NameTag => (0x80, 0x00, 0x00),
                T::StringLit | T::StringEscape | T::GenericDeleted => (0xA3, 0x15, 0x15),
                T::Number => (0x09, 0x86, 0x58),
                T::GenericHeading => (0x00, 0x00, 0x80),
                T::Error => (0xC0, 0x00, 0x00),
            },
            Self::Xcode => match token {
                T::Plain | T::Operator | T::Punctuation => ink_rgb,
                T::Comment | T::GenericInserted => (0x17, 0x75, 0x00),
                T::Keyword
                | T::KeywordType
                | T::OperatorWord
                | T::NameBuiltin
                | T::GenericHeading => (0xA9, 0x0D, 0x91),
                T::NameFunction
                | T::NameClass
                | T::NameTag
                | T::NameVariable
                | T::NameNamespace => (0x3F, 0x6E, 0x74),
                T::NameDecorator => (0x63, 0x38, 0x20),
                T::NameAttribute => (0x83, 0x6C, 0x28),
                T::StringLit | T::StringEscape | T::GenericDeleted | T::Error => (0xC4, 0x1A, 0x16),
                T::Number => (0x1C, 0x00, 0xCF),
            },
        }
    }
}

/// Blends `raw` softly toward `ink` until WCAG contrast against `paper` reaches [`AA_TEXT`] (4.5),
/// or picks whichever endpoint has better readability if even `ink` cannot reach 4.5.
fn ensure_readable_contrast(
    raw: (u8, u8, u8),
    paper: (u8, u8, u8),
    ink: (u8, u8, u8),
) -> (u8, u8, u8) {
    let paper_arr = [paper.0, paper.1, paper.2];
    let raw_ratio = contrast([raw.0, raw.1, raw.2], paper_arr);
    if raw_ratio >= AA_TEXT {
        return raw;
    }
    let ink_ratio = contrast([ink.0, ink.1, ink.2], paper_arr);
    if ink_ratio <= raw_ratio {
        return raw;
    }

    // Coarse scan handles cases where blending crosses the paper's luminance cleanly.
    const STEPS: u16 = 20;
    let mut hi_t: Option<f32> = None;
    let mut lo_t: f32 = 0.0;
    for step in 1..=STEPS {
        let t = f32::from(step) / f32::from(STEPS);
        let candidate = blend_rgb(raw, ink, t);
        if contrast([candidate.0, candidate.1, candidate.2], paper_arr) >= AA_TEXT {
            lo_t = f32::from(step - 1) / f32::from(STEPS);
            hi_t = Some(t);
            break;
        }
    }
    let Some(mut hi) = hi_t else {
        return ink;
    };
    let mut lo = lo_t;
    for _ in 0..6 {
        let mid = 0.5 * (lo + hi);
        let candidate = blend_rgb(raw, ink, mid);
        if contrast([candidate.0, candidate.1, candidate.2], paper_arr) >= AA_TEXT {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    blend_rgb(raw, ink, hi)
}

fn blend_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    (
        blend_channel(a.0, b.0, t),
        blend_channel(a.1, b.1, t),
        blend_channel(a.2, b.2, t),
    )
}

fn blend_channel(a: u8, b: u8, t: f32) -> u8 {
    let mixed = f32::from(a) * (1.0 - t) + f32::from(b) * t;
    mixed.round().clamp(0.0, 255.0) as u8
}

/// A selectable syntax-highlighting language entry for code block pickers and resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CodeLanguage {
    /// Human-readable display name (e.g. `"OpenGL Shading Language"`, `"Python"`, `"Plain Text"`).
    pub(crate) name: String,
    /// Primary short fence alias (e.g. `"glsl"`, `"python"`, or `""` for `"Plain Text"`).
    pub(crate) alias: String,
    /// All searchable and resolvable lowercased aliases.
    pub(crate) aliases: Vec<String>,
}

/// Curated canonical language specifications ensuring clean display names and aliases even
/// before an external Pygments catalog loads.
struct CanonicalSpec {
    name: &'static str,
    alias: &'static str,
    aliases: &'static [&'static str],
    syntect_names: &'static [&'static str],
}

const CANONICAL_LANGUAGES: &[CanonicalSpec] = &[
    CanonicalSpec {
        name: "Bash",
        alias: "bash",
        aliases: &[
            "bash",
            "sh",
            "shell",
            "zsh",
            "ksh",
            "shellscript",
            "console",
            "shellsession",
        ],
        syntect_names: &["Bourne Again Shell (bash)", "Bash"],
    },
    CanonicalSpec {
        name: "C",
        alias: "c",
        aliases: &["c", "h"],
        syntect_names: &["C"],
    },
    CanonicalSpec {
        name: "C#",
        alias: "csharp",
        aliases: &["csharp", "c#", "cs"],
        syntect_names: &["C#"],
    },
    CanonicalSpec {
        name: "C++",
        alias: "cpp",
        aliases: &["cpp", "c++", "cc", "cxx", "hpp", "hh", "hxx"],
        syntect_names: &["C++"],
    },
    CanonicalSpec {
        name: "CSS",
        alias: "css",
        aliases: &["css"],
        syntect_names: &["CSS"],
    },
    CanonicalSpec {
        name: "Diff",
        alias: "diff",
        aliases: &["diff", "patch"],
        syntect_names: &["Diff"],
    },
    CanonicalSpec {
        name: "Fortran",
        alias: "fortran",
        aliases: &["fortran", "f90", "f95", "f03", "f08", "f77", "f"],
        syntect_names: &["Fortran (Modern)", "Fortran (Fixed Form)", "Fortran"],
    },
    CanonicalSpec {
        name: "Go",
        alias: "go",
        aliases: &["go", "golang"],
        syntect_names: &["Go"],
    },
    CanonicalSpec {
        name: "HTML",
        alias: "html",
        aliases: &["html", "htm", "xhtml"],
        syntect_names: &["HTML"],
    },
    CanonicalSpec {
        name: "Java",
        alias: "java",
        aliases: &["java"],
        syntect_names: &["Java"],
    },
    CanonicalSpec {
        name: "JavaScript",
        alias: "javascript",
        aliases: &["javascript", "js", "jsx", "mjs", "cjs"],
        syntect_names: &["JavaScript", "JavaScript (Babel)"],
    },
    CanonicalSpec {
        name: "JSON",
        alias: "json",
        aliases: &["json", "jsonc", "json5"],
        syntect_names: &["JSON"],
    },
    CanonicalSpec {
        name: "LaTeX",
        alias: "latex",
        aliases: &["latex", "tex"],
        syntect_names: &["LaTeX", "TeX"],
    },
    CanonicalSpec {
        name: "Markdown",
        alias: "markdown",
        aliases: &["markdown", "md", "mkd", "mkdown"],
        syntect_names: &["Markdown", "MultiMarkdown"],
    },
    CanonicalSpec {
        name: "MATLAB",
        alias: "matlab",
        aliases: &["matlab", "octave"],
        syntect_names: &["MATLAB"],
    },
    CanonicalSpec {
        name: "Objective-C",
        alias: "objective-c",
        aliases: &["objective-c", "objc", "objectivec", "obj-c"],
        syntect_names: &["Objective-C"],
    },
    CanonicalSpec {
        name: "OpenGL Shading Language",
        alias: "glsl",
        aliases: &["glsl", "vert", "frag", "geom", "tesc", "tese", "comp"],
        syntect_names: &["GLSL"],
    },
    CanonicalSpec {
        name: "Perl",
        alias: "perl",
        aliases: &["perl", "pl", "pm"],
        syntect_names: &["Perl"],
    },
    CanonicalSpec {
        name: "PHP",
        alias: "php",
        aliases: &["php", "php-template"],
        syntect_names: &["PHP"],
    },
    CanonicalSpec {
        name: "PowerShell",
        alias: "powershell",
        aliases: &["powershell", "ps1", "pwsh", "posh", "psm1", "psd1"],
        syntect_names: &["PowerShell"],
    },
    CanonicalSpec {
        name: "Prolog",
        alias: "prolog",
        aliases: &["prolog", "pro"],
        syntect_names: &["Prolog"],
    },
    CanonicalSpec {
        name: "Properties",
        alias: "properties",
        aliases: &["properties", "jproperties"],
        syntect_names: &["Properties", "Java Properties"],
    },
    CanonicalSpec {
        name: "ProtoBuf",
        alias: "protobuf",
        aliases: &["protobuf", "proto"],
        syntect_names: &["Protobuf", "Protocol Buffer"],
    },
    CanonicalSpec {
        name: "Python",
        alias: "python",
        aliases: &["python", "py", "py3", "python3", "pyw", "pyi", "ipython"],
        syntect_names: &["Python"],
    },
    CanonicalSpec {
        name: "Rust",
        alias: "rust",
        aliases: &["rust", "rs"],
        syntect_names: &["Rust"],
    },
    CanonicalSpec {
        name: "SQL",
        alias: "sql",
        aliases: &["sql", "mysql", "postgresql", "postgres", "sqlite"],
        syntect_names: &["SQL"],
    },
    CanonicalSpec {
        name: "TOML",
        alias: "toml",
        aliases: &["toml"],
        syntect_names: &["TOML"],
    },
    CanonicalSpec {
        name: "TypeScript",
        alias: "typescript",
        aliases: &["typescript", "ts", "tsx"],
        syntect_names: &["TypeScript", "TypeScriptReact", "TypescriptReact"],
    },
    CanonicalSpec {
        name: "XML",
        alias: "xml",
        aliases: &["xml", "svg", "plist", "xsl"],
        syntect_names: &["XML"],
    },
    CanonicalSpec {
        name: "YAML",
        alias: "yaml",
        aliases: &["yaml", "yml"],
        syntect_names: &["YAML"],
    },
];

fn plain_text_language() -> CodeLanguage {
    CodeLanguage {
        name: PLAIN_TEXT_NAME.to_owned(),
        alias: String::new(),
        aliases: vec![
            "text".to_owned(),
            "plain".to_owned(),
            "plaintext".to_owned(),
            "txt".to_owned(),
        ],
    }
}

fn push_unique_alias(aliases: &mut Vec<String>, raw: &str) {
    let lower = raw.trim().to_ascii_lowercase();
    if !lower.is_empty() && !aliases.iter().any(|existing| existing == &lower) {
        aliases.push(lower);
    }
}

fn slugify_language_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '+' | '#' | '-' | '_') {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_whitespace() && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Returns the built-in language catalog (`"Plain Text"` first, followed by deduplicated,
/// alphabetically sorted languages from `two-face`'s embedded syntax definitions).
#[must_use]
pub(crate) fn builtin_languages() -> &'static [CodeLanguage] {
    static BUILTIN: OnceLock<Vec<CodeLanguage>> = OnceLock::new();
    BUILTIN.get_or_init(|| {
        let mut entries: Vec<CodeLanguage> = CANONICAL_LANGUAGES
            .iter()
            .map(|spec| CodeLanguage {
                name: spec.name.to_owned(),
                alias: spec.alias.to_owned(),
                aliases: spec.aliases.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect();

        for syntax in syntax_set().syntaxes() {
            if syntax.hidden {
                continue;
            }
            let raw_name = syntax.name.trim();
            if raw_name.is_empty() || raw_name.eq_ignore_ascii_case(PLAIN_TEXT_NAME) {
                continue;
            }

            if let Some(canonical_idx) = CANONICAL_LANGUAGES.iter().position(|spec| {
                spec.name.eq_ignore_ascii_case(raw_name)
                    || spec
                        .syntect_names
                        .iter()
                        .any(|sn| sn.eq_ignore_ascii_case(raw_name))
            }) {
                let target = &mut entries[canonical_idx];
                for ext in &syntax.file_extensions {
                    // Keep `.m` from polluting both MATLAB and Objective-C ambiguously.
                    if !ext.eq_ignore_ascii_case("m") {
                        push_unique_alias(&mut target.aliases, ext);
                    }
                }
                continue;
            }

            if let Some(existing) = entries
                .iter_mut()
                .find(|entry| entry.name.eq_ignore_ascii_case(raw_name))
            {
                for ext in &syntax.file_extensions {
                    push_unique_alias(&mut existing.aliases, ext);
                }
                continue;
            }

            let primary_alias = syntax
                .file_extensions
                .first()
                .map(|ext| ext.trim().to_ascii_lowercase())
                .filter(|ext| !ext.is_empty())
                .unwrap_or_else(|| slugify_language_name(raw_name));
            if primary_alias.is_empty() {
                continue;
            }

            let mut aliases = Vec::with_capacity(syntax.file_extensions.len() + 2);
            push_unique_alias(&mut aliases, &primary_alias);
            push_unique_alias(&mut aliases, raw_name);
            for ext in &syntax.file_extensions {
                push_unique_alias(&mut aliases, ext);
            }
            entries.push(CodeLanguage {
                name: raw_name.to_owned(),
                alias: primary_alias,
                aliases,
            });
        }

        entries.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });

        let mut result = Vec::with_capacity(entries.len() + 1);
        result.push(plain_text_language());
        result.extend(entries);
        result
    })
}

/// Merges built-in syntaxes and live Pygments lexers without duplicates, keeping
/// `"Plain Text"` first and sorting all remaining entries alphabetically by display name.
#[must_use]
pub(crate) fn merge_languages(
    builtin: &[CodeLanguage],
    pygments: &[CodeLanguage],
) -> Vec<CodeLanguage> {
    let mut merged: Vec<CodeLanguage> = Vec::with_capacity(builtin.len() + pygments.len());

    let insert_or_merge = |target: &mut Vec<CodeLanguage>, lang: &CodeLanguage| {
        let name = lang.name.trim();
        if name.is_empty()
            || name.eq_ignore_ascii_case(PLAIN_TEXT_NAME)
            || name.eq_ignore_ascii_case("text only")
            || lang.alias.trim().is_empty()
        {
            return;
        }
        let primary = lang.alias.trim().to_ascii_lowercase();
        let existing_idx = target.iter().position(|item| {
            item.name.eq_ignore_ascii_case(name) || item.alias.eq_ignore_ascii_case(&primary)
        });
        if let Some(idx) = existing_idx {
            let entry = &mut target[idx];
            push_unique_alias(&mut entry.aliases, &primary);
            for alias in &lang.aliases {
                push_unique_alias(&mut entry.aliases, alias);
            }
        } else {
            let mut aliases = Vec::with_capacity(lang.aliases.len() + 1);
            push_unique_alias(&mut aliases, &primary);
            for alias in &lang.aliases {
                push_unique_alias(&mut aliases, alias);
            }
            target.push(CodeLanguage {
                name: name.to_owned(),
                alias: primary,
                aliases,
            });
        }
    };

    for lang in builtin {
        insert_or_merge(&mut merged, lang);
    }
    for lang in pygments {
        insert_or_merge(&mut merged, lang);
    }

    merged.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut result = Vec::with_capacity(merged.len() + 1);
    result.push(plain_text_language());
    result.extend(merged);
    result
}

/// Filters `langs` case-insensitively across display names and aliases, ranking exact matches
/// first, prefix matches second, and substring matches third.
#[must_use]
pub(crate) fn filter_languages<'a>(
    langs: &'a [CodeLanguage],
    query: &str,
) -> Vec<&'a CodeLanguage> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return langs.iter().collect();
    }

    let mut ranked: Vec<(u8, usize, &'a CodeLanguage)> = Vec::new();
    for (idx, lang) in langs.iter().enumerate() {
        let name_lower = lang.name.to_ascii_lowercase();
        let tier = if name_lower == q
            || lang.alias.eq_ignore_ascii_case(&q)
            || lang.aliases.iter().any(|a| a.eq_ignore_ascii_case(&q))
        {
            0
        } else if name_lower.starts_with(&q)
            || lang.alias.to_ascii_lowercase().starts_with(&q)
            || lang
                .aliases
                .iter()
                .any(|a| a.to_ascii_lowercase().starts_with(&q))
        {
            1
        } else if name_lower.contains(&q)
            || lang.alias.to_ascii_lowercase().contains(&q)
            || lang
                .aliases
                .iter()
                .any(|a| a.to_ascii_lowercase().contains(&q))
        {
            2
        } else {
            continue;
        };
        ranked.push((tier, idx, lang));
    }

    ranked.sort_by_key(|&(tier, idx, _)| (tier, idx));
    ranked.into_iter().map(|(_, _, lang)| lang).collect()
}

/// Resolves a raw fence language token (e.g. `Some("py")`, `Some("rs")`, `Some("glsl")`)
/// into its human-readable display name from `langs`, returning `"Plain Text"` when unset
/// or explicitly plain.
#[must_use]
pub(crate) fn resolve_display_name(langs: &[CodeLanguage], raw_lang: Option<&str>) -> String {
    let Some(trimmed) = raw_lang.map(str::trim).filter(|s| !s.is_empty()) else {
        return PLAIN_TEXT_NAME.to_owned();
    };
    if is_plain_language(trimmed) {
        return PLAIN_TEXT_NAME.to_owned();
    }

    if let Some(found) = lookup_language_name(langs, trimmed) {
        return found.to_owned();
    }

    let first_token = first_fence_token(trimmed);
    if is_plain_language(first_token) {
        return PLAIN_TEXT_NAME.to_owned();
    }
    if first_token.len() < trimmed.len()
        && let Some(found) = lookup_language_name(langs, first_token)
    {
        return found.to_owned();
    }

    first_token.to_owned()
}

fn lookup_language_name<'a>(langs: &'a [CodeLanguage], token: &str) -> Option<&'a str> {
    if let Some(lang) = langs.iter().find(|l| l.name.eq_ignore_ascii_case(token)) {
        return Some(lang.name.as_str());
    }
    if let Some(lang) = langs
        .iter()
        .find(|l| !l.alias.is_empty() && l.alias.eq_ignore_ascii_case(token))
    {
        return Some(lang.name.as_str());
    }
    langs
        .iter()
        .find(|l| l.aliases.iter().any(|a| a.eq_ignore_ascii_case(token)))
        .map(|l| l.name.as_str())
}

fn is_plain_language(lang: &str) -> bool {
    let trimmed = lang.trim();
    if trimmed.eq_ignore_ascii_case(PLAIN_TEXT_NAME) {
        return true;
    }
    let token = first_fence_token(trimmed);
    token.is_empty()
        || token.eq_ignore_ascii_case("text")
        || token.eq_ignore_ascii_case("txt")
        || token.eq_ignore_ascii_case("plain")
        || token.eq_ignore_ascii_case("plaintext")
        || token.eq_ignore_ascii_case("plain-text")
        || token.eq_ignore_ascii_case("plain_text")
}

fn first_fence_token(raw: &str) -> &str {
    raw.split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '{')
        .next()
        .map_or("", str::trim)
}

/// Returns an application-controlled working directory for external helper processes so
/// Python/Pygments never inherits an untrusted document directory as its CWD.
fn safe_helper_cwd() -> PathBuf {
    if let Some(dir) = crate::settings::folder()
        && (dir.is_dir() || fs::create_dir_all(&dir).is_ok())
    {
        return dir;
    }
    std::env::temp_dir()
}

/// Discovered external Pygments executable backend.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PygmentsBackend {
    /// Direct `pygmentize` CLI executable.
    PygmentizeCli(PathBuf),
    /// Python interpreter invoked as `python -I -m pygments`.
    PythonModule(PathBuf),
}

impl PygmentsBackend {
    /// Constructs a background subprocess command with isolated Python mode, safe working
    /// directory, UTF-8 stdio, and no console flash.
    fn command(&self) -> Command {
        let mut cmd = match self {
            Self::PygmentizeCli(exe) => Command::new(exe),
            Self::PythonModule(python) => {
                let mut python_cmd = Command::new(python);
                python_cmd.args(["-I", "-m", "pygments"]);
                python_cmd
            }
        };
        cmd.current_dir(safe_helper_cwd())
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONSAFEPATH", "1")
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONSTARTUP");
        suppress_console_window(&mut cmd);
        cmd
    }
}

/// Suppresses spawning a visible console window on Windows for background subprocesses.
fn suppress_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// Win32 `CREATE_NO_WINDOW` creation flag (`0x0800_0000`).
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Normalizes an optional custom Pygments path for cache keys.
fn normalize_custom_path(custom_path: Option<&str>) -> Option<String> {
    custom_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Discovers a usable external Pygments backend in priority order:
/// 1. User-supplied `custom_path` (file or directory),
/// 2. `pygmentize` on `PATH`,
/// 3. Standard user-profile and system Python/conda locations,
/// 4. A Python interpreter on `PATH` or standard locations verified with `import pygments`.
///
/// Discovery results are cached per normalized `custom_path`.
#[must_use]
pub(crate) fn discover_pygments(custom_path: Option<&str>) -> Option<PygmentsBackend> {
    static DISCOVERY_CACHE: Mutex<Option<HashMap<Option<String>, Option<PygmentsBackend>>>> =
        Mutex::new(None);

    let key = normalize_custom_path(custom_path);
    if let Ok(guard) = DISCOVERY_CACHE.lock()
        && let Some(map) = guard.as_ref()
        && let Some(cached) = map.get(&key)
    {
        return cached.clone();
    }

    let discovered = discover_pygments_uncached(key.as_deref());
    if let Ok(mut guard) = DISCOVERY_CACHE.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(key, discovered.clone());
    }
    discovered
}

fn discover_pygments_uncached(custom_path: Option<&str>) -> Option<PygmentsBackend> {
    // 1. User-specified custom path (file or directory).
    if let Some(raw) = custom_path {
        let candidate = PathBuf::from(raw);
        if let Some(backend) = resolve_custom_pygments_path(&candidate) {
            return Some(backend);
        }
    }

    // 2. `pygmentize` on `PATH`.
    let cli_names: &[&str] = if cfg!(windows) {
        &["pygmentize.exe", "pygmentize.cmd", "pygmentize"]
    } else {
        &["pygmentize"]
    };
    if let Some(found) = find_executable_on_path(cli_names) {
        return Some(PygmentsBackend::PygmentizeCli(found));
    }

    // 3. Standard user-profile and system install directories.
    for candidate in standard_pygmentize_candidates() {
        if candidate.is_file() {
            return Some(PygmentsBackend::PygmentizeCli(candidate));
        }
    }

    // 4. Fallback: Python interpreter with `pygments` importable.
    let python_names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    if let Some(python) = find_executable_on_path(python_names)
        && !is_windows_store_stub(&python)
        && probe_python_has_pygments(&python)
    {
        return Some(PygmentsBackend::PythonModule(python));
    }
    for candidate in standard_python_candidates() {
        if candidate.is_file()
            && !is_windows_store_stub(&candidate)
            && probe_python_has_pygments(&candidate)
        {
            return Some(PygmentsBackend::PythonModule(candidate));
        }
    }

    None
}

fn resolve_custom_pygments_path(path: &Path) -> Option<PygmentsBackend> {
    if path.is_file() {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if stem.starts_with("python") || stem.starts_with("pypy") {
            return probe_python_has_pygments(path)
                .then(|| PygmentsBackend::PythonModule(path.to_path_buf()));
        }
        return Some(PygmentsBackend::PygmentizeCli(path.to_path_buf()));
    }
    if !path.is_dir() {
        return None;
    }

    let cli_names: &[&str] = if cfg!(windows) {
        &["pygmentize.exe", "pygmentize.cmd", "pygmentize"]
    } else {
        &["pygmentize"]
    };
    for dir in [path.to_path_buf(), path.join("Scripts"), path.join("bin")] {
        for name in cli_names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(PygmentsBackend::PygmentizeCli(candidate));
            }
        }
    }

    let python_names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    for dir in [path.to_path_buf(), path.join("bin")] {
        for name in python_names {
            let candidate = dir.join(name);
            if candidate.is_file() && probe_python_has_pygments(&candidate) {
                return Some(PygmentsBackend::PythonModule(candidate));
            }
        }
    }

    None
}

fn find_executable_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn standard_pygmentize_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let conda_roots = ["anaconda3", "miniconda3", "miniforge3", "mambaforge"];

    if cfg!(windows) {
        for var in ["USERPROFILE", "LOCALAPPDATA", "PROGRAMDATA"] {
            if let Some(base) = env::var_os(var) {
                let base_path = PathBuf::from(base);
                for root in conda_roots {
                    out.push(base_path.join(root).join("Scripts").join("pygmentize.exe"));
                }
            }
        }
        if let Some(profile) = env::var_os("USERPROFILE") {
            let profile_path = PathBuf::from(profile);
            out.push(
                profile_path
                    .join(".local")
                    .join("bin")
                    .join("pygmentize.exe"),
            );
        }
        if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
            let py_root = PathBuf::from(local_app_data)
                .join("Programs")
                .join("Python");
            for py_dir in sorted_python_version_dirs(&py_root) {
                out.push(py_dir.join("Scripts").join("pygmentize.exe"));
            }
        }
    } else {
        out.push(PathBuf::from("/usr/bin/pygmentize"));
        out.push(PathBuf::from("/usr/local/bin/pygmentize"));
        out.push(PathBuf::from("/opt/homebrew/bin/pygmentize"));
        if let Some(home) = env::var_os("HOME") {
            let home_path = PathBuf::from(home);
            out.push(home_path.join(".local").join("bin").join("pygmentize"));
            for root in conda_roots {
                out.push(home_path.join(root).join("bin").join("pygmentize"));
            }
        }
    }
    out
}

fn standard_python_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let conda_roots = ["anaconda3", "miniconda3", "miniforge3", "mambaforge"];

    if cfg!(windows) {
        for var in ["USERPROFILE", "LOCALAPPDATA", "PROGRAMDATA"] {
            if let Some(base) = env::var_os(var) {
                let base_path = PathBuf::from(base);
                for root in conda_roots {
                    out.push(base_path.join(root).join("python.exe"));
                }
            }
        }
        if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
            let py_root = PathBuf::from(local_app_data)
                .join("Programs")
                .join("Python");
            for py_dir in sorted_python_version_dirs(&py_root) {
                out.push(py_dir.join("python.exe"));
            }
        }
    } else {
        out.push(PathBuf::from("/usr/bin/python3"));
        out.push(PathBuf::from("/usr/local/bin/python3"));
        out.push(PathBuf::from("/opt/homebrew/bin/python3"));
        if let Some(home) = env::var_os("HOME") {
            let home_path = PathBuf::from(home);
            for root in conda_roots {
                out.push(home_path.join(root).join("bin").join("python"));
            }
        }
    }
    out
}

fn sorted_python_version_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|d| d.path()))
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.to_ascii_lowercase().starts_with("python"))
        })
        .collect();
    // Reverse lexical sort so newer Python versions (e.g. Python313) are preferred over older ones.
    dirs.sort_by(|a, b| b.cmp(a));
    dirs
}

fn is_windows_store_stub(path: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    path.to_string_lossy()
        .to_ascii_lowercase()
        .contains("windowsapps")
}

fn build_python_probe_command(python: &Path) -> Command {
    let mut cmd = Command::new(python);
    cmd.args(["-I", "-c", "import pygments"])
        .current_dir(safe_helper_cwd())
        .env("PYTHONSAFEPATH", "1")
        .env_remove("PYTHONPATH")
        .env_remove("PYTHONSTARTUP")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    suppress_console_window(&mut cmd);
    cmd
}

fn probe_python_has_pygments(python: &Path) -> bool {
    build_python_probe_command(python)
        .status()
        .is_ok_and(|status| status.success())
}

/// Parses `pygmentize -l <lang> -f raw` output into valid, non-overlapping UTF-8 byte ranges
/// in `source`, normalizing CRLF line endings and merging adjacent identical tokens.
#[must_use]
pub(crate) fn parse_pygments_raw_tokens(
    source: &str,
    raw_output: &str,
) -> Vec<(Range<usize>, PygmentsToken)> {
    if source.is_empty() || raw_output.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<(Range<usize>, PygmentsToken)> = Vec::new();
    let mut cursor: usize = 0;
    let mut checked_bom = false;

    for raw_line in raw_output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let Some((token_path, repr_literal)) = line.split_once('\t') else {
            continue;
        };
        let Some(decoded) = unescape_python_repr(repr_literal) else {
            continue;
        };
        if decoded.is_empty() {
            continue;
        }

        if !checked_bom {
            checked_bom = true;
            if source.starts_with('\u{FEFF}') && !decoded.starts_with('\u{FEFF}') {
                cursor = '\u{FEFF}'.len_utf8();
            }
        }

        let Some(span) = advance_source_span(source, &mut cursor, &decoded) else {
            continue;
        };

        let token = PygmentsToken::from_pygments_path(token_path);
        if token == PygmentsToken::Plain {
            continue;
        }

        push_merged_span(&mut out, span, token);
    }

    out
}

/// Advances `cursor` through `source` matching `decoded`, accommodating `\r\n` / `\r`
/// normalization and ignoring Pygments' synthetic trailing `\n` past EOF.
fn advance_source_span(source: &str, cursor: &mut usize, decoded: &str) -> Option<Range<usize>> {
    let mut start = *cursor;
    let mut pos = *cursor;
    let mut matched_any = false;

    for expected in decoded.chars() {
        if pos >= source.len() {
            break;
        }
        let rest = &source[pos..];
        if expected == '\n' {
            if rest.starts_with("\r\n") {
                pos += 2;
                matched_any = true;
            } else if rest.starts_with('\n') || rest.starts_with('\r') {
                pos += 1;
                matched_any = true;
            } else {
                break;
            }
        } else if let Some(actual) = rest.chars().next() {
            if actual == expected {
                pos += actual.len_utf8();
                matched_any = true;
            } else if let Some(rel) = find_char_within_window(rest, expected, 16) {
                if !matched_any {
                    start = pos + rel;
                }
                pos += rel + expected.len_utf8();
                matched_any = true;
            } else {
                break;
            }
        }
    }

    *cursor = pos;
    if matched_any
        && start < pos
        && pos <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(pos)
    {
        Some(start..pos)
    } else {
        None
    }
}

fn find_char_within_window(haystack: &str, needle: char, max_bytes: usize) -> Option<usize> {
    for (byte_idx, ch) in haystack.char_indices() {
        if byte_idx > max_bytes {
            break;
        }
        if ch == needle {
            return Some(byte_idx);
        }
    }
    None
}

/// Unescapes a Python `repr()` string literal (single- or double-quoted, with optional `r`/`u`
/// prefix and standard `\n`, `\r`, `\t`, `\\`, `\'`, `\"`, `\xHH`, `\uHHHH`, `\UHHHHHHHH`,
/// and octal escapes).
fn unescape_python_repr(repr: &str) -> Option<String> {
    let trimmed = repr.trim();
    let (is_raw, quoted) = if let Some(rest) = trimmed
        .strip_prefix('r')
        .or_else(|| trimmed.strip_prefix('R'))
    {
        (true, rest)
    } else if let Some(rest) = trimmed
        .strip_prefix('u')
        .or_else(|| trimmed.strip_prefix('U'))
    {
        (false, rest)
    } else {
        (false, trimmed)
    };

    let quote = quoted.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = quoted.strip_prefix(quote)?.strip_suffix(quote)?;
    if is_raw {
        return Some(inner.to_owned());
    }

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let Some(esc) = chars.next() else {
            out.push('\\');
            break;
        };
        match esc {
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'a' => out.push('\u{0007}'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000C}'),
            'v' => out.push('\u{000B}'),
            'x' => {
                if let Some(decoded) = parse_hex_escape(&mut chars, 2) {
                    out.push(decoded);
                } else {
                    out.push_str("\\x");
                }
            }
            'u' => {
                if let Some(decoded) = parse_hex_escape(&mut chars, 4) {
                    out.push(decoded);
                } else {
                    out.push_str("\\u");
                }
            }
            'U' => {
                if let Some(decoded) = parse_hex_escape(&mut chars, 8) {
                    out.push(decoded);
                } else {
                    out.push_str("\\U");
                }
            }
            '0'..='7' => {
                let mut value = u32::from(esc as u8 - b'0');
                for _ in 0..2 {
                    if let Some(&next) = chars.peek()
                        && ('0'..='7').contains(&next)
                    {
                        chars.next();
                        value = (value << 3) | u32::from(next as u8 - b'0');
                    } else {
                        break;
                    }
                }
                out.push(char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    Some(out)
}

fn parse_hex_escape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    digits: usize,
) -> Option<char> {
    let mut value: u32 = 0;
    for _ in 0..digits {
        let &ch = chars.peek()?;
        let digit = ch.to_digit(16)?;
        chars.next();
        value = (value << 4) | digit;
    }
    Some(char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER))
}

/// Parses `pygmentize -L lexers` stdout into a list of [`CodeLanguage`] entries, skipping
/// internal lexers with empty alias lists (`* :`).
#[must_use]
pub(crate) fn parse_pygments_lexer_list(output: &str) -> Vec<CodeLanguage> {
    let mut languages = Vec::new();
    let mut pending_aliases: Option<Vec<String>> = None;

    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("* ") {
            pending_aliases = None;
            if let Some(alias_part) = rest.trim_end().strip_suffix(':') {
                let mut aliases = Vec::new();
                for part in alias_part.split(',') {
                    push_unique_alias(&mut aliases, part);
                }
                if !aliases.is_empty() {
                    pending_aliases = Some(aliases);
                }
            }
            continue;
        }

        if let Some(aliases) = pending_aliases.take() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let display_name = trimmed
                .split_once(" (filenames ")
                .map_or(trimmed, |(name, _)| name)
                .trim();
            if display_name.is_empty() {
                continue;
            }
            let Some(primary) = aliases.first().cloned() else {
                continue;
            };
            languages.push(CodeLanguage {
                name: display_name.to_owned(),
                alias: primary,
                aliases,
            });
        }
    }

    languages
}

/// Sanitizes a language identifier before passing it to `pygmentize -l <lang>`.
fn sanitize_pygments_language(raw: &str) -> Option<&str> {
    let token = first_fence_token(raw.trim());
    if token.is_empty()
        || token.len() > MAX_LANGUAGE_LEN
        || token.starts_with('-')
        || is_plain_language(token)
    {
        return None;
    }
    let valid = token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'#' | b'-' | b'_' | b'.' | b'/'));
    valid.then_some(token)
}

/// Highlights `source` using the discovered external Pygments `backend`, storing successful
/// results in a bounded thread-safe LRU cache.
#[must_use]
pub(crate) fn highlight_with_pygments(
    backend: &PygmentsBackend,
    source: &str,
    language: &str,
) -> Option<Vec<(Range<usize>, PygmentsToken)>> {
    let clean_lang = sanitize_pygments_language(language)?;
    if source.is_empty() {
        return Some(Vec::new());
    }
    if source.len() > MAX_PYGMENTS_SOURCE_BYTES {
        return None;
    }

    let cache_key = CacheKey::new(&clean_lang.to_ascii_lowercase(), source);
    if let Ok(mut cache) = PYGMENTS_CACHE.lock()
        && let Some(hit) = cache.get(&cache_key)
    {
        return Some(hit);
    }

    let mut cmd = backend.command();
    cmd.args([
        "-l",
        clean_lang,
        "-f",
        "raw",
        "-O",
        "encoding=utf-8,outencoding=utf-8",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().ok()?;
    let stdin = child.stdin.take();
    let output = std::thread::scope(|scope| {
        if let Some(mut pipe) = stdin {
            scope.spawn(move || {
                let _ = pipe.write_all(source.as_bytes());
            });
        }
        child.wait_with_output()
    })
    .ok()?;

    if !output.status.success() {
        return None;
    }

    let raw_stdout = String::from_utf8_lossy(&output.stdout);
    let spans = parse_pygments_raw_tokens(source, &raw_stdout);
    if let Ok(mut cache) = PYGMENTS_CACHE.lock() {
        cache.insert(cache_key, spans.clone());
    }
    Some(spans)
}

/// Global cache of loaded Pygments lexer catalogs keyed by normalized `custom_path`.
static PYGMENTS_LANGUAGES_CACHE: Mutex<Option<(Option<String>, Vec<CodeLanguage>)>> =
    Mutex::new(None);

/// Returns previously loaded Pygments lexers for `custom_path` without spawning a subprocess.
#[must_use]
pub(crate) fn cached_pygments_languages(custom_path: Option<&str>) -> Option<Vec<CodeLanguage>> {
    let key = normalize_custom_path(custom_path);
    let guard = PYGMENTS_LANGUAGES_CACHE.lock().ok()?;
    match guard.as_ref() {
        Some((cached_key, langs)) if cached_key == &key => Some(langs.clone()),
        _ => None,
    }
}

/// Loads and caches the full lexer catalog from a discovered external Pygments installation.
///
/// Intended to be invoked off the UI thread (e.g. inside a blocking worker task).
#[must_use]
pub(crate) fn load_pygments_languages(custom_path: Option<&str>) -> Vec<CodeLanguage> {
    if let Some(cached) = cached_pygments_languages(custom_path) {
        return cached;
    }

    let key = normalize_custom_path(custom_path);
    let loaded = discover_pygments(key.as_deref())
        .and_then(|backend| {
            let mut cmd = backend.command();
            cmd.args(["-L", "lexers"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let output = cmd.output().ok()?;
            if !output.status.success() {
                return None;
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            Some(parse_pygments_lexer_list(&stdout))
        })
        .unwrap_or_default();

    if let Ok(mut guard) = PYGMENTS_LANGUAGES_CACHE.lock() {
        *guard = Some((key, loaded.clone()));
    }
    loaded
}

/// Returns the shared bundled `two-face` syntax set, initialized once per process.
fn syntax_set() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

/// Resolves a Markdown fence language string to a bundled `syntect` syntax definition.
fn find_builtin_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let trimmed = language.trim();
    if trimmed.is_empty() || is_plain_language(trimmed) {
        return None;
    }
    find_builtin_syntax_token(trimmed).or_else(|| {
        let first = first_fence_token(trimmed);
        if first.len() < trimmed.len() && !is_plain_language(first) {
            find_builtin_syntax_token(first)
        } else {
            None
        }
    })
}

fn find_builtin_syntax_token(token: &str) -> Option<&'static SyntaxReference> {
    let lower = token.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "py" | "python" | "python3" | "py3" | "pyw" | "pyi" | "ipython" => "py",
        "rs" | "rust" => "rs",
        "ts" | "typescript" => "ts",
        "tsx" | "typescriptreact" | "jsx" => "tsx",
        "js" | "javascript" | "mjs" | "cjs" | "ecmascript" => "js",
        "sh" | "bash" | "zsh" | "ksh" | "shell" | "shellscript" | "console" | "shellsession" => {
            "sh"
        }
        "ps1" | "powershell" | "pwsh" | "posh" | "psm1" | "psd1" => "PowerShell",
        "glsl" | "opengl" | "opengl shading language" | "vert" | "frag" | "geom" | "comp" => "glsl",
        "objc" | "objective-c" | "objectivec" | "obj-c" => "Objective-C",
        "objc++" | "objective-c++" | "obj-c++" | "mm" => "Objective-C++",
        "protobuf" | "proto" => "proto",
        "fortran" | "f90" | "f95" | "f03" | "f08" | "f77" => "f90",
        "matlab" | "octave" => "MATLAB",
        "tex" | "latex" => "tex",
        "md" | "markdown" | "mkd" | "mkdown" => "md",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "json" | "jsonc" | "json5" => "json",
        "sql" | "mysql" | "postgresql" | "postgres" | "sqlite" => "sql",
        "c" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "c#" | "csharp" | "cs" => "cs",
        "f#" | "fsharp" => "F#",
        "go" | "golang" => "go",
        "java" => "java",
        "html" | "htm" | "xhtml" | "vue" | "svelte" => "html",
        "css" => "css",
        "scss" => "scss",
        "xml" | "svg" | "plist" | "xsl" | "atom" => "xml",
        "php" | "php-template" => "php",
        "perl" | "pl" => "pl",
        "rb" | "ruby" => "rb",
        "diff" | "patch" => "diff",
        "docker" | "dockerfile" => "Dockerfile",
        "make" | "makefile" => "Makefile",
        "bat" | "cmd" | "dos" | "batch" => "bat",
        "asm" | "x86asm" | "nasm" => "asm",
        "scheme" | "scm" => "scm",
        "delphi" | "pascal" | "pas" => "pas",
        "django" | "jinja" | "jinja2" => "jinja",
        "nginx" | "nginxconf" => "nginx",
        "apache" | "apacheconf" => "htaccess",
        "osascript" | "applescript" => "applescript",
        "properties" | "jproperties" | "ini" | "cfg" | "conf" => "ini",
        _ => token,
    };

    let set = syntax_set();
    set.find_syntax_by_name(mapped)
        .or_else(|| set.find_syntax_by_token(mapped))
        .filter(|syntax| syntax.name != PLAIN_TEXT_NAME)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeClass {
    Fixed(PygmentsToken),
    Operator,
    StorageAmbig,
}

fn classify_scope(scope: Scope) -> Option<ScopeClass> {
    static SCOPE_CACHE: Mutex<Option<HashMap<Scope, Option<ScopeClass>>>> = Mutex::new(None);
    if let Ok(guard) = SCOPE_CACHE.lock()
        && let Some(map) = guard.as_ref()
        && let Some(&cached) = map.get(&scope)
    {
        return cached;
    }

    let computed = classify_scope_str(&scope.build_string());
    if let Ok(mut guard) = SCOPE_CACHE.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(scope, computed);
    }
    computed
}

fn classify_scope_str(scope: &str) -> Option<ScopeClass> {
    if has_dot_prefix(scope, "meta.object-literal.key") || has_dot_prefix(scope, "meta.mapping.key")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameAttribute));
    }
    if has_dot_prefix(scope, "punctuation.definition.comment")
        || has_dot_prefix(scope, "punctuation.definition.string")
        || has_dot_prefix(scope, "punctuation.definition.variable")
    {
        return None;
    }
    if has_dot_prefix(scope, "punctuation") {
        return Some(ScopeClass::Fixed(PygmentsToken::Punctuation));
    }
    if has_dot_prefix(scope, "invalid") {
        return Some(ScopeClass::Fixed(PygmentsToken::Error));
    }
    if has_dot_prefix(scope, "meta")
        || has_dot_prefix(scope, "source")
        || has_dot_prefix(scope, "text")
    {
        return None;
    }
    if has_dot_prefix(scope, "comment") {
        return Some(ScopeClass::Fixed(PygmentsToken::Comment));
    }
    if has_dot_prefix(scope, "constant.character.escape") {
        return Some(ScopeClass::Fixed(PygmentsToken::StringEscape));
    }
    if has_dot_prefix(scope, "string") {
        return Some(ScopeClass::Fixed(PygmentsToken::StringLit));
    }
    if has_dot_prefix(scope, "constant.numeric") {
        return Some(ScopeClass::Fixed(PygmentsToken::Number));
    }
    if has_dot_prefix(scope, "constant.language") {
        return Some(ScopeClass::Fixed(PygmentsToken::Keyword));
    }
    if has_dot_prefix(scope, "constant")
        || has_dot_prefix(scope, "support.constant")
        || has_dot_prefix(scope, "variable.other.constant")
        || has_dot_prefix(scope, "entity.name.constant")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::Number));
    }
    if has_dot_prefix(scope, "entity.name.function.decorator")
        || has_dot_prefix(scope, "entity.name.function.macro")
        || has_dot_prefix(scope, "variable.annotation")
        || has_dot_prefix(scope, "support.macro")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameDecorator));
    }
    if has_dot_prefix(scope, "support.function.builtin") {
        return Some(ScopeClass::Fixed(PygmentsToken::NameBuiltin));
    }
    if has_dot_prefix(scope, "entity.name.function")
        || has_dot_prefix(scope, "support.function")
        || has_dot_prefix(scope, "variable.function")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameFunction));
    }
    if has_dot_prefix(scope, "entity.name.namespace")
        || has_dot_prefix(scope, "entity.name.module")
        || has_dot_prefix(scope, "support.module")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameNamespace));
    }
    if has_dot_prefix(scope, "entity.name.class")
        || has_dot_prefix(scope, "entity.name.struct")
        || has_dot_prefix(scope, "entity.name.enum")
        || has_dot_prefix(scope, "entity.name.trait")
        || has_dot_prefix(scope, "entity.name.type")
        || has_dot_prefix(scope, "entity.name.interface")
        || has_dot_prefix(scope, "entity.other.inherited-class")
        || has_dot_prefix(scope, "support.class")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameClass));
    }
    if has_dot_prefix(scope, "entity.name.tag") {
        return Some(ScopeClass::Fixed(PygmentsToken::NameTag));
    }
    if has_dot_prefix(scope, "entity.other.attribute-name")
        || has_dot_prefix(scope, "support.type.property-name")
        || has_dot_prefix(scope, "variable.other.member")
        || has_dot_prefix(scope, "variable.other.property")
        || has_dot_prefix(scope, "variable.other.object.property")
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameAttribute));
    }
    if has_dot_prefix(scope, "variable.parameter")
        || has_dot_prefix(scope, "variable.language")
        || (has_dot_prefix(scope, "variable.other")
            && (scope.ends_with(".shell")
                || scope.ends_with(".bash")
                || scope.ends_with(".php")
                || scope.ends_with(".perl")))
    {
        return Some(ScopeClass::Fixed(PygmentsToken::NameVariable));
    }
    if has_dot_prefix(scope, "support.type") {
        return Some(ScopeClass::Fixed(PygmentsToken::KeywordType));
    }
    if has_dot_prefix(scope, "keyword.operator.word") {
        return Some(ScopeClass::Fixed(PygmentsToken::OperatorWord));
    }
    if has_dot_prefix(scope, "keyword.operator") {
        return Some(ScopeClass::Operator);
    }
    if has_dot_prefix(scope, "storage.type") {
        if let Some(sub) = scope.strip_prefix("storage.type.") {
            if scope.split('.').count() <= 3 {
                return Some(ScopeClass::StorageAmbig);
            }
            const DECL_SUBS: &[&str] = &[
                "class",
                "enum",
                "function",
                "impl",
                "interface",
                "module",
                "namespace",
                "struct",
                "trait",
                "type.type",
                "union",
                "def",
                "fn",
            ];
            if DECL_SUBS.iter().any(|prefix| has_dot_prefix(sub, prefix)) {
                return Some(ScopeClass::Fixed(PygmentsToken::Keyword));
            }
            return Some(ScopeClass::Fixed(PygmentsToken::KeywordType));
        }
        return Some(ScopeClass::StorageAmbig);
    }
    if has_dot_prefix(scope, "keyword") || has_dot_prefix(scope, "storage") {
        return Some(ScopeClass::Fixed(PygmentsToken::Keyword));
    }
    if has_dot_prefix(scope, "markup.heading") || has_dot_prefix(scope, "entity.name.section") {
        return Some(ScopeClass::Fixed(PygmentsToken::GenericHeading));
    }
    if has_dot_prefix(scope, "markup.inserted") {
        return Some(ScopeClass::Fixed(PygmentsToken::GenericInserted));
    }
    if has_dot_prefix(scope, "markup.deleted") {
        return Some(ScopeClass::Fixed(PygmentsToken::GenericDeleted));
    }
    if has_dot_prefix(scope, "entity.name") {
        return Some(ScopeClass::Fixed(PygmentsToken::NameFunction));
    }
    None
}

fn scope_stack_token(scopes: &ScopeStack, text: &str) -> Option<PygmentsToken> {
    let class = scopes
        .as_slice()
        .iter()
        .rev()
        .find_map(|&scope| classify_scope(scope))?;
    match class {
        ScopeClass::Fixed(token) => Some(token),
        ScopeClass::Operator => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
                Some(PygmentsToken::OperatorWord)
            } else {
                Some(PygmentsToken::Operator)
            }
        }
        ScopeClass::StorageAmbig => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            const DECLARING: &[&str] = &[
                "let",
                "const",
                "var",
                "static",
                "mut",
                "fn",
                "func",
                "function",
                "def",
                "class",
                "struct",
                "enum",
                "union",
                "trait",
                "impl",
                "type",
                "interface",
                "module",
                "mod",
                "namespace",
                "typedef",
                "val",
                "extern",
                "async",
            ];
            if DECLARING.contains(&trimmed) {
                Some(PygmentsToken::Keyword)
            } else {
                Some(PygmentsToken::KeywordType)
            }
        }
    }
}

/// Highlights `source` synchronously using the bundled pure-Rust `syntect` + `two-face` engine
/// with a bounded LRU cache.
///
/// Returns an empty vector when `language` is `None`, plain text, or unsupported.
#[must_use]
pub(crate) fn highlight_builtin(
    source: &str,
    language: Option<&str>,
) -> Vec<(Range<usize>, PygmentsToken)> {
    if source.is_empty() || source.len() > MAX_BUILTIN_SOURCE_BYTES {
        return Vec::new();
    }
    let Some(raw_lang) = language.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Some(syntax) = find_builtin_syntax(raw_lang) else {
        return Vec::new();
    };

    let cache_key = CacheKey::new(&syntax.name, source);
    if let Ok(mut cache) = BUILTIN_CACHE.lock()
        && let Some(hit) = cache.get(&cache_key)
    {
        return hit;
    }

    let set = syntax_set();
    let mut state = ParseState::new(syntax);
    let mut scopes = ScopeStack::new();
    let mut spans: Vec<(Range<usize>, PygmentsToken)> = Vec::new();
    let mut offset: usize = 0;

    for line in LinesWithEndings::from(source) {
        if let Ok(ops) = state.parse_line(line, set) {
            let mut cursor: usize = 0;
            for (index, op) in ops {
                let end = index.min(line.len());
                if end > cursor {
                    let range = (offset + cursor)..(offset + end);
                    if let Some(slice) = source.get(range.clone())
                        && let Some(token) = scope_stack_token(&scopes, slice)
                        && token != PygmentsToken::Plain
                    {
                        push_merged_span(&mut spans, range, token);
                    }
                }
                let _ = scopes.apply(&op);
                cursor = end;
            }
            if line.len() > cursor {
                let range = (offset + cursor)..(offset + line.len());
                if let Some(slice) = source.get(range.clone())
                    && let Some(token) = scope_stack_token(&scopes, slice)
                    && token != PygmentsToken::Plain
                {
                    push_merged_span(&mut spans, range, token);
                }
            }
        }
        offset += line.len();
    }

    if let Ok(mut cache) = BUILTIN_CACHE.lock() {
        cache.insert(cache_key, spans.clone());
    }
    spans
}

/// Output of a fast synchronous highlight pass for UI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HighlightResult {
    /// Non-overlapping, ascending byte ranges in the highlighted source paired with their token.
    pub(crate) spans: Vec<(Range<usize>, PygmentsToken)>,
    /// `true` when `spans` came from the external Pygments cache rather than the built-in engine.
    pub(crate) via_pygments: bool,
}

/// Highlights `source` immediately for the UI thread: returns a cached Pygments result when
/// already warm in memory, otherwise falls back to the instant pure-Rust built-in highlighter.
#[must_use]
pub(crate) fn highlight_sync_fast(source: &str, language: Option<&str>) -> HighlightResult {
    if !source.is_empty()
        && let Some(clean_lang) = language.and_then(sanitize_pygments_language)
    {
        let key = CacheKey::new(&clean_lang.to_ascii_lowercase(), source);
        if let Ok(mut cache) = PYGMENTS_CACHE.lock()
            && let Some(spans) = cache.get(&key)
        {
            return HighlightResult {
                spans,
                via_pygments: true,
            };
        }
    }

    HighlightResult {
        spans: highlight_builtin(source, language),
        via_pygments: false,
    }
}

/// Runs external Pygments highlighting on a background thread and warms the in-memory cache.
///
/// Returns `None` if Pygments is unavailable, `language` is invalid/plain, or the subprocess fails.
#[must_use]
pub(crate) fn highlight_pygments_blocking(
    source: &str,
    language: &str,
    custom_path: Option<&str>,
) -> Option<Vec<(Range<usize>, PygmentsToken)>> {
    let backend = discover_pygments(custom_path)?;
    highlight_with_pygments(&backend, source, language)
}

/// Horizontal column alignment for a Markdown table column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TableAlign {
    /// Left-aligned column (`:---`).
    Left,
    /// Center-aligned column (`:---:`).
    Center,
    /// Right-aligned column (`---:`).
    Right,
}

/// Output format for copying or exporting a Markdown table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum TableCopyFormat {
    /// GitHub Flavored Markdown pipe table.
    #[default]
    Markdown,
    /// RFC 4180 Comma-Separated Values.
    Csv,
    /// Tab-Separated Values.
    Tsv,
}

impl TableCopyFormat {
    /// All selectable table export formats in menu display order.
    pub(crate) const ALL: [Self; 3] = [Self::Markdown, Self::Csv, Self::Tsv];

    /// Returns the localization key for this format's display label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Markdown => "markdown.table.format.markdown",
            Self::Csv => "markdown.table.format.csv",
            Self::Tsv => "markdown.table.format.tsv",
        }
    }

    /// Returns the short canonical display name for this format.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn format_name(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
        }
    }

    /// Parses a format string, defaulting to [`Self::Markdown`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn parse(value: Option<&str>) -> Self {
        let Some(raw) = value.map(str::trim) else {
            return Self::Markdown;
        };
        if raw.eq_ignore_ascii_case("csv") {
            Self::Csv
        } else if raw.eq_ignore_ascii_case("tsv") || raw.eq_ignore_ascii_case("tab") {
            Self::Tsv
        } else {
            Self::Markdown
        }
    }

    /// Returns whether this format matches a case-insensitive search `query`.
    #[must_use]
    pub(crate) fn search_matches(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let keywords: &[&str] = match self {
            Self::Markdown => &["markdown", "md", "gfm", "pipe", "table"],
            Self::Csv => &["csv", "comma", "spreadsheet"],
            Self::Tsv => &["tsv", "tab", "spreadsheet"],
        };
        keywords.iter().any(|kw| kw.contains(&q))
    }
}

/// Formats table `headers` and `rows` with column `alignments` into Markdown, CSV, or TSV.
#[must_use]
pub(crate) fn format_markdown_table(
    headers: &[String],
    rows: &[Vec<String>],
    alignments: &[Option<TableAlign>],
    format: TableCopyFormat,
) -> String {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(alignments.len());
    if col_count == 0 {
        return String::new();
    }

    match format {
        TableCopyFormat::Markdown => format_gfm_pipe_table(headers, rows, alignments, col_count),
        TableCopyFormat::Csv => format_csv_table(headers, rows, col_count),
        TableCopyFormat::Tsv => format_tsv_table(headers, rows, col_count),
    }
}

fn format_gfm_pipe_table(
    headers: &[String],
    rows: &[Vec<String>],
    alignments: &[Option<TableAlign>],
    col_count: usize,
) -> String {
    let header_cells: Vec<String> = (0..col_count)
        .map(|c| normalize_gfm_cell(headers.get(c).map_or("", String::as_str)))
        .collect();
    let body_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            (0..col_count)
                .map(|c| normalize_gfm_cell(row.get(c).map_or("", String::as_str)))
                .collect()
        })
        .collect();

    let mut widths: Vec<usize> = (0..col_count)
        .map(|c| {
            let align = alignments.get(c).copied().flatten();
            let min_width = match align {
                Some(TableAlign::Center) => 5,
                Some(TableAlign::Left | TableAlign::Right) => 4,
                None => 3,
            };
            header_cells[c].chars().count().max(min_width)
        })
        .collect();

    for row in &body_rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(cell.chars().count());
        }
    }

    let mut lines = Vec::with_capacity(body_rows.len() + 2);
    lines.push(format_gfm_row(&header_cells, &widths, alignments));

    let sep_cells: Vec<String> = (0..col_count)
        .map(|c| {
            let w = widths[c];
            match alignments.get(c).copied().flatten() {
                None => "-".repeat(w),
                Some(TableAlign::Left) => format!(":{}", "-".repeat(w.saturating_sub(1).max(2))),
                Some(TableAlign::Right) => format!("{}:", "-".repeat(w.saturating_sub(1).max(2))),
                Some(TableAlign::Center) => {
                    format!(":{}:", "-".repeat(w.saturating_sub(2).max(1)))
                }
            }
        })
        .collect();
    lines.push(format!("| {} |", sep_cells.join(" | ")));

    for row in &body_rows {
        lines.push(format_gfm_row(row, &widths, alignments));
    }

    lines.join("\n")
}

fn format_gfm_row(cells: &[String], widths: &[usize], alignments: &[Option<TableAlign>]) -> String {
    let mut out = String::from("|");
    for (c, cell) in cells.iter().enumerate() {
        let width = widths[c];
        let len = cell.chars().count();
        let pad = width.saturating_sub(len);
        let align = alignments.get(c).copied().flatten();
        out.push(' ');
        match align {
            Some(TableAlign::Right) => {
                out.extend(std::iter::repeat_n(' ', pad));
                out.push_str(cell);
            }
            Some(TableAlign::Center) => {
                let left = pad / 2;
                let right = pad - left;
                out.extend(std::iter::repeat_n(' ', left));
                out.push_str(cell);
                out.extend(std::iter::repeat_n(' ', right));
            }
            None | Some(TableAlign::Left) => {
                out.push_str(cell);
                out.extend(std::iter::repeat_n(' ', pad));
            }
        }
        out.push_str(" |");
    }
    out
}

fn normalize_gfm_cell(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    let mut prev_backslash = false;
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("<br>");
                prev_backslash = false;
            }
            '\n' => {
                out.push_str("<br>");
                prev_backslash = false;
            }
            '|' => {
                if !prev_backslash {
                    out.push('\\');
                }
                out.push('|');
                prev_backslash = false;
            }
            '\\' => {
                out.push('\\');
                prev_backslash = !prev_backslash;
            }
            other => {
                out.push(other);
                prev_backslash = false;
            }
        }
    }
    out
}

fn format_csv_table(headers: &[String], rows: &[Vec<String>], col_count: usize) -> String {
    let mut lines = Vec::with_capacity(rows.len() + usize::from(!headers.is_empty()));
    if !headers.is_empty() {
        lines.push(format_csv_row(headers, col_count));
    }
    for row in rows {
        lines.push(format_csv_row(row, col_count));
    }
    lines.join("\n")
}

fn format_csv_row(cells: &[String], col_count: usize) -> String {
    let mut out = String::new();
    for c in 0..col_count {
        if c > 0 {
            out.push(',');
        }
        let cell = cells.get(c).map_or("", String::as_str);
        if cell.contains([',', '"', '\n', '\r']) {
            out.push('"');
            for ch in cell.chars() {
                if ch == '"' {
                    out.push_str("\"\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
        } else {
            out.push_str(cell);
        }
    }
    out
}

fn format_tsv_table(headers: &[String], rows: &[Vec<String>], col_count: usize) -> String {
    let mut lines = Vec::with_capacity(rows.len() + usize::from(!headers.is_empty()));
    if !headers.is_empty() {
        lines.push(format_tsv_row(headers, col_count));
    }
    for row in rows {
        lines.push(format_tsv_row(row, col_count));
    }
    lines.join("\n")
}

fn format_tsv_row(cells: &[String], col_count: usize) -> String {
    let mut out = String::new();
    for c in 0..col_count {
        if c > 0 {
            out.push('\t');
        }
        let cell = cells.get(c).map_or("", String::as_str);
        let mut chars = cell.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\t' => out.push_str("\\t"),
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                        out.push_str("\\n");
                    } else {
                        out.push_str("\\r");
                    }
                }
                '\n' => out.push_str("\\n"),
                other => out.push(other),
            }
        }
    }
    out
}

fn has_dot_prefix(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn push_merged_span(
    out: &mut Vec<(Range<usize>, PygmentsToken)>,
    range: Range<usize>,
    token: PygmentsToken,
) {
    if range.is_empty() {
        return;
    }
    if let Some((last_range, last_token)) = out.last_mut()
        && last_range.end == range.start
        && *last_token == token
    {
        last_range.end = range.end;
        return;
    }
    out.push((range, token));
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    language: String,
    hash_a: u64,
    hash_b: u64,
    len: usize,
}

impl CacheKey {
    fn new(language: &str, source: &str) -> Self {
        let bytes = source.as_bytes();
        // Two independent 64-bit FNV-1a passes (forward and reverse with distinct seeds).
        let mut hash_a: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            hash_a ^= u64::from(b);
            hash_a = hash_a.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let mut hash_b: u64 = 0x8422_2325_cbf2_9ce4;
        for &b in bytes.iter().rev() {
            hash_b ^= u64::from(b);
            hash_b = hash_b.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            language: language.to_owned(),
            hash_a,
            hash_b,
            len: bytes.len(),
        }
    }
}

struct BoundedLru<K, V> {
    capacity: usize,
    entries: Vec<(K, V)>,
}

impl<K: PartialEq, V: Clone> BoundedLru<K, V> {
    const fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
        }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        let idx = self.entries.iter().rposition(|(k, _)| k == key)?;
        let last = self.entries.len() - 1;
        if idx != last {
            let entry = self.entries.remove(idx);
            self.entries.push(entry);
        }
        self.entries.last().map(|(_, v)| v.clone())
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(idx) = self.entries.iter().rposition(|(k, _)| k == &key) {
            self.entries.remove(idx);
        } else if self.entries.len() >= self.capacity && !self.entries.is_empty() {
            self.entries.remove(0);
        }
        self.entries.push((key, value));
    }
}

/// Ordered, non-overlapping UTF-8 byte-range syntax spans for a code block.
pub(crate) type HighlightSpans = Vec<(Range<usize>, PygmentsToken)>;

static PYGMENTS_CACHE: Mutex<BoundedLru<CacheKey, HighlightSpans>> =
    Mutex::new(BoundedLru::new(PYGMENTS_LRU_CAPACITY));

static BUILTIN_CACHE: Mutex<BoundedLru<CacheKey, HighlightSpans>> =
    Mutex::new(BoundedLru::new(BUILTIN_LRU_CAPACITY));

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TOKENS: [PygmentsToken; 22] = [
        PygmentsToken::Plain,
        PygmentsToken::Comment,
        PygmentsToken::Keyword,
        PygmentsToken::KeywordType,
        PygmentsToken::Operator,
        PygmentsToken::OperatorWord,
        PygmentsToken::NameFunction,
        PygmentsToken::NameClass,
        PygmentsToken::NameDecorator,
        PygmentsToken::NameBuiltin,
        PygmentsToken::NameAttribute,
        PygmentsToken::NameTag,
        PygmentsToken::NameVariable,
        PygmentsToken::NameNamespace,
        PygmentsToken::StringLit,
        PygmentsToken::StringEscape,
        PygmentsToken::Number,
        PygmentsToken::Punctuation,
        PygmentsToken::GenericInserted,
        PygmentsToken::GenericDeleted,
        PygmentsToken::GenericHeading,
        PygmentsToken::Error,
    ];

    fn token_for_word(
        spans: &[(Range<usize>, PygmentsToken)],
        source: &str,
        word: &str,
    ) -> Option<PygmentsToken> {
        let start = source.find(word)?;
        let end = start + word.len();
        spans
            .iter()
            .find(|(range, _)| range.start <= start && end <= range.end)
            .map(|(_, tok)| *tok)
    }

    #[test]
    fn style_setting_round_trips_and_defaults() {
        assert_eq!(PygmentsStyle::default(), PygmentsStyle::Auto);
        assert_eq!(PygmentsStyle::Auto.setting_value(), None);
        assert_eq!(PygmentsStyle::parse(None), PygmentsStyle::Auto);
        assert_eq!(PygmentsStyle::parse(Some("")), PygmentsStyle::Auto);
        assert_eq!(PygmentsStyle::parse(Some("unknown")), PygmentsStyle::Auto);
        assert_eq!(
            PygmentsStyle::parse(Some("github-dark")),
            PygmentsStyle::GitHubDark
        );
        assert_eq!(
            PygmentsStyle::parse(Some("Solarized-Light")),
            PygmentsStyle::SolarizedLight
        );
        for style in PygmentsStyle::ALL {
            assert_eq!(PygmentsStyle::parse(style.setting_value()), style);
            assert!(
                style
                    .label_key()
                    .starts_with("settings.markdown_code_style.")
            );
        }
    }

    #[test]
    fn all_styles_meet_wcag_aa_on_light_and_dark_paper() {
        let light_paper = (0xFF, 0xFF, 0xFF);
        let light_ink = (0x1A, 0x1A, 0x1A);
        let dark_paper = (0x1E, 0x1E, 0x1E);
        let dark_ink = (0xDC, 0xDC, 0xDC);

        for style in PygmentsStyle::ALL {
            for token in ALL_TOKENS {
                let on_light = style.token_rgb(token, false, light_paper, light_ink);
                let light_ratio = contrast(
                    [on_light.0, on_light.1, on_light.2],
                    [light_paper.0, light_paper.1, light_paper.2],
                );
                assert!(
                    light_ratio >= AA_TEXT - 0.02,
                    "light contrast failed for {style:?}/{token:?}: {light_ratio:.2} ({on_light:?})"
                );

                let on_dark = style.token_rgb(token, true, dark_paper, dark_ink);
                let dark_ratio = contrast(
                    [on_dark.0, on_dark.1, on_dark.2],
                    [dark_paper.0, dark_paper.1, dark_paper.2],
                );
                assert!(
                    dark_ratio >= AA_TEXT - 0.02,
                    "dark contrast failed for {style:?}/{token:?}: {dark_ratio:.2} ({on_dark:?})"
                );
            }
        }
    }

    #[test]
    fn token_italic_and_bold_flags() {
        assert!(PygmentsToken::Comment.is_italic());
        assert!(!PygmentsToken::Keyword.is_italic());
        assert!(PygmentsToken::Keyword.is_bold());
        assert!(PygmentsToken::OperatorWord.is_bold());
        assert!(PygmentsToken::GenericHeading.is_bold());
        assert!(!PygmentsToken::StringLit.is_bold());
    }

    #[test]
    fn parse_pygments_raw_handles_escapes_unicode_crlf_and_merges() {
        let source =
            "def greet():\r\n    return 'h\u{00E9}llo \\n \u{03BB} \u{65E5}\u{672C}\u{8A9E}'";
        let raw = concat!(
            "Token.Keyword\t'def'\r\n",
            "Token.Text.Whitespace\t' '\r\n",
            "Token.Name.Function\t'greet'\r\n",
            "Token.Punctuation\t'('\r\n",
            "Token.Punctuation\t')'\r\n",
            "Token.Punctuation\t':'\r\n",
            "Token.Text.Whitespace\t'\\n'\r\n",
            "Token.Text.Whitespace\t'    '\r\n",
            "Token.Keyword\t'return'\r\n",
            "Token.Text.Whitespace\t' '\r\n",
            "Token.Literal.String.Single\t\"'\"\r\n",
            "Token.Literal.String.Single\t'h\\xe9llo '\r\n",
            "Token.Literal.String.Escape\t'\\\\n'\r\n",
            "Token.Literal.String.Single\t' \\u03bb \\u65e5\\u672c\\u8a9e'\r\n",
            "Token.Literal.String.Single\t\"'\"\r\n",
            "Token.Text.Whitespace\t'\\n'\r\n",
        );

        let spans = parse_pygments_raw_tokens(source, raw);
        let mut prev_end = 0;
        for (range, _) in &spans {
            assert!(range.start >= prev_end, "overlapping span: {range:?}");
            assert!(range.start < range.end, "empty span: {range:?}");
            assert!(source.is_char_boundary(range.start));
            assert!(source.is_char_boundary(range.end));
            prev_end = range.end;
        }

        assert_eq!(
            token_for_word(&spans, source, "def"),
            Some(PygmentsToken::Keyword)
        );
        assert_eq!(
            token_for_word(&spans, source, "greet"),
            Some(PygmentsToken::NameFunction)
        );
        assert_eq!(
            token_for_word(&spans, source, "():"),
            Some(PygmentsToken::Punctuation)
        );
        assert_eq!(
            token_for_word(&spans, source, "return"),
            Some(PygmentsToken::Keyword)
        );
        assert_eq!(
            token_for_word(&spans, source, "'h\u{00E9}llo "),
            Some(PygmentsToken::StringLit)
        );
        assert_eq!(
            token_for_word(&spans, source, "\\n"),
            Some(PygmentsToken::StringEscape)
        );
        assert_eq!(
            token_for_word(&spans, source, "\u{65E5}\u{672C}\u{8A9E}'"),
            Some(PygmentsToken::StringLit)
        );
    }

    #[test]
    fn unescape_python_repr_supports_prefixes_and_astral_escapes() {
        assert_eq!(
            unescape_python_repr(r"'\U0001f600\t\x41'").as_deref(),
            Some("\u{1F600}\tA")
        );
        assert_eq!(unescape_python_repr(r#"u"hi\n""#).as_deref(), Some("hi\n"));
        assert_eq!(unescape_python_repr(r"r'\n\t'").as_deref(), Some(r"\n\t"));
        assert_eq!(unescape_python_repr("not_a_string"), None);
    }

    #[test]
    fn parse_pygments_lexer_list_skips_blank_aliases_and_strips_filenames() {
        let sample = "\
Pygments version 2.19.2

Lexers:
~~~~~~~
* :
    JSONBareObject 
* :
    Raw token data 
* abap:
    ABAP (filenames *.abap, *.ABAP)
* glsl:
    GLSL (filenames *.vert, *.frag, *.geo)
* actionscript, as:
    ActionScript (filenames *.as)
* c++, cpp:
    C++ (GCC) (filenames *.cpp)
* prolog:
    Prolog
";
        let parsed = parse_pygments_lexer_list(sample);
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].name, "ABAP");
        assert_eq!(parsed[0].alias, "abap");
        assert_eq!(parsed[1].name, "GLSL");
        assert_eq!(parsed[1].alias, "glsl");
        assert_eq!(parsed[2].name, "ActionScript");
        assert_eq!(parsed[2].aliases, vec!["actionscript", "as"]);
        assert_eq!(parsed[3].name, "C++ (GCC)");
        assert_eq!(parsed[4].name, "Prolog");
    }

    #[test]
    fn builtin_catalog_merge_filter_and_display_name_resolution() {
        let builtin = builtin_languages();
        assert_eq!(builtin[0].name, "Plain Text");
        assert!(builtin[0].alias.is_empty());

        for expected in [
            "OpenGL Shading Language",
            "Objective-C",
            "PHP",
            "Perl",
            "PowerShell",
            "Prolog",
            "Properties",
            "ProtoBuf",
            "Python",
            "Rust",
            "C",
            "C++",
            "C#",
            "Fortran",
            "Go",
            "Java",
            "JavaScript",
            "TypeScript",
            "LaTeX",
            "MATLAB",
            "SQL",
            "TOML",
            "YAML",
            "JSON",
            "HTML",
            "CSS",
            "Bash",
        ] {
            assert!(
                builtin.iter().any(|lang| lang.name == expected),
                "missing expected built-in language: {expected}"
            );
        }

        let extra_pygments = vec![
            CodeLanguage {
                name: "GLSL".to_owned(),
                alias: "glsl".to_owned(),
                aliases: vec!["glsl".to_owned(), "geo".to_owned()],
            },
            CodeLanguage {
                name: "ABAP".to_owned(),
                alias: "abap".to_owned(),
                aliases: vec!["abap".to_owned()],
            },
        ];
        let merged = merge_languages(builtin, &extra_pygments);
        assert_eq!(merged[0].name, "Plain Text");
        assert_eq!(
            merged.iter().filter(|l| l.alias == "glsl").count(),
            1,
            "duplicate glsl entry should merge cleanly"
        );
        assert!(merged.iter().any(|l| l.name == "ABAP"));

        assert_eq!(resolve_display_name(&merged, None), "Plain Text");
        assert_eq!(resolve_display_name(&merged, Some("")), "Plain Text");
        assert_eq!(resolve_display_name(&merged, Some("text")), "Plain Text");
        assert_eq!(resolve_display_name(&merged, Some("py")), "Python");
        assert_eq!(resolve_display_name(&merged, Some("rs")), "Rust");
        assert_eq!(
            resolve_display_name(&merged, Some("glsl")),
            "OpenGL Shading Language"
        );
        assert_eq!(resolve_display_name(&merged, Some("rust,ignore")), "Rust");

        let filtered = filter_languages(&merged, "py");
        assert!(!filtered.is_empty());
        assert_eq!(filtered[0].name, "Python");
    }

    #[test]
    fn sanitize_pygments_language_blocks_flags_and_invalid_chars() {
        assert_eq!(sanitize_pygments_language("python"), Some("python"));
        assert_eq!(sanitize_pygments_language("c++"), Some("c++"));
        assert_eq!(sanitize_pygments_language("c#"), Some("c#"));
        assert_eq!(
            sanitize_pygments_language("ambienttalk/2"),
            Some("ambienttalk/2")
        );
        assert_eq!(sanitize_pygments_language("rust,no_run"), Some("rust"));
        assert_eq!(sanitize_pygments_language("-l"), None);
        assert_eq!(sanitize_pygments_language("python;rm"), None);
        assert_eq!(sanitize_pygments_language("text"), None);
        assert_eq!(sanitize_pygments_language(""), None);
    }

    #[test]
    fn builtin_highlighter_colors_rust_and_python_and_leaves_plain_empty() {
        assert!(highlight_builtin("let x = 1;", None).is_empty());
        assert!(highlight_builtin("let x = 1;", Some("text")).is_empty());
        assert!(highlight_builtin("let x = 1;", Some("plaintext")).is_empty());

        let rs = "fn main() {\n    let count: u32 = 42; // ok\n    let s = \"hi\\n\";\n}\n";
        let spans = highlight_builtin(rs, Some("rs"));
        assert!(!spans.is_empty());
        assert_eq!(
            token_for_word(&spans, rs, "fn"),
            Some(PygmentsToken::Keyword)
        );
        assert_eq!(
            token_for_word(&spans, rs, "main"),
            Some(PygmentsToken::NameFunction)
        );
        assert_eq!(
            token_for_word(&spans, rs, "u32"),
            Some(PygmentsToken::KeywordType)
        );
        assert_eq!(
            token_for_word(&spans, rs, "42"),
            Some(PygmentsToken::Number)
        );
        assert_eq!(
            token_for_word(&spans, rs, "// ok"),
            Some(PygmentsToken::Comment)
        );

        let fast = highlight_sync_fast(rs, Some("rust"));
        assert!(!fast.spans.is_empty());

        let py = "def add(a, b):\n    # sum\n    return a + b\n";
        let py_spans = highlight_builtin(py, Some("py"));
        assert_eq!(
            token_for_word(&py_spans, py, "def"),
            Some(PygmentsToken::Keyword)
        );
        assert_eq!(
            token_for_word(&py_spans, py, "add"),
            Some(PygmentsToken::NameFunction)
        );
        assert_eq!(
            token_for_word(&py_spans, py, "# sum"),
            Some(PygmentsToken::Comment)
        );
    }

    #[test]
    fn table_copy_format_parsing_and_search() {
        assert_eq!(TableCopyFormat::ALL.len(), 3);
        assert_eq!(TableCopyFormat::parse(None), TableCopyFormat::Markdown);
        assert_eq!(TableCopyFormat::parse(Some("CSV")), TableCopyFormat::Csv);
        assert_eq!(TableCopyFormat::parse(Some("tsv")), TableCopyFormat::Tsv);
        assert_eq!(TableCopyFormat::Csv.format_name(), "CSV");
        assert!(TableCopyFormat::Csv.search_matches("comm"));
        assert!(!TableCopyFormat::Csv.search_matches("tab"));
        assert!(TableCopyFormat::Tsv.search_matches("tab"));
        assert!(TableCopyFormat::Markdown.search_matches(""));
    }

    #[test]
    fn format_markdown_table_outputs_markdown_csv_and_tsv() {
        let headers = vec!["Name".to_owned(), "Notes".to_owned(), "Score".to_owned()];
        let rows = vec![
            vec![
                "Alice".to_owned(),
                "a, \"b\"\nc|d".to_owned(),
                "95".to_owned(),
            ],
            vec!["Bob".to_owned(), "x\ty".to_owned(), "100".to_owned()],
        ];
        let alignments = vec![
            Some(TableAlign::Left),
            Some(TableAlign::Center),
            Some(TableAlign::Right),
        ];

        let md = format_markdown_table(&headers, &rows, &alignments, TableCopyFormat::Markdown);
        let md_lines: Vec<&str> = md.lines().collect();
        assert_eq!(md_lines.len(), 4);
        assert!(md_lines[0].starts_with("| Name"));
        assert!(md_lines[1].contains(":----"));
        assert!(md_lines[1].contains("----:"));
        assert!(md_lines[2].contains(r"c\|d"));
        assert!(md_lines[2].contains("<br>"));

        let csv = format_markdown_table(&headers, &rows, &alignments, TableCopyFormat::Csv);
        assert_eq!(
            csv,
            "Name,Notes,Score\nAlice,\"a, \"\"b\"\"\nc|d\",95\nBob,x\ty,100"
        );

        let tsv = format_markdown_table(&headers, &rows, &alignments, TableCopyFormat::Tsv);
        assert_eq!(
            tsv,
            "Name\tNotes\tScore\nAlice\ta, \"b\"\\nc|d\t95\nBob\tx\\ty\t100"
        );
    }

    #[test]
    fn pygments_and_python_commands_use_isolated_mode_and_safe_cwd() {
        let expected_cwd = safe_helper_cwd();

        let py_cmd = PygmentsBackend::PythonModule(PathBuf::from("python")).command();
        let py_args: Vec<&std::ffi::OsStr> = py_cmd.get_args().collect();
        assert_eq!(
            py_args,
            vec![
                std::ffi::OsStr::new("-I"),
                std::ffi::OsStr::new("-m"),
                std::ffi::OsStr::new("pygments"),
            ]
        );
        assert_eq!(py_cmd.get_current_dir(), Some(expected_cwd.as_path()));

        let probe_cmd = build_python_probe_command(Path::new("python"));
        let probe_args: Vec<&std::ffi::OsStr> = probe_cmd.get_args().collect();
        assert_eq!(
            probe_args,
            vec![
                std::ffi::OsStr::new("-I"),
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new("import pygments"),
            ]
        );
        assert_eq!(probe_cmd.get_current_dir(), Some(expected_cwd.as_path()));

        let cli_cmd = PygmentsBackend::PygmentizeCli(PathBuf::from("pygmentize")).command();
        assert_eq!(cli_cmd.get_current_dir(), Some(expected_cwd.as_path()));
    }
}
