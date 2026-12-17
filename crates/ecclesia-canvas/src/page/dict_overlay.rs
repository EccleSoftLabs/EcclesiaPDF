//! Live PDF page dictionary overlays: LingQ 1-5 word mastery highlights and Word Wise ruby glosses.
//!
//! Renders purely through the cross-platform [`Host`] trait over already-extracted visible
//! [`PageText`] layouts so it runs at interactive frame rates with zero extra MuPDF extraction.

use std::collections::HashMap;

use ecclesia_core::transform::Rotation;
use ecclesia_mupdf::PageRect;
use ecclesia_text::PageText;
use nsh_core::JsonValue;

use crate::Rect;
use crate::layout::Layout;
use crate::page::host::{Host, Quad as ScreenQuad, TextAlign, Wash};
use crate::page::placement::Placement;
use crate::viewport::Viewport;

/// Maximum ruby gloss pills drawn per visible page so dense pages remain crisp and readable.
const MAX_RUBY_PER_PAGE: usize = 36;

/// Maximum characters displayed inside one inline Word Wise ruby pill.
const MAX_RUBY_CHARS: usize = 24;

/// Mastery level 1 (New) highlight wash on light paper (soft sky blue).
const LIGHT_LEVEL_1_RGB: u32 = 0xBAE6FD;
/// Mastery level 2 (Seen) highlight wash on light paper (soft warm amber).
const LIGHT_LEVEL_2_RGB: u32 = 0xFDE68A;
/// Mastery level 3 (Learning) highlight wash on light paper (warm gold).
const LIGHT_LEVEL_3_RGB: u32 = 0xFCD34D;
/// Mastery level 4 (Familiar) highlight wash on light paper (soft mint green).
const LIGHT_LEVEL_4_RGB: u32 = 0xBBF7D0;

/// Dark-paper equivalents for translucent highlight washes (`Wash::Translucent`).
const DARK_LEVEL_1_RGB: u32 = 0x38BDF8;
const DARK_LEVEL_2_RGB: u32 = 0xF59E0B;
const DARK_LEVEL_3_RGB: u32 = 0xFBBF24;
const DARK_LEVEL_4_RGB: u32 = 0x4ADE80;

/// Inline Word Wise ruby pill background & foreground on light paper.
const LIGHT_RUBY_BG: u32 = 0xEBF0FF;
const LIGHT_RUBY_TEXT: u32 = 0x1E3A8A;

/// Inline Word Wise ruby pill background & foreground on dark paper.
const DARK_RUBY_BG: u32 = 0x1B2947;
const DARK_RUBY_TEXT: u32 = 0x93C5FD;

/// One tracked dictionary word to highlight or gloss on the live PDF page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DictOverlayWord {
    /// LingQ mastery level `1..=5` (`1` = New, `2` = Seen, `3` = Learning, `4` = Familiar, `5` = Known).
    pub(crate) level: u8,
    /// Optional concise gloss shown above the word when Word Wise inline hints are active.
    pub(crate) gloss: String,
}

/// Configuration received from the app's `dictionaryOverlay` canvas prop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DictOverlayConfig {
    /// Whether LingQ 1-5 word mastery highlight washes are drawn on visible PDF text.
    pub(crate) highlights_enabled: bool,
    /// Whether Word Wise inline ruby gloss pills are drawn above tracked words.
    pub(crate) word_wise_enabled: bool,
    /// Maximum mastery level eligible for inline Word Wise ruby pills (`1..=5`).
    pub(crate) word_wise_max_level: u8,
    /// Map from lowercase normalized word key to mastery level and short gloss.
    pub(crate) entries: HashMap<String, DictOverlayWord>,
}

