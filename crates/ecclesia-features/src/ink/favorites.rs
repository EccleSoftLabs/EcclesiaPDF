//! Favourite pens (H.7, plan §8.4): a bar of saved pens, each a kind, a colour, a width and how it answers pressure.
//! One is in the hand; the reader picks another, adds the one in hand, edits, removes or reorders them, and can take
//! the bar to another machine as a JSON file. The bar lives in `settings.toml` (`[ink]`), so it travels with the
//! settings wherever they sync (Y.2).

use std::fmt;

use ecclesia_ink::pens::{DEFAULT_SIZE, InkEffect, Pen, PenKind};
use serde_json::{Value, json};

/// The most pens the bar holds: a toolbar's width of them.
pub const MAX: usize = 16;

/// The default widths a pen may have, in points.
pub const SIZES: (f32, f32) = (0.25, 36.0);

/// Hard outer limits for configurable global pen-width bounds, in points.
pub const ABSOLUTE_SIZE_BOUNDS: (f32, f32) = (0.1, 120.0);

/// Sanitizes a `(min, max)` pen-width pair into [`ABSOLUTE_SIZE_BOUNDS`], falling back to [`SIZES`]
/// when either endpoint is non-finite and ordering the pair so `min <= max`.
#[must_use]
pub fn sanitize_size_bounds(min: f32, max: f32) -> (f32, f32) {
    let lo = if min.is_finite() { min } else { SIZES.0 }
        .clamp(ABSOLUTE_SIZE_BOUNDS.0, ABSOLUTE_SIZE_BOUNDS.1);
    let hi = if max.is_finite() { max } else { SIZES.1 }
        .clamp(ABSOLUTE_SIZE_BOUNDS.0, ABSOLUTE_SIZE_BOUNDS.1);
    if lo <= hi { (lo, hi) } else { (hi, lo) }
}

/// Clamps `size` into sanitized `bounds`, substituting [`DEFAULT_SIZE`] (clamped) when `size` is
/// not finite.
#[must_use]
pub fn clamp_size(size: f32, bounds: (f32, f32)) -> f32 {
    let (lo, hi) = sanitize_size_bounds(bounds.0, bounds.1);
    let candidate = if size.is_finite() { size } else { DEFAULT_SIZE };
    candidate.clamp(lo, hi)
}

/// The version an exported bar says it is, so a later format can still read this one.
const FORMAT: u64 = 1;

/// How a pen answers pressure: its width curve's exponent made smaller (a light touch already writes broad) or larger
/// (only a firm hand does).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Response {
    /// Broad with little pressure.
    Light,
    /// The pen kind's own curve.
    #[default]
    Normal,
    /// Broad only under a firm hand.
    Firm,
}

impl Response {
    /// Every response, lightest first.
    pub const ALL: [Self; 3] = [Self::Light, Self::Normal, Self::Firm];

    /// Its name in settings and files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Normal => "normal",
            Self::Firm => "firm",
        }
    }

    /// The response named `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name() == name)
    }

    /// What it multiplies the pen's width curve's exponent by.
    #[must_use]
    pub fn exponent(self) -> f32 {
        match self {
            Self::Light => 0.6,
            Self::Normal => 1.0,
            Self::Firm => 1.6,
        }
    }
}

/// One saved pen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Favorite {
    /// Its kind (H.2): width curve, texture and blend.
    pub kind: PenKind,
    /// Its colour, `0xRRGGBB`.
    pub color: u32,
    /// Its width at its widest, in points.
    pub size: f32,
    /// How it answers pressure.
    pub response: Response,
    /// Multi-stop ink finish applied when drawing with this pen.
    pub effect: InkEffect,
}

impl Favorite {
    /// A pen of `kind` as it comes: the kind's own colour, the default width, normal response and solid ink.
    #[must_use]
    pub fn of(kind: PenKind) -> Self {
        Self {
            kind,
            color: kind.pen(DEFAULT_SIZE).color,
            size: DEFAULT_SIZE,
            response: Response::Normal,
            effect: InkEffect::Solid,
        }
    }

