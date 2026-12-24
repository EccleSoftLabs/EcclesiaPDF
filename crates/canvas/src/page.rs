//! The page canvas's logic, shared by every platform (plan D5, K.8–K.10): the document a canvas shows, its layout,
//! viewport and tiles, input, selection and copy, links, find, the reading aids and ink, and the `ecclesia.page-canvas`
//! component's JSON props, commands and events.
//!
//! A platform layer makes the view, implements [`Host`] for it (drawing, redraws, events, waking from workers) and
//! forwards input and the component's props and commands to its [`PageCanvas`].

pub(crate) mod clicks;
mod component;
pub mod gestures;
pub mod host;
pub mod laser;
pub(crate) mod near;
pub mod pen_pointer;
pub(crate) mod placement;
pub(crate) mod saved;

pub use crate::canvas::{Cursor, PageCanvas, PenSample, ZoomChange};
pub use clicks::ClickLimits;
pub use ecclesia_ink::sample::Tilt;
pub use host::{Host, LaserCursorStyle, LaserStrokeStyle, Wash};
pub use laser::{LaserConfig, LaserMode};
pub use pen_pointer::{PenPointerConfig, PenPointerStyle};

/// The component's name, as the app's `native(...)` element uses it.
pub const NAME: &str = "ecclesia.page-canvas";