impl DictOverlayConfig {
    /// Parses the `dictionaryOverlay` JSON prop. Returns a disabled default if null or malformed.
    #[must_use]
    pub(crate) fn from_json(value: Option<&JsonValue>) -> Self {
        let Some(obj) = value.and_then(JsonValue::as_object) else {
            return Self::default();
        };
        let highlights_enabled = obj
            .get("highlightsEnabled")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let word_wise_mode = obj
            .get("wordWise")
            .and_then(JsonValue::as_str)
            .unwrap_or("off");
        let (word_wise_enabled, word_wise_max_level) = match word_wise_mode {
            "rare_c2" => (true, 2),
            "academic_c1" => (true, 3),
            "all" => (true, 4),
            _ => (false, 0),
        };
        let mut entries = HashMap::new();
        if let Some(arr) = obj.get("entries").and_then(JsonValue::as_array) {
            for item in arr {
                let Some(map) = item.as_object() else {
                    continue;
                };
                let Some(key) = map
                    .get("key")
                    .and_then(JsonValue::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| s.len() >= 2)
                else {
                    continue;
                };
                let level = map
                    .get("level")
                    .and_then(JsonValue::as_u64)
                    .and_then(|n| u8::try_from(n).ok())
                    .unwrap_or(1)
                    .clamp(1, 5);
                let gloss = map
                    .get("gloss")
                    .and_then(JsonValue::as_str)
                    .map(truncate_gloss)
                    .unwrap_or_default();
                entries.insert(key, DictOverlayWord { level, gloss });
            }
        }
        Self {
            highlights_enabled,
            word_wise_enabled,
            word_wise_max_level,
            entries,
        }
    }

    /// Returns `true` when at least one overlay mode is enabled and entries exist.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        (self.highlights_enabled || self.word_wise_enabled) && !self.entries.is_empty()
    }

    /// Looks up a lowercase word with lightweight English inflection fallback (`s`, `ed`, `ing`).
    fn lookup_word(&self, lower: &str) -> Option<&DictOverlayWord> {
        if let Some(hit) = self.entries.get(lower) {
            return Some(hit);
        }
        if lower.len() > 4
            && let Some(stem) = lower.strip_suffix('s')
            && let Some(hit) = self.entries.get(stem)
        {
            return Some(hit);
        }
        if lower.len() > 5
            && let Some(stem) = lower.strip_suffix("es")
            && let Some(hit) = self.entries.get(stem)
        {
            return Some(hit);
        }
        if lower.len() > 5
            && let Some(stem) = lower.strip_suffix("ed")
        {
            if let Some(hit) = self.entries.get(stem) {
                return Some(hit);
            }
            let with_e = format!("{stem}e");
            if let Some(hit) = self.entries.get(&with_e) {
                return Some(hit);
            }
        }
        if lower.len() > 6
            && let Some(stem) = lower.strip_suffix("ing")
        {
            if let Some(hit) = self.entries.get(stem) {
                return Some(hit);
            }
            let with_e = format!("{stem}e");
            if let Some(hit) = self.entries.get(&with_e) {
                return Some(hit);
            }
        }
        None
    }
}

/// One positioned Word Wise ruby pill ready to paint on screen.
#[derive(Debug, Clone)]
struct RubyPill {
    rect: Rect,
    text: String,
    font_size: f32,
}

/// Cache key identifying the exact viewport, document text, and overlay config state that
/// produced a memoized [`DictOverlayFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DictOverlayCacheKey {
    vis_x0: u32,
    vis_y0: u32,
    vis_x1: u32,
    vis_y1: u32,
    scale: u32,
    rotation: Rotation,
    page_count: usize,
    config_gen: u64,
    text_gen: u64,
}

impl DictOverlayCacheKey {
    /// Builds a cache key for the current viewport, layout, rotation, and generation stamps.
    #[must_use]
    pub(crate) fn new(
        viewport: &Viewport,
        layout: &Layout,
        rotation: Rotation,
        config_gen: u64,
        text_gen: u64,
    ) -> Self {
        let vis = viewport.visible();
        Self {
            vis_x0: vis.x0.to_bits(),
            vis_y0: vis.y0.to_bits(),
            vis_x1: vis.x1.to_bits(),
            vis_y1: vis.y1.to_bits(),
            scale: viewport.scale().to_bits(),
            rotation,
            page_count: layout.len(),
            config_gen,
            text_gen,
        }
    }
}