    /// The pen it draws with.
    #[must_use]
    pub fn pen(&self) -> Pen {
        let mut pen = self.kind.pen(self.size);
        pen.color = self.color;
        pen.curve.exponent *= self.response.exponent();
        pen.effect = self.effect;
        pen
    }

    fn to_json(self) -> Value {
        let mut value = json!({
            "kind": self.kind.to_string(),
            "color": format!("#{:06x}", self.color),
            "size": self.size,
            "response": self.response.name(),
        });
        if self.effect.is_effect()
            && let Some(object) = value.as_object_mut()
        {
            object.insert("effect".into(), json!(self.effect.name()));
        }
        value
    }

    /// The pen `value` describes; `None` without a known kind. A colour, width, response or effect that is missing or
    /// wrong comes as the kind has it. Widths are clamped to [`ABSOLUTE_SIZE_BOUNDS`] so custom user nib bounds survive
    /// reload.
    fn from_json(value: &Value) -> Option<Self> {
        let kind = PenKind::parse(value.get("kind")?.as_str()?)?;
        let base = Self::of(kind);
        let color = value
            .get("color")
            .and_then(Value::as_str)
            .and_then(|text| text.strip_prefix('#'))
            .filter(|hex| hex.len() == 6)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .unwrap_or(base.color);
        let size = value
            .get("size")
            .and_then(Value::as_f64)
            .map_or(base.size, |size| {
                clamp_size(size as f32, ABSOLUTE_SIZE_BOUNDS)
            });
        let response = value
            .get("response")
            .and_then(Value::as_str)
            .and_then(Response::parse)
            .unwrap_or_default();
        let effect = value
            .get("effect")
            .and_then(Value::as_str)
            .and_then(InkEffect::parse)
            .unwrap_or_default();
        Some(Self {
            kind,
            color,
            size,
            response,
            effect,
        })
    }
}

/// The bar: the saved pens in order, and the one in hand.
#[derive(Debug, Clone, PartialEq)]
pub struct Favorites {
    pens: Vec<Favorite>,
    chosen: usize,
}

impl Default for Favorites {
    /// A seven-pen curated Atelier studio rack: Royal 18K Fountain, Sapphire Ballpoint, Crimson Ballpoint,
    /// Cosmic Nebula Effect Ballpoint, Yellow Highlighter, Emerald Brush and Cedar Pencil.
    fn default() -> Self {
        Self {
            pens: vec![
                Favorite {
                    color: 0x1e40af,
                    size: 2.4,
                    ..Favorite::of(PenKind::Fountain)
                },
                Favorite {
                    color: 0x2563eb,
                    size: 1.2,
                    ..Favorite::of(PenKind::Ballpoint)
                },
                Favorite {
                    color: 0xdc2626,
                    size: 1.2,
                    ..Favorite::of(PenKind::Ballpoint)
                },
                Favorite {
                    color: 0x6366f1,
                    size: 1.6,
                    effect: InkEffect::CosmicNebula,
                    ..Favorite::of(PenKind::Ballpoint)
                },
                Favorite {
                    color: 0xfacc15,
                    size: 2.4,
                    ..Favorite::of(PenKind::Highlighter)
                },
                Favorite {
                    color: 0x059669,
                    size: 3.2,
                    ..Favorite::of(PenKind::Brush)
                },
                Favorite {
                    color: 0x334155,
                    size: 1.6,
                    ..Favorite::of(PenKind::Pencil)
                },
            ],
            chosen: 0,
        }
    }
}

/// Why an exported bar couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// It isn't JSON.
    NotJson,
    /// It is JSON, but not a bar of pens (no `pens` list).
    NotPens,
    /// A format newer than this app reads.
    Newer(u64),
    /// It holds no pen this app knows.
    Empty,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJson => f.write_str("the file isn't JSON"),
            Self::NotPens => f.write_str("the file holds no list of pens"),
            Self::Newer(version) => {
                write!(f, "the file is format {version}, newer than this app reads")
            }
            Self::Empty => f.write_str("the file holds no pen this app knows"),
        }
    }
}

impl std::error::Error for ImportError {}

impl Favorites {
    /// The saved pens, in the bar's order.
    #[must_use]
    pub fn pens(&self) -> &[Favorite] {
        &self.pens
    }

    /// Which one is in hand.
    #[must_use]
    pub fn chosen(&self) -> usize {
        self.chosen
    }

    /// The pen in hand.
    #[must_use]
    pub fn in_hand(&self) -> Favorite {
        self.pens[self.chosen]
    }

    /// Takes pen `index` in hand; nothing when there is none.
    pub fn choose(&mut self, index: usize) {
        if index < self.pens.len() {
            self.chosen = index;
        }
    }

    /// Takes the first saved pen of `kind` in hand, or, with none, saves one as it comes and takes it (the pen
    /// commands of H.2). Returns whether the bar changed.
    pub fn choose_kind(&mut self, kind: PenKind) -> bool {
        if let Some(index) = self.pens.iter().position(|pen| pen.kind == kind) {
            self.chosen = index;
            return false;
        }
        self.add(Favorite::of(kind)).is_some()
    }

    /// Saves `pen` at the end of the bar and takes it in hand; `None` when the bar is full.
    pub fn add(&mut self, pen: Favorite) -> Option<usize> {
        self.add_with_bounds(pen, SIZES)
    }

    /// Saves `pen` at the end of the bar with its width clamped into `bounds`, and takes it in hand;
    /// `None` when the bar is full.
    pub fn add_with_bounds(&mut self, pen: Favorite, bounds: (f32, f32)) -> Option<usize> {
        if self.pens.len() >= MAX {
            return None;
        }
        self.pens.push(Favorite {
            size: clamp_size(pen.size, bounds),
            ..pen
        });
        self.chosen = self.pens.len() - 1;
        Some(self.chosen)
    }

    /// Changes pen `index` to `pen`; nothing when there is none.
    pub fn set(&mut self, index: usize, pen: Favorite) {
        self.set_with_bounds(index, pen, SIZES);
    }

    /// Changes pen `index` to `pen`, clamping its width into `bounds`; nothing when there is none.
    pub fn set_with_bounds(&mut self, index: usize, pen: Favorite, bounds: (f32, f32)) {
        if let Some(slot) = self.pens.get_mut(index) {
            *slot = Favorite {
                size: clamp_size(pen.size, bounds),
                ..pen
            };
        }
    }

    /// Clamps every saved pen's width into `bounds`.
    pub fn clamp_all_sizes(&mut self, bounds: (f32, f32)) {
        let bounds = sanitize_size_bounds(bounds.0, bounds.1);
        for pen in &mut self.pens {
            pen.size = clamp_size(pen.size, bounds);
        }
    }

    /// Removes pen `index`; the last pen stays, so there is always one in hand.
    pub fn remove(&mut self, index: usize) {
        if self.pens.len() <= 1 || index >= self.pens.len() {
            return;
        }
        self.pens.remove(index);
        if self.chosen > index || self.chosen >= self.pens.len() {
            self.chosen = self.chosen.saturating_sub(1);
        }
    }

    /// Moves pen `from` to place `to` (a drag along the bar), the pen in hand kept in hand.
    pub fn move_to(&mut self, from: usize, to: usize) {
        if from >= self.pens.len() {
            return;
        }
        let to = to.min(self.pens.len() - 1);
        let in_hand = self.pens[self.chosen];
        let held = self.chosen == from;
        let pen = self.pens.remove(from);
        self.pens.insert(to, pen);
        self.chosen = if held {
            to
        } else {
            self.pens
                .iter()
                .position(|p| *p == in_hand)
                .unwrap_or_default()
        };
    }