/// Per-frame collected quads and ruby pills for visible PDF pages.
#[derive(Debug, Default)]
pub(crate) struct DictOverlayFrame {
    /// Buckets `0..4` correspond to mastery levels `1..=4` (level `5` Known is unhighlighted).
    level_quads: [Vec<ScreenQuad>; 4],
    ruby_pills: Vec<RubyPill>,
}

impl DictOverlayFrame {
    /// Collects visible word mastery quads and non-overlapping Word Wise ruby pills.
    #[must_use]
    pub(crate) fn collect<'a, F>(
        config: &DictOverlayConfig,
        layout: &Layout,
        bounds: &[PageRect],
        rotation: Rotation,
        viewport: &Viewport,
        mut page_text: F,
    ) -> Self
    where
        F: FnMut(usize) -> Option<&'a PageText>,
    {
        let mut frame = Self::default();
        if !config.is_active() {
            return frame;
        }
        for (index, _) in layout.pages_in(&viewport.visible()) {
            let (Some(text), Some(placement)) = (
                page_text(index),
                Placement::of_page(layout, bounds, rotation, index),
            ) else {
                continue;
            };
            let mut page_ruby_count = 0usize;
            let chars = &text.layout().chars;

            for line in &text.layout().lines {
                let mut last_ruby_x1 = f32::NEG_INFINITY;
                let mut cursor = line.chars.start;
                while cursor < line.chars.end && cursor < chars.len() {
                    if !chars[cursor].c.is_alphabetic() {
                        cursor += 1;
                        continue;
                    }
                    let start = cursor;
                    while cursor < line.chars.end
                        && cursor < chars.len()
                        && (chars[cursor].c.is_alphabetic()
                            || chars[cursor].c == '\''
                            || chars[cursor].c == '-')
                    {
                        cursor += 1;
                    }
                    let end = cursor;
                    if end - start < 2 || end - start > 40 {
                        continue;
                    }
                    let word: String = chars[start..end]
                        .iter()
                        .map(|c| c.c.to_ascii_lowercase())
                        .collect();
                    let trimmed = word.trim_matches(|c| c == '\'' || c == '-');
                    let Some(entry) = config.lookup_word(trimmed) else {
                        continue;
                    };

                    let quads = text.highlight(start..end);
                    let mut screen_min_x = f32::INFINITY;
                    let mut screen_max_x = f32::NEG_INFINITY;
                    let mut screen_min_y = f32::INFINITY;
                    let mut screen_max_y = f32::NEG_INFINITY;

                    for quad in quads {
                        let sq = [quad.ul, quad.ur, quad.lr, quad.ll].map(|p| {
                            let (x, y) = placement.to_layout(p);
                            viewport.to_screen_point(x, y)
                        });
                        for (sx, sy) in sq {
                            screen_min_x = screen_min_x.min(sx);
                            screen_max_x = screen_max_x.max(sx);
                            screen_min_y = screen_min_y.min(sy);
                            screen_max_y = screen_max_y.max(sy);
                        }
                        if config.highlights_enabled && (1..=4).contains(&entry.level) {
                            frame.level_quads[usize::from(entry.level - 1)].push(sq);
                        }
                    }

                    if config.word_wise_enabled
                        && page_ruby_count < MAX_RUBY_PER_PAGE
                        && entry.level <= config.word_wise_max_level
                        && !entry.gloss.is_empty()
                        && screen_min_x.is_finite()
                        && screen_max_x > screen_min_x
                    {
                        let word_h = (screen_max_y - screen_min_y).max(8.0);
                        let font_size = (word_h * 0.56).clamp(8.5, 12.0);
                        let pill_h = font_size + 4.0;
                        let est_w = (entry.gloss.chars().count() as f32 * font_size * 0.54 + 10.0)
                            .clamp(38.0, 170.0);
                        let center_x = (screen_min_x + screen_max_x) * 0.5;
                        let x0 = center_x - est_w * 0.5;
                        let y0 = screen_min_y - pill_h - 1.5;
                        if x0 > last_ruby_x1 + 4.0 && y0 > 0.0 {
                            last_ruby_x1 = x0 + est_w;
                            page_ruby_count += 1;
                            frame.ruby_pills.push(RubyPill {
                                rect: Rect::new(x0, y0, est_w, pill_h),
                                text: entry.gloss.clone(),
                                font_size,
                            });
                        }
                    }
                }
            }
        }
        frame
    }

    /// Draws the collected LingQ mastery highlight washes and Word Wise ruby pills onto `host`.
    ///
    /// # Errors
    ///
    /// Propagates any drawing error returned by [`Host`].
    pub(crate) fn draw<H: Host>(&self, host: &mut H, wash: Wash) -> Result<(), H::Error> {
        let palette = match wash {
            Wash::Darkest => [
                LIGHT_LEVEL_1_RGB,
                LIGHT_LEVEL_2_RGB,
                LIGHT_LEVEL_3_RGB,
                LIGHT_LEVEL_4_RGB,
            ],
            Wash::Translucent => [
                DARK_LEVEL_1_RGB,
                DARK_LEVEL_2_RGB,
                DARK_LEVEL_3_RGB,
                DARK_LEVEL_4_RGB,
            ],
        };
        for (idx, quads) in self.level_quads.iter().enumerate() {
            if !quads.is_empty() {
                host.highlight(quads, palette[idx], wash)?;
            }
        }
        let (ruby_bg, ruby_fg) = match wash {
            Wash::Darkest => (LIGHT_RUBY_BG, LIGHT_RUBY_TEXT),
            Wash::Translucent => (DARK_RUBY_BG, DARK_RUBY_TEXT),
        };
        for pill in &self.ruby_pills {
            host.fill_rounded_rect(&pill.rect, 4.0, ruby_bg)?;
            host.draw_text(
                &pill.rect,
                &pill.text,
                pill.font_size,
                ruby_fg,
                0.96,
                TextAlign::Center,
            )?;
        }
        Ok(())
    }
}

fn truncate_gloss(raw: &str) -> String {
    let first_clause = raw.split([';', '.', '\n']).next().unwrap_or(raw).trim();
    let mut out = String::new();
    for ch in first_clause.chars() {
        if out.chars().count() >= MAX_RUBY_CHARS {
            out.push_str("..");
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_overlay_prop_and_matches_inflected_stems() {
        let payload = serde_json::json!({
            "highlightsEnabled": true,
            "wordWise": "academic_c1",
            "entries": [
                { "key": "Stability", "level": 2, "gloss": "firmness and steadiness; balance" },
                { "key": "analyze", "level": 3, "gloss": "examine methodically" }
            ]
        });
        let cfg = DictOverlayConfig::from_json(Some(&payload));
        assert!(cfg.is_active());
        assert!(cfg.highlights_enabled);
        assert!(cfg.word_wise_enabled);
        assert_eq!(cfg.word_wise_max_level, 3);
        assert_eq!(
            cfg.lookup_word("stability").expect("exact match").gloss,
            "firmness and steadiness"
        );
        assert_eq!(
            cfg.lookup_word("analyzing").expect("ing stem match").level,
            3
        );
        assert!(cfg.lookup_word("unknown").is_none());
    }

    #[test]
    fn null_prop_disables_overlay_cleanly() {
        let cfg = DictOverlayConfig::from_json(None);
        assert!(!cfg.is_active());
    }
}