    /// The bar as settings keep it: `{chosen, pens: [{kind, color, size, response, effect?}]}`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "chosen": self.chosen,
            "pens": self.pens.iter().map(|pen| pen.to_json()).collect::<Vec<_>>(),
        })
    }

    /// The bar `value` holds, as [`Favorites::to_json`] writes it; pens it can't read are left out, and the default
    /// bar comes back when none is left.
    #[must_use]
    pub fn from_json(value: &Value) -> Self {
        let pens: Vec<Favorite> = value
            .get("pens")
            .and_then(Value::as_array)
            .map(|pens| {
                pens.iter()
                    .filter_map(Favorite::from_json)
                    .take(MAX)
                    .collect()
            })
            .unwrap_or_default();
        if pens.is_empty() {
            return Self::default();
        }
        let chosen = value
            .get("chosen")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n < pens.len())
            .unwrap_or_default();
        Self { pens, chosen }
    }

    /// The bar as a file to take elsewhere: JSON with its format's version.
    #[must_use]
    pub fn export(&self) -> String {
        let file = json!({
            "format": FORMAT,
            "app": "EcclesiaPDF",
            "pens": self.pens.iter().map(|pen| pen.to_json()).collect::<Vec<_>>(),
        });
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }

    /// The bar a file [`Favorites::export`] wrote holds, its first pen in hand.
    ///
    /// # Errors
    ///
    /// The text isn't JSON, holds no list of pens, is a newer format, or holds no pen this app knows.
    pub fn import(text: &str) -> Result<Self, ImportError> {
        let value: Value = serde_json::from_str(text).map_err(|_| ImportError::NotJson)?;
        let version = value
            .get("format")
            .and_then(Value::as_u64)
            .unwrap_or(FORMAT);
        if version > FORMAT {
            return Err(ImportError::Newer(version));
        }
        let list = value
            .get("pens")
            .and_then(Value::as_array)
            .ok_or(ImportError::NotPens)?;
        let pens: Vec<Favorite> = list
            .iter()
            .filter_map(Favorite::from_json)
            .take(MAX)
            .collect();
        if pens.is_empty() {
            return Err(ImportError::Empty);
        }
        Ok(Self { pens, chosen: 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_goes_through_settings_unchanged() {
        let mut bar = Favorites::default();
        bar.add(Favorite {
            kind: PenKind::Brush,
            color: 0xaa3300,
            size: 6.5,
            response: Response::Firm,
            effect: InkEffect::BrushedGold,
        });
        bar.move_to(bar.chosen(), 1);
        // As settings.toml keeps it: through TOML and back.
        let toml = toml::Value::try_from(bar.to_json()).expect("as TOML");
        let back: Value = serde_json::to_value(toml).expect("as JSON");
        assert_eq!(Favorites::from_json(&back), bar);
    }

    #[test]
    fn export_and_import_give_the_same_pens() {
        let bar = Favorites::default();
        let file = bar.export();
        let read = Favorites::import(&file).expect("imports");
        assert_eq!(read.pens(), bar.pens());
        assert_eq!(Favorites::import("not json"), Err(ImportError::NotJson));
        assert_eq!(Favorites::import("{}"), Err(ImportError::NotPens));
        assert_eq!(
            Favorites::import(r#"{"format": 9, "pens": []}"#),
            Err(ImportError::Newer(9))
        );
        assert_eq!(
            Favorites::import(r#"{"pens": [{"kind": "quill"}]}"#),
            Err(ImportError::Empty)
        );
    }

    #[test]
    fn reordering_keeps_the_pen_in_hand() {
        let mut bar = Favorites::default();
        bar.choose(2);
        let in_hand = bar.in_hand();
        bar.move_to(0, 3);
        assert_eq!(bar.in_hand(), in_hand, "another pen moved");
        bar.move_to(bar.chosen(), 0);
        assert_eq!(
            (bar.chosen(), bar.in_hand()),
            (0, in_hand),
            "the pen in hand moved"
        );
    }

    #[test]
    fn the_bar_keeps_one_pen_and_at_most_max() {
        let mut bar = Favorites::default();
        while bar.pens().len() > 1 {
            bar.remove(0);
        }
        bar.remove(0);
        assert_eq!(bar.pens().len(), 1, "the last pen stays");
        for _ in 0..MAX {
            bar.add(Favorite::of(PenKind::Marker));
        }
        assert_eq!(bar.pens().len(), MAX);
        assert_eq!(bar.add(Favorite::of(PenKind::Marker)), None, "full");
    }

    #[test]
    fn a_kind_command_takes_its_first_pen_or_saves_one() {
        let mut bar = Favorites::default();
        assert!(!bar.choose_kind(PenKind::Pencil));
        assert_eq!(bar.in_hand().kind, PenKind::Pencil);
        assert!(bar.choose_kind(PenKind::Calligraphy), "saved as it comes");
        assert_eq!(bar.in_hand(), Favorite::of(PenKind::Calligraphy));
    }

    #[test]
    fn a_pen_takes_its_colour_and_response() {
        let firm = Favorite {
            response: Response::Firm,
            color: 0x123456,
            ..Favorite::of(PenKind::Fountain)
        };
        let normal = Favorite::of(PenKind::Fountain).pen();
        assert_eq!(firm.pen().color, 0x123456);
        assert!(firm.pen().curve.exponent > normal.curve.exponent);
        let wrong = Favorite::from_json(&json!({"kind": "pencil", "size": 900, "color": "red"}))
            .expect("a known kind");
        assert_eq!(
            wrong.size, ABSOLUTE_SIZE_BOUNDS.1,
            "clamped to absolute max"
        );
        assert_eq!(
            wrong.color,
            Favorite::of(PenKind::Pencil).color,
            "the kind's own"
        );
    }

    #[test]
    fn favorite_effect_round_trips_through_json_and_pen() {
        let solid = Favorite::of(PenKind::Fountain);
        let solid_json = solid.to_json();
        assert!(
            solid_json.get("effect").is_none(),
            "solid ink omits effect key"
        );
        assert_eq!(Favorite::from_json(&solid_json), Some(solid));
        assert_eq!(solid.pen().effect, InkEffect::Solid);

        let gold = Favorite {
            effect: InkEffect::BrushedGold,
            color: InkEffect::BrushedGold.primary_color(),
            size: 48.0,
            ..Favorite::of(PenKind::Calligraphy)
        };
        let gold_json = gold.to_json();
        assert_eq!(gold_json.get("effect"), Some(&json!("brushed_gold")));
        let loaded = Favorite::from_json(&gold_json).expect("effect favorite parses");
        assert_eq!(loaded, gold);
        assert_eq!(loaded.pen().effect, InkEffect::BrushedGold);

        let aliased = Favorite::from_json(&json!({
            "kind": "ballpoint",
            "color": "#6366f1",
            "size": 0.15,
            "effect": "rose_gold",
        }))
        .expect("alias parses");
        assert_eq!(aliased.effect, InkEffect::SatinRoseGold);
        assert!((aliased.size - 0.15).abs() < 1e-6);
    }

    #[test]
    fn sanitize_size_bounds_and_clamp_size_handle_edge_cases() {
        assert_eq!(sanitize_size_bounds(0.0, 500.0), ABSOLUTE_SIZE_BOUNDS);
        assert_eq!(sanitize_size_bounds(f32::NAN, f32::INFINITY), SIZES);
        assert_eq!(sanitize_size_bounds(24.0, 4.0), (4.0, 24.0));
        assert_eq!(clamp_size(80.0, (0.5, 64.0)), 64.0);
        assert_eq!(clamp_size(0.05, (0.2, 64.0)), 0.2);
        assert_eq!(clamp_size(f32::NAN, (1.0, 10.0)), DEFAULT_SIZE);
    }

    #[test]
    fn set_add_and_clamp_all_with_custom_bounds() {
        let mut bar = Favorites::default();
        assert_eq!(bar.pens().len(), 7);
        assert_eq!(bar.chosen(), 0);
        assert_eq!(bar.in_hand().kind, PenKind::Fountain);
        assert_eq!(bar.in_hand().color, 0x1e40af);
        assert_eq!(bar.pens()[3].effect, InkEffect::CosmicNebula);

        let wide_bounds = (0.15, 80.0);
        bar.set_with_bounds(
            0,
            Favorite {
                size: 64.0,
                ..bar.in_hand()
            },
            wide_bounds,
        );
        assert_eq!(bar.pens()[0].size, 64.0);

        let added = bar
            .add_with_bounds(
                Favorite {
                    size: 100.0,
                    ..Favorite::of(PenKind::Marker)
                },
                wide_bounds,
            )
            .expect("room in 16-slot rack");
        assert_eq!(bar.pens()[added].size, 80.0);

        bar.clamp_all_sizes((1.0, 10.0));
        assert!(
            bar.pens()
                .iter()
                .all(|pen| (1.0..=10.0).contains(&pen.size))
        );
    }
}
