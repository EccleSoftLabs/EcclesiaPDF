//! Direct on-page interactive PDF AcroForm field overlay (plan O.11, O.14).
//!
//! Renders native interactive controls directly over visible PDF form widgets (text inputs,
//! checkboxes, radio buttons, combo/list dropdowns, and unmistakable visible signature field
//! badges) using the canvas's `ToScreen` affine transforms from [`crate::annotate::AnnotateState`].
//!
//! - Uses `PointerEvents::BoxNone` on the overlay container and `PointerEvents::Auto` strictly on
//!   each form field hitbox so scrolling, zooming, panning, and text selection outside form fields
//!   pass through to the native page canvas untouched.
//! - Caches parsed [`AcroForm`] state per `(document path, editing revision)` so scrolling, zooming,
//!   and repainting perform zero PDF re-parsing and never contend on MuPDF locks.
//! - Automatically yields (`PointerEvents::None` / empty layer) whenever Write/ink, shape drawing,
//!   lasso, block select, snapshot, measure, or click-to-place annotation tools are active.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ecclesia_core::forms::{AcroForm, ChoiceOption, FieldFlags, FieldKind, FieldValue, FormField};
use ecclesia_core::signing::{
    DocumentEditKind, SignatureVerification, TrustStatus, TrustStore, verify_pdf_signatures,
};
use ecclesia_features::annotate::margin::ToScreen;
use ecclesia_features::forms::FormSession;
use ecclesia_features::modes::Mode;
use ecclesia_features::signing::{EditGuardDecision, SignatureSummary, evaluate_edit_guard};
use ecclesia_mupdf::{PagePoint, PageRect};
use nsh_base::{button, input, theme};
use nsh_core::JsonValue;
use nsh_core::prelude::*;

use crate::commands::CommandId;
use crate::modes::Modes;
use crate::panes::Pane;
use crate::settings::write_atomically;
use crate::shell::CanvasTools;
use crate::shell::forms_sign_ui::FormsSignUiState;

/// Minimum projected dimension (logical DIPs) for an on-page form widget to be interactive.
const MIN_WIDGET_EXTENT_PX: f32 = 2.0;

/// Minimum clickable hit dimension (logical DIPs) for small checkboxes, radios, and signature boxes.
const MIN_CLICK_WIDTH_PX: f32 = 16.0;
const MIN_CLICK_HEIGHT_PX: f32 = 14.0;

/// Crisp dark ink for active inline form inputs over PDF pages.
const INPUT_TEXT_INK: u32 = 0x0F_172A;
/// Subtle muted ink for inline input placeholders.
const INPUT_PLACEHOLDER_INK: u32 = 0x64_748B;
/// Interactive field accent blue (standard PDF form field tint).
const FIELD_BLUE: u32 = 0x3B_82F6;
const FIELD_BLUE_BORDER: u32 = 0x25_63EB;
/// Required-empty warning accent.
const FIELD_REQUIRED_RED: u32 = 0xDC_2626;
/// Unsigned signature field warm amber palette (high visibility on light & dark PDF pages).
const SIG_AMBER_FILL: u32 = 0xF5_9E0B;
const SIG_AMBER_BORDER: u32 = 0xD9_7706;
const SIG_AMBER_BADGE_BG: u32 = 0x92_400E;
const SIG_AMBER_BADGE_FG: u32 = 0xFF_FBEB;
/// Signed signature field emerald palette (used strictly for verified trusted signatures).
const SIG_GREEN_BORDER: u32 = 0x16_A34A;
const SIG_GREEN_BADGE_BG: u32 = 0x15_803D;
/// Tampered, incomplete, or modified-after-signing red palette.
const SIG_RED_BORDER: u32 = 0xDC_2626;
const SIG_RED_BADGE_BG: u32 = 0xB9_1C1C;

/// Whether incremental updates exist after a signature's covered PDF revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostSignModification {
    /// No bytes follow the signature's covered revision.
    Unmodified,
    /// Incremental updates or modifications were appended after signing.
    Modified,
}

/// Honest 3-state verification classification for a signed PDF signature field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SigBadgeState {
    /// Cryptographic digest and chain verified against a trust anchor with no trailing edits.
    Trusted,
    /// Cryptographic digest is intact, but the signer certificate is not anchored in a trust store.
    UnverifiedIdentity,
    /// Document bytes were tampered with, the byte range is incomplete, or edits followed signing.
    ModifiedAfterSigning,
}

impl SigBadgeState {
    /// Classifies a trust status and post-signing revision state into an honest [`SigBadgeState`].
    #[must_use]
    pub(crate) const fn classify(
        trust_status: TrustStatus,
        modification: PostSignModification,
    ) -> Self {
        if matches!(modification, PostSignModification::Modified) {
            return Self::ModifiedAfterSigning;
        }
        match trust_status {
            TrustStatus::Trusted => Self::Trusted,
            TrustStatus::UnknownIssuer => Self::UnverifiedIdentity,
            TrustStatus::Tampered | TrustStatus::ByteRangeIncomplete => Self::ModifiedAfterSigning,
        }
    }

    /// Classifies a [`SignatureVerification`] into its honest 3-state badge presentation.
    #[must_use]
    pub(crate) fn from_verification(verification: &SignatureVerification) -> Self {
        let modification = if verification.modified_after_signing {
            PostSignModification::Modified
        } else {
            PostSignModification::Unmodified
        };
        Self::classify(verification.trust_status, modification)
    }

    /// Classifies a [`SignatureSummary`] into its honest 3-state badge presentation.
    #[must_use]
    pub(crate) fn from_summary(summary: &SignatureSummary) -> Self {
        let modification = if summary.modified_after_signing {
            PostSignModification::Modified
        } else {
            PostSignModification::Unmodified
        };
        Self::classify(summary.trust_status, modification)
    }

    /// Border color hex matching this verification state.
    #[must_use]
    pub(crate) const fn border_hex(self) -> u32 {
        match self {
            Self::Trusted => SIG_GREEN_BORDER,
            Self::UnverifiedIdentity => SIG_AMBER_BORDER,
            Self::ModifiedAfterSigning => SIG_RED_BORDER,
        }
    }

    /// High-contrast badge pill background color hex matching this verification state.
    #[must_use]
    pub(crate) const fn badge_bg_hex(self) -> u32 {
        match self {
            Self::Trusted => SIG_GREEN_BADGE_BG,
            Self::UnverifiedIdentity => SIG_AMBER_BADGE_BG,
            Self::ModifiedAfterSigning => SIG_RED_BADGE_BG,
        }
    }

    /// Badge pill foreground text color hex matching this verification state.
    #[must_use]
    pub(crate) const fn badge_fg_hex(self) -> u32 {
        match self {
            Self::UnverifiedIdentity => SIG_AMBER_BADGE_FG,
            Self::Trusted | Self::ModifiedAfterSigning => 0xFF_FFFF,
        }
    }

    /// Localization key for the concise honest badge label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Trusted => "forms.sig.badge_trusted",
            Self::UnverifiedIdentity => "forms.sig.badge_unverified",
            Self::ModifiedAfterSigning => "forms.sig.badge_modified",
        }
    }
}

/// Verifies all digital signatures in `bytes` against an empty trust store and maps each
/// signature field name to its honest [`SigBadgeState`].
#[must_use]
pub(crate) fn verify_signature_badges(bytes: &[u8]) -> HashMap<String, SigBadgeState> {
    let Ok(verifications) = verify_pdf_signatures(bytes, &TrustStore::new()) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(verifications.len());
    for verification in &verifications {
        let state = SigBadgeState::from_verification(verification);
        map.entry(verification.field_name.clone())
            .and_modify(|existing| {
                if state == SigBadgeState::ModifiedAfterSigning
                    || (*existing == SigBadgeState::Trusted
                        && state == SigBadgeState::UnverifiedIdentity)
                {
                    *existing = state;
                }
            })
            .or_insert(state);
    }
    map
}

fn hsla_alpha(hex: u32, alpha: f32) -> Hsla {
    let mut color = Hsla::from(rgb(hex));
    color.a = alpha;
    color
}

/// Persists `new_bytes` atomically to `resolved`, syncs `.expdf` if applicable, absorbs our own
/// save mtime in [`crate::editing::Editing`], reloads the shared MuPDF document in place, bumps
/// the edit revision, and refreshes the page canvas at its current scroll/zoom position.
pub(crate) fn apply_updated_pdf_bytes_live(
    pane: Pane,
    resolved: &Path,
    new_bytes: &[u8],
) -> Result<(), String> {
    write_atomically(resolved, new_bytes).map_err(|err| err.to_string())?;
    crate::expdf::sync_working_pdf_to_expdf(resolved)?;
    let mtime = std::fs::metadata(resolved)
        .and_then(|meta| meta.modified())
        .unwrap_or_else(|_| SystemTime::now());
    pane.editing.note_saved(resolved, mtime);
    if let Err(err) = ecclesia_core::shared::registry().reload(resolved) {
        log::warn!(
            "forms_overlay: live reload failed for {}: {err}",
            resolved.display()
        );
    }
    pane.editing.redraw();
    pane.canvas.command("reload", JsonValue::Null);
    Ok(())
}

/// Validates DocMDP edit safety and writes updated `form` values into the active PDF of `pane` as
/// an incremental update, reloading the live canvas immediately so filled text, checkmarks, radios,
/// and selections render on the page.
pub(crate) fn commit_form_to_live_pdf(
    pane: Pane,
    form: &AcroForm,
    field_name: Option<String>,
) -> Result<(), String> {
    let Some(shown_path) = untracked(|| pane.tabs.shown_path()) else {
        return Err("No active PDF document".to_owned());
    };
    let resolved = crate::expdf::resolve_open_path(&shown_path);
    // Flush any pending in-memory annotation edits before appending an incremental form update.
    if let Some(doc) = pane.editing.document()
        && doc.has_unsaved_changes()
        && let Err(err) = doc.save()
    {
        log::warn!("forms_overlay: flushing pending annotations before form save failed: {err}");
    }
    let orig = std::fs::read(&resolved).map_err(|err| err.to_string())?;
    if let Ok(EditGuardDecision::WarnUser { reason, .. }) =
        evaluate_edit_guard(&orig, &DocumentEditKind::FormFill { field_name })
    {
        return Err(reason);
    }
    let updated = form.to_pdf_bytes(&orig).map_err(|err| err.to_string())?;
    apply_updated_pdf_bytes_live(pane, &resolved, &updated)
}

/// One AcroForm widget projected into canvas-host logical DIP coordinates.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProjectedWidget {
    pub(crate) field_name: String,
    pub(crate) alternate_name: Option<String>,
    pub(crate) widget_index: usize,
    pub(crate) page: usize,
    pub(crate) page_rect: PageRect,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) kind: FieldKind,
    pub(crate) value: FieldValue,
    pub(crate) flags: FieldFlags,
    pub(crate) on_state: Option<String>,
    pub(crate) screen_font_px: f32,
}

impl ProjectedWidget {
    fn is_read_only(&self) -> bool {
        self.flags.is_read_only()
    }

    fn is_required_empty(&self) -> bool {
        self.flags.is_required() && self.value.is_empty()
    }
}

/// Projects all interactive AcroForm widgets on visible pages into screen overlay rectangles using
/// the canvas's `ToScreen` affine transforms (handling continuous scroll, facing pages, zoom, and
/// 0°/90°/180°/270° rotation identically to [`crate::annotate::callout`]).
pub(crate) fn project_form_widgets(
    form: &AcroForm,
    maps: &[(usize, ToScreen, f32, f32)],
) -> Vec<ProjectedWidget> {
    if maps.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for field in form.fields() {
        if matches!(field.kind, FieldKind::Pushbutton { .. }) {
            continue;
        }
        for (widget_index, widget) in field.widgets.iter().enumerate() {
            let Some(&(_, to_screen, _, _)) = maps.iter().find(|(p, ..)| *p == widget.page) else {
                continue;
            };
            let corners = [
                to_screen.apply(PagePoint {
                    x: widget.rect.x0,
                    y: widget.rect.y0,
                }),
                to_screen.apply(PagePoint {
                    x: widget.rect.x1,
                    y: widget.rect.y0,
                }),
                to_screen.apply(PagePoint {
                    x: widget.rect.x0,
                    y: widget.rect.y1,
                }),
                to_screen.apply(PagePoint {
                    x: widget.rect.x1,
                    y: widget.rect.y1,
                }),
            ];
            let min_x = corners.iter().map(|p| p.0).reduce(f32::min).unwrap_or(0.0);
            let max_x = corners.iter().map(|p| p.0).reduce(f32::max).unwrap_or(0.0);
            let min_y = corners.iter().map(|p| p.1).reduce(f32::min).unwrap_or(0.0);
            let max_y = corners.iter().map(|p| p.1).reduce(f32::max).unwrap_or(0.0);
            let w = max_x - min_x;
            let h = max_y - min_y;
            if !w.is_finite()
                || !h.is_finite()
                || w < MIN_WIDGET_EXTENT_PX
                || h < MIN_WIDGET_EXTENT_PX
                || max_y < -48.0
            {
                continue;
            }
            let [a, b, c, d, ..] = to_screen.m;
            let scale = ((a.hypot(b) + c.hypot(d)) * 0.5).max(0.25);
            let base_pt = if widget.font_size > 0.0 {
                widget.font_size
            } else {
                (h / scale * 0.62).clamp(8.0, 14.0)
            };
            let screen_font_px = (base_pt * scale).clamp(10.0, 22.0);
            out.push(ProjectedWidget {
                field_name: field.name.clone(),
                alternate_name: field.alternate_name.clone(),
                widget_index,
                page: widget.page,
                page_rect: widget.rect,
                x: min_x,
                y: min_y,
                w,
                h,
                kind: field.kind.clone(),
                value: field.value.clone(),
                flags: field.flags,
                on_state: widget.on_state.clone(),
                screen_font_px,
            });
        }
    }
    out
}

/// Returns whether `field` can be focused via on-page Tab navigation.
fn is_tab_navigable(field: &FormField) -> bool {
    if field.flags.is_read_only() || matches!(field.kind, FieldKind::Pushbutton { .. }) {
        return false;
    }
    field.widgets.iter().any(|w| {
        let bw = (w.rect.x1 - w.rect.x0).abs();
        let bh = (w.rect.y1 - w.rect.y0).abs();
        bw >= MIN_WIDGET_EXTENT_PX && bh >= MIN_WIDGET_EXTENT_PX
    })
}

/// Finds the next (or previous when `backward == true`) interactive form field in PDF tab order.
pub(crate) fn step_tab_field(
    form: &AcroForm,
    current_name: &str,
    backward: bool,
) -> Option<(String, usize, FieldKind)> {
    let ordered: Vec<&FormField> = form
        .tab_ordered_fields()
        .into_iter()
        .filter(|f| is_tab_navigable(f))
        .collect();
    if ordered.is_empty() {
        return None;
    }
    let idx = ordered.iter().position(|f| f.name == current_name);
    let next_idx = match idx {
        Some(i) if backward => {
            if i == 0 {
                ordered.len() - 1
            } else {
                i - 1
            }
        }
        Some(i) => (i + 1) % ordered.len(),
        None if backward => ordered.len() - 1,
        None => 0,
    };
    let target = ordered[next_idx];
    let page = target.widgets.first().map_or(0, |w| w.page);
    Some((target.name.clone(), page, target.kind.clone()))
}

#[derive(Default)]
struct FormCache {
    key: Option<(PathBuf, u64)>,
    session: Option<FormSession>,
    sig_verifications: HashMap<String, SigBadgeState>,
    load_gen: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveTextTarget {
    field_name: String,
    widget_index: usize,
    original: String,
}

#[derive(Debug, Clone, PartialEq)]
struct OpenChoicePopover {
    field_name: String,
    widget_index: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    options: Vec<ChoiceOption>,
    selected: Vec<String>,
    editable: bool,
    multi_select: bool,
}

fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf") || ext.eq_ignore_ascii_case("expdf"))
}

fn is_inking_or_drawing_active(
    pane: Pane,
    modes: Option<Modes>,
    tools: Option<CanvasTools>,
) -> bool {
    let in_write =
        modes.is_some_and(|m| m.current() == Mode::Write) && pane.annotate.is_pen_armed();
    let armed_place = pane.annotate.is_on(CommandId::StickyNote)
        || pane.annotate.is_on(CommandId::TextBox)
        || pane.annotate.is_on(CommandId::Typewriter)
        || pane.annotate.is_on(CommandId::Callout)
        || pane.annotate.is_on(CommandId::Stamp);
    let sticky_markup = tools.is_some_and(|t| t.sticky_markup.get().is_some());
    let measuring = tools.is_some_and(|t| t.pro_pdf.is_measure_active());
    in_write
        || armed_place
        || sticky_markup
        || measuring
        || !pane.annotate.eraser_prop().is_null()
        || pane.annotate.is_on(CommandId::Lasso)
        || pane.annotate.is_on(CommandId::Tape)
        || pane.annotate.is_on(CommandId::BlockSelect)
        || pane.annotate.is_on(CommandId::Eyedropper)
        || !pane.annotate.drawing_prop().is_null()
        || pane.snapshot.is_on()
}

fn field_text_string(field: &FormField) -> String {
    match &field.value {
        FieldValue::Text(s) => s.clone(),
        FieldValue::None => String::new(),
        other => other.as_display_string(),
    }
}

fn choice_selected_values(value: &FieldValue) -> Vec<String> {
    match value {
        FieldValue::Choice(v) => v.clone(),
        FieldValue::Text(s) if !s.is_empty() => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Interactive on-page PDF AcroForm overlay mounted inside `canvas_host` alongside
/// [`crate::annotate::callout::comment_margin_icons_overlay`].
pub(crate) fn forms_overlay(
    pane: Pane,
    tools: Option<CanvasTools>,
    modes: Option<Modes>,
) -> impl IntoElement {
    let forms_sign: Option<FormsSignUiState> = tools.map(|t| t.forms_sign);
    let cache: Stored<FormCache> = stored(FormCache::default());
    let form_version: Signal<u64> = signal(0);
    let active_text: Signal<Option<ActiveTextTarget>> = signal(None);
    let active_draft: Signal<String> = signal(String::new());
    let open_choice: Signal<Option<OpenChoicePopover>> = signal(None);
    let choice_custom_draft: Signal<String> = signal(String::new());
    let status_banner: Signal<Option<String>> = signal(None);

    // Keep global inline-editing flag synchronized so page-scoped single-key shortcuts never
    // swallow typing inside an on-page form input.
    effect(move || {
        let editing = active_text.with(Option::is_some) || open_choice.with(Option::is_some);
        if let Some(fs) = forms_sign {
            fs.set_inline_editing(editing);
        }
    });
    cleanup(move || {
        if let Some(fs) = forms_sign {
            fs.set_inline_editing(false);
        }
    });

    // Reload cached AcroForm off the UI thread ONLY when the active file path or non-ink revision changes.
    effect(move || {
        let shown = pane.tabs.shown_path();
        let rev = pane.editing.non_ink_revision();
        let changed_path =
            untracked(|| cache.with(|c| c.key.as_ref().map(|(p, _)| p) != shown.as_ref()));
        if changed_path {
            active_text.set(None);
            open_choice.set(None);
            status_banner.set(None);
        }
        let needs_reload = untracked(|| {
            cache.with(|c| match (&c.key, &shown) {
                (Some((kp, kr)), Some(sp)) => kp != sp || *kr != rev,
                (None, None) => false,
                _ => true,
            })
        });
        if !needs_reload {
            return;
        }
        let Some(path) = shown.clone() else {
            cache.with(|c| {
                c.load_gen = c.load_gen.wrapping_add(1);
                c.key = None;
                c.session = None;
                c.sig_verifications.clear();
            });
            form_version.update(|v| *v = v.wrapping_add(1));
            return;
        };
        if !is_pdf_path(&path) {
            cache.with(|c| {
                c.load_gen = c.load_gen.wrapping_add(1);
                c.key = Some((path, rev));
                c.session = None;
                c.sig_verifications.clear();
            });
            form_version.update(|v| *v = v.wrapping_add(1));
            return;
        }
        // Mark key immediately so duplicate effects don't re-spawn while parsing in the background.
        let generation = cache.with(|c| {
            c.load_gen = c.load_gen.wrapping_add(1);
            c.key = Some((path.clone(), rev));
            if changed_path {
                c.session = None;
                c.sig_verifications.clear();
            }
            c.load_gen
        });
        if changed_path {
            form_version.update(|v| *v = v.wrapping_add(1));
        }
        let target_path = path.clone();
        spawn(async move {
            let load_path = target_path.clone();
            let loaded = blocking(move || {
                let resolved = crate::expdf::resolve_open_path(&load_path);
                let bytes = std::fs::read(&resolved).ok()?;
                let form = AcroForm::from_pdf_bytes(&bytes).ok()?;
                if form.fields().is_empty() {
                    return None;
                }
                let has_signed_signature = form
                    .fields()
                    .iter()
                    .any(|f| matches!(f.kind, FieldKind::Signature { signed: true, .. }));
                let sig_verifications = if has_signed_signature {
                    verify_signature_badges(&bytes)
                } else {
                    HashMap::new()
                };
                Some((FormSession::new(form), sig_verifications))
            })
            .await
            .ok()
            .flatten();

            let still_current = untracked(|| {
                cache.with(|c| c.load_gen == generation)
                    && pane.tabs.shown_path().as_ref() == Some(&target_path)
                    && pane.editing.non_ink_revision() == rev
            });
            if !still_current {
                return;
            }
            cache.with(|c| {
                c.key = Some((target_path, rev));
                match loaded {
                    Some((session, sigs)) => {
                        c.session = Some(session);
                        c.sig_verifications = sigs;
                    }
                    None => {
                        c.session = None;
                        c.sig_verifications.clear();
                    }
                }
            });
            form_version.update(|v| *v = v.wrapping_add(1));
        });
    });

    // Clear inline edits immediately if the user enters Write/ink or another drawing tool.
    effect(move || {
        if is_inking_or_drawing_active(pane, modes, tools) {
            if untracked(|| active_text.with(Option::is_some)) {
                active_text.set(None);
            }
            if untracked(|| open_choice.with(Option::is_some)) {
                open_choice.set(None);
            }
        }
    });

    let commit_field_value = move |field_name: String, new_value: FieldValue| -> bool {
        let mut updated_form: Option<AcroForm> = None;
        let mut error_msg: Option<String> = None;
        cache.with(|c| {
            let Some(session) = c.session.as_mut() else {
                return;
            };
            match session.set_field(&field_name, new_value) {
                Ok(_) => {
                    c.load_gen = c.load_gen.wrapping_add(1);
                    updated_form = Some(session.form().clone());
                }
                Err(err) => {
                    error_msg = Some(err.to_string());
                }
            }
        });
        if let Some(msg) = error_msg {
            status_banner.set(Some(msg));
            return false;
        }
        let Some(form) = updated_form else {
            return false;
        };
        match commit_form_to_live_pdf(pane, &form, Some(field_name)) {
            Ok(()) => {
                status_banner.set(None);
                form_version.update(|v| *v = v.wrapping_add(1));
                true
            }
            Err(err) => {
                status_banner.set(Some(err));
                false
            }
        }
    };

    let commit_active_text = move |expected_name: Option<&str>| {
        let Some(edit) = untracked(|| active_text.get()) else {
            return;
        };
        if let Some(expected) = expected_name
            && edit.field_name != expected
        {
            return;
        }
        let draft = untracked(|| active_draft.get());
        active_text.set(None);
        if draft == edit.original {
            return;
        }
        let val = if draft.is_empty() {
            FieldValue::None
        } else {
            FieldValue::Text(draft)
        };
        let _ = commit_field_value(edit.field_name, val);
    };

    let advance_from_field = move |current_name: String, backward: bool| {
        commit_active_text(Some(&current_name));
        let next = cache.with(|c| {
            c.session
                .as_ref()
                .and_then(|s| step_tab_field(s.form(), &current_name, backward))
        });
        let Some((next_name, next_page, next_kind)) = next else {
            pane.focus.focus();
            return;
        };
        if untracked(|| pane.pages.current()) != next_page {
            pane.go_to(next_page);
        }
        match next_kind {
            FieldKind::Text { .. } => {
                let current_val = cache.with(|c| {
                    c.session
                        .as_ref()
                        .and_then(|s| s.form().field(&next_name))
                        .map(field_text_string)
                        .unwrap_or_default()
                });
                active_draft.set(current_val.clone());
                active_text.set(Some(ActiveTextTarget {
                    field_name: next_name,
                    widget_index: 0,
                    original: current_val,
                }));
            }
            FieldKind::Signature { signed, .. } => {
                if let Some(fs) = forms_sign
                    && let Some(rect) = cache.with(|c| {
                        c.session
                            .as_ref()
                            .and_then(|s| s.form().field(&next_name))
                            .and_then(|f| f.widgets.first())
                            .map(|w| w.rect)
                    })
                {
                    fs.open_sign_field(pane, next_name, next_page, rect, signed);
                }
            }
            _ => {
                // Non-text interactive field (checkbox/radio/choice) is scrolled into view ready for click.
            }
        }
    };

    let widgets_layer = dynamic(move || {
        let _ver = form_version.get();
        if is_inking_or_drawing_active(pane, modes, tools) {
            return view().into_element();
        }
        let maps = pane.annotate.page_maps_snapshot();
        if maps.is_empty() {
            return view().into_element();
        }
        let (projected, sig_verifications) = cache.with(|c| {
            let projected = c
                .session
                .as_ref()
                .map(|s| project_form_widgets(s.form(), &maps))
                .unwrap_or_default();
            (projected, c.sig_verifications.clone())
        });
        if projected.is_empty() {
            return view().into_element();
        }
        let cur_active = active_text.get();

        let mut layer = view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone);

        for widget in projected {
            let click_w = widget.w.max(MIN_CLICK_WIDTH_PX);
            let click_h = widget.h.max(MIN_CLICK_HEIGHT_PX);
            let tip = widget
                .alternate_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| widget.field_name.clone());

            match widget.kind.clone() {
                FieldKind::Text {
                    max_len,
                    multiline,
                    password,
                    ..
                } => {
                    if widget.is_read_only() {
                        continue;
                    }
                    let is_editing = cur_active.as_ref().is_some_and(|e| {
                        e.field_name == widget.field_name && e.widget_index == widget.widget_index
                    });
                    if is_editing {
                        let fname_submit = widget.field_name.clone();
                        let fname_blur = widget.field_name.clone();
                        let fname_key = widget.field_name.clone();
                        let mut editor = input()
                            .value(move || active_draft.get())
                            .on_change(move |val: &str| {
                                active_draft.set(val.to_owned());
                            })
                            .on_blur(move || commit_active_text(Some(&fname_blur)))
                            .auto_focus(true)
                            .multiline(multiline)
                            .masked(password)
                            .label(tip.clone())
                            .w_full()
                            .h_full()
                            .px(px(4.0))
                            .py(px(if multiline { 3.0 } else { 1.0 }))
                            .bg(Hsla::from(rgb(0xFF_FFFF)))
                            .text_size(px(widget.screen_font_px))
                            .text_color(Hsla::from(rgb(INPUT_TEXT_INK)))
                            .placeholder_color(Hsla::from(rgb(INPUT_PLACEHOLDER_INK)))
                            .caret_color(Hsla::from(rgb(INPUT_TEXT_INK)));
                        if !multiline {
                            editor = editor.on_submit(move |_: &str| {
                                commit_active_text(Some(&fname_submit));
                                pane.focus.focus();
                            });
                        }
                        if let Some(limit) = max_len.and_then(|n| u32::try_from(n).ok()) {
                            editor = editor.max_length(limit);
                        }
                        let box_view = view()
                            .absolute()
                            .left(px(widget.x - 1.0))
                            .top(px(widget.y - 1.0))
                            .w(px((click_w + 2.0).max(48.0)))
                            .h(px((click_h + 2.0).max(if multiline { 36.0 } else { 22.0 })))
                            .rounded(px(3.0))
                            .border_2()
                            .border_color(Hsla::from(rgb(FIELD_BLUE_BORDER)))
                            .bg(Hsla::from(rgb(0xFF_FFFF)))
                            .shadow_sm()
                            .pointer_events(PointerEvents::Auto)
                            .on_key_down(move |ev: &KeyEvent| {
                                if ev.key.eq_ignore_ascii_case("escape") {
                                    active_text.set(None);
                                    pane.focus.focus();
                                } else if ev.key.eq_ignore_ascii_case("tab") {
                                    advance_from_field(fname_key.clone(), ev.modifiers.shift);
                                }
                            })
                            .child(editor);
                        layer = layer.child(box_view);
                    } else {
                        let fname = widget.field_name.clone();
                        let widx = widget.widget_index;
                        let current_text = match &widget.value {
                            FieldValue::Text(s) => s.clone(),
                            FieldValue::None => String::new(),
                            other => other.as_display_string(),
                        };
                        let required_empty = widget.is_required_empty();
                        let fill = if required_empty {
                            hsla_alpha(FIELD_REQUIRED_RED, 0.14)
                        } else {
                            hsla_alpha(FIELD_BLUE, 0.13)
                        };
                        let hover_fill = if required_empty {
                            hsla_alpha(FIELD_REQUIRED_RED, 0.24)
                        } else {
                            hsla_alpha(FIELD_BLUE, 0.23)
                        };
                        let border = if required_empty {
                            hsla_alpha(FIELD_REQUIRED_RED, 0.72)
                        } else {
                            hsla_alpha(FIELD_BLUE_BORDER, 0.40)
                        };
                        let hit = view()
                            .absolute()
                            .left(px(widget.x))
                            .top(px(widget.y))
                            .w(px(click_w))
                            .h(px(click_h))
                            .rounded(px(2.0))
                            .bg(fill)
                            .border_1()
                            .border_color(border)
                            .cursor(Cursor::Text)
                            .role(AccessibilityRole::Button)
                            .label(tip)
                            .hover(move |s| {
                                s.bg(hover_fill)
                                    .border_color(Hsla::from(rgb(FIELD_BLUE_BORDER)))
                            })
                            .pointer_events(PointerEvents::Auto)
                            .on_press(move |_: &PressEvent| {
                                open_choice.set(None);
                                commit_active_text(None);
                                active_draft.set(current_text.clone());
                                active_text.set(Some(ActiveTextTarget {
                                    field_name: fname.clone(),
                                    widget_index: widx,
                                    original: current_text.clone(),
                                }));
                            });
                        layer = layer.child(hit);
                    }
                }
                FieldKind::Checkbox { .. } => {
                    if widget.is_read_only() {
                        continue;
                    }
                    let fname = widget.field_name.clone();
                    let checked = matches!(widget.value, FieldValue::Boolean(true));
                    let required_empty = widget.is_required_empty();
                    let border = if required_empty {
                        hsla_alpha(FIELD_REQUIRED_RED, 0.75)
                    } else if checked {
                        hsla_alpha(FIELD_BLUE_BORDER, 0.60)
                    } else {
                        hsla_alpha(FIELD_BLUE_BORDER, 0.42)
                    };
                    let hit = view()
                        .absolute()
                        .left(px(widget.x))
                        .top(px(widget.y))
                        .w(px(click_w))
                        .h(px(click_h))
                        .rounded(px(3.0))
                        .bg(hsla_alpha(FIELD_BLUE, if checked { 0.10 } else { 0.15 }))
                        .border_1()
                        .border_color(border)
                        .cursor(Cursor::Pointer)
                        .role(AccessibilityRole::Button)
                        .label(tip)
                        .hover(|s| {
                            s.bg(hsla_alpha(FIELD_BLUE, 0.28))
                                .border_color(Hsla::from(rgb(FIELD_BLUE_BORDER)))
                        })
                        .pointer_events(PointerEvents::Auto)
                        .on_press(move |_: &PressEvent| {
                            open_choice.set(None);
                            commit_active_text(None);
                            let _ =
                                commit_field_value(fname.clone(), FieldValue::Boolean(!checked));
                        });
                    layer = layer.child(hit);
                }
                FieldKind::RadioGroup { .. } => {
                    if widget.is_read_only() {
                        continue;
                    }
                    let fname = widget.field_name.clone();
                    let on_state = widget
                        .on_state
                        .clone()
                        .unwrap_or_else(|| format!("Option{}", widget.widget_index + 1));
                    let selected =
                        matches!(&widget.value, FieldValue::Text(sel) if sel == &on_state);
                    let no_toggle_off = widget.flags.contains(FieldFlags::NO_TOGGLE_TO_OFF);
                    let hit = view()
                        .absolute()
                        .left(px(widget.x))
                        .top(px(widget.y))
                        .w(px(click_w))
                        .h(px(click_h))
                        .rounded(px((click_w.min(click_h) * 0.5).clamp(3.0, 12.0)))
                        .bg(hsla_alpha(FIELD_BLUE, if selected { 0.14 } else { 0.16 }))
                        .border_1()
                        .border_color(if selected {
                            Hsla::from(rgb(FIELD_BLUE_BORDER))
                        } else {
                            hsla_alpha(FIELD_BLUE_BORDER, 0.45)
                        })
                        .cursor(Cursor::Pointer)
                        .role(AccessibilityRole::Button)
                        .label(format!("{tip}: {on_state}"))
                        .hover(|s| {
                            s.bg(hsla_alpha(FIELD_BLUE, 0.28))
                                .border_color(Hsla::from(rgb(FIELD_BLUE_BORDER)))
                        })
                        .pointer_events(PointerEvents::Auto)
                        .on_press(move |_: &PressEvent| {
                            open_choice.set(None);
                            commit_active_text(None);
                            let next_val = if selected && !no_toggle_off {
                                FieldValue::None
                            } else {
                                FieldValue::Text(on_state.clone())
                            };
                            let _ = commit_field_value(fname.clone(), next_val);
                        });
                    layer = layer.child(hit);
                }
                FieldKind::Choice {
                    options,
                    editable,
                    multi_select,
                    ..
                } => {
                    if widget.is_read_only() {
                        continue;
                    }
                    let fname = widget.field_name.clone();
                    let widx = widget.widget_index;
                    let selected = choice_selected_values(&widget.value);
                    let current_custom = selected.first().cloned().unwrap_or_default();
                    let is_open = open_choice.with(|opt| {
                        opt.as_ref().is_some_and(|o| {
                            o.field_name == widget.field_name
                                && o.widget_index == widget.widget_index
                        })
                    });
                    let chevron_size = (click_h * 0.55).clamp(9.0, 13.0);
                    let hit = view()
                        .absolute()
                        .left(px(widget.x))
                        .top(px(widget.y))
                        .w(px(click_w))
                        .h(px(click_h))
                        .rounded(px(2.0))
                        .bg(hsla_alpha(FIELD_BLUE, if is_open { 0.24 } else { 0.14 }))
                        .border_1()
                        .border_color(if is_open {
                            Hsla::from(rgb(FIELD_BLUE_BORDER))
                        } else {
                            hsla_alpha(FIELD_BLUE_BORDER, 0.45)
                        })
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .pr(px(3.0))
                        .cursor(Cursor::Pointer)
                        .role(AccessibilityRole::Button)
                        .label(tip)
                        .hover(|s| {
                            s.bg(hsla_alpha(FIELD_BLUE, 0.24))
                                .border_color(Hsla::from(rgb(FIELD_BLUE_BORDER)))
                        })
                        .pointer_events(PointerEvents::Auto)
                        .on_press(move |_: &PressEvent| {
                            commit_active_text(None);
                            if is_open {
                                open_choice.set(None);
                            } else {
                                choice_custom_draft.set(current_custom.clone());
                                open_choice.set(Some(OpenChoicePopover {
                                    field_name: fname.clone(),
                                    widget_index: widx,
                                    x: widget.x,
                                    y: widget.y,
                                    w: click_w,
                                    h: click_h,
                                    options: options.clone(),
                                    selected: selected.clone(),
                                    editable,
                                    multi_select,
                                }));
                            }
                        })
                        .child(
                            text("▾")
                                .text_size(px(chevron_size))
                                .font_weight(FontWeight::BOLD)
                                .text_color(Hsla::from(rgb(FIELD_BLUE_BORDER))),
                        );
                    layer = layer.child(hit);
                }
                FieldKind::Signature {
                    signed,
                    signer_name,
                } => {
                    let fname = widget.field_name.clone();
                    let sig_page = widget.page;
                    let sig_rect = widget.page_rect;
                    let sig_w = widget.w.max(32.0);
                    let sig_h = widget.h.max(20.0);
                    let badge_state = signed.then(|| {
                        sig_verifications
                            .get(&widget.field_name)
                            .copied()
                            .unwrap_or(SigBadgeState::UnverifiedIdentity)
                    });
                    let tooltip_text = if let Some(state) = badge_state {
                        let who = signer_name.as_deref().unwrap_or("Signer");
                        let status_label = t!(state.label_key());
                        t!(
                            "forms.sig.signed_status_tooltip",
                            name = who,
                            status = status_label
                        )
                    } else {
                        t!("forms.sig.unsigned_tooltip", field = tip.clone())
                    };
                    let mut badge_box = view()
                        .absolute()
                        .left(px(widget.x))
                        .top(px(widget.y))
                        .w(px(sig_w))
                        .h(px(sig_h))
                        .rounded(px(4.0))
                        .cursor(Cursor::Pointer)
                        .role(AccessibilityRole::Button)
                        .label(tooltip_text.clone())
                        .tooltip(crate::toolbar_icons::placed_tooltip(
                            tooltip_text,
                            Placement::Top,
                        ))
                        .pointer_events(PointerEvents::Auto)
                        .on_press(move |_: &PressEvent| {
                            open_choice.set(None);
                            commit_active_text(None);
                            if let Some(fs) = forms_sign {
                                fs.open_sign_field(pane, fname.clone(), sig_page, sig_rect, signed);
                            }
                        });
                    if let Some(state) = badge_state {
                        let border_hex = state.border_hex();
                        let badge_bg = state.badge_bg_hex();
                        let badge_fg = state.badge_fg_hex();
                        badge_box = badge_box
                            .bg(hsla_alpha(border_hex, 0.10))
                            .border_1()
                            .border_color(hsla_alpha(border_hex, 0.82))
                            .hover(move |s| {
                                s.bg(hsla_alpha(border_hex, 0.20))
                                    .border_color(Hsla::from(rgb(border_hex)))
                            })
                            .items_end()
                            .justify_start()
                            .p(px(2.0))
                            .child(
                                view()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(3.0))
                                    .bg(Hsla::from(rgb(badge_bg)))
                                    .child(
                                        text(t!(state.label_key()))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Hsla::from(rgb(badge_fg))),
                                    ),
                            );
                    } else {
                        let compact = sig_w < 84.0 || sig_h < 22.0;
                        let label_str = if compact {
                            t!("forms.sig.sign_short")
                        } else {
                            t!("forms.sig.sign_here")
                        };
                        let font_px = if compact { 10.0 } else { 11.5 };
                        badge_box = badge_box
                            .bg(hsla_alpha(SIG_AMBER_FILL, 0.22))
                            .border_2()
                            .border_color(Hsla::from(rgb(SIG_AMBER_BORDER)))
                            .hover(|s| {
                                s.bg(hsla_alpha(SIG_AMBER_FILL, 0.36))
                                    .border_color(Hsla::from(rgb(SIG_AMBER_BADGE_BG)))
                            })
                            .items_center()
                            .justify_center()
                            .p(px(2.0))
                            .child(
                                view()
                                    .px(px(if compact { 5.0 } else { 8.0 }))
                                    .py(px(if compact { 1.5 } else { 3.0 }))
                                    .rounded(px(4.0))
                                    .bg(Hsla::from(rgb(SIG_AMBER_BADGE_BG)))
                                    .shadow_xs()
                                    .child(
                                        text(label_str)
                                            .text_size(px(font_px))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Hsla::from(rgb(SIG_AMBER_BADGE_FG))),
                                    ),
                            );
                    }
                    layer = layer.child(badge_box);
                }
                FieldKind::Pushbutton { .. } => {}
                _ => {}
            }
        }
        layer.into_element()
    });

    let choice_popover_layer = when(
        move || open_choice.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some(pop) = open_choice.get() else {
                    return view().into_element();
                };
                let pop_w = pop.w.clamp(170.0, 360.0);
                let pop_top = if pop.y > 420.0 {
                    (pop.y - 210.0).max(8.0)
                } else {
                    pop.y + pop.h + 2.0
                };
                let mut rows = view().gap(px(2.0));
                if pop.editable {
                    let fname_custom = pop.field_name.clone();
                    let submit_custom = move || {
                        let typed = untracked(|| choice_custom_draft.get());
                        open_choice.set(None);
                        let val = if typed.trim().is_empty() {
                            FieldValue::None
                        } else {
                            FieldValue::Choice(vec![typed])
                        };
                        let _ = commit_field_value(fname_custom.clone(), val);
                    };
                    rows = rows.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pb_1()
                            .border_b_1()
                            .border_b_color(move || theme().border)
                            .child(
                                input()
                                    .value(move || choice_custom_draft.get())
                                    .on_change(move |v: &str| {
                                        choice_custom_draft.set(v.to_owned());
                                    })
                                    .on_submit(move |_: &str| submit_custom())
                                    .placeholder(t!("forms.value_placeholder"))
                                    .label(t!("forms.value_label"))
                                    .flex_1()
                                    .h(px(28.0))
                                    .px_2()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(move || theme().input)
                                    .bg(move || theme().background)
                                    .text_size(px(12.0))
                                    .text_color(move || theme().foreground)
                                    .placeholder_color(move || color(theme().muted_foreground))
                                    .caret_color(move || color(theme().foreground)),
                            ),
                    );
                }

                for opt in pop.options {
                    let fname = pop.field_name.clone();
                    let exp = opt.export_value.clone();
                    let disp = opt.display_label.clone();
                    let is_selected = pop
                        .selected
                        .iter()
                        .any(|s| s == &opt.export_value || s == &opt.display_label);
                    let cur_selected = pop.selected.clone();
                    let multi = pop.multi_select;
                    let row_label = if is_selected {
                        format!("✓ {disp}")
                    } else {
                        format!("   {disp}")
                    };
                    rows = rows.child(
                        button()
                            .accessibility_label(disp.clone())
                            .on_press(move || {
                                let next_items = if multi {
                                    let mut items = cur_selected.clone();
                                    if let Some(pos) = items.iter().position(|s| s == &exp) {
                                        items.remove(pos);
                                    } else {
                                        items.push(exp.clone());
                                    }
                                    items
                                } else {
                                    vec![exp.clone()]
                                };
                                let val = if next_items.is_empty() {
                                    FieldValue::None
                                } else {
                                    FieldValue::Choice(next_items.clone())
                                };
                                if multi {
                                    open_choice.update(|o| {
                                        if let Some(state) = o {
                                            state.selected = next_items;
                                        }
                                    });
                                } else {
                                    open_choice.set(None);
                                }
                                let _ = commit_field_value(fname.clone(), val);
                            })
                            .w_full()
                            .min_h(px(28.0))
                            .px_2()
                            .py_1()
                            .rounded(px(4.0))
                            .items_start()
                            .justify_center()
                            .bg(move || {
                                if is_selected {
                                    theme().accent
                                } else {
                                    theme().popover
                                }
                            })
                            .hover(|s| s.bg(move || theme().accent))
                            .child(
                                text(row_label)
                                    .text_size(px(12.5))
                                    .text_color(move || theme().popover_foreground),
                            ),
                    );
                }

                view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(
                        view()
                            .absolute()
                            .inset_0()
                            .pointer_events(PointerEvents::Auto)
                            .on_press(move |_: &PressEvent| open_choice.set(None)),
                    )
                    .child(
                        view()
                            .absolute()
                            .left(px(pop.x.max(4.0)))
                            .top(px(pop_top))
                            .w(px(pop_w))
                            .max_h(px(220.0))
                            .p_1()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().popover)
                            .shadow_lg()
                            .pointer_events(PointerEvents::Auto)
                            .on_key_down(move |ev: &KeyEvent| {
                                if ev.key.eq_ignore_ascii_case("escape") {
                                    open_choice.set(None);
                                    pane.focus.focus();
                                }
                            })
                            .child(scroll().max_h(px(208.0)).child(rows)),
                    )
                    .into_element()
            })
        },
    );

    let status_toast_layer = when(
        move || status_banner.with(Option::is_some),
        move || {
            view()
                .absolute()
                .top(px(10.0))
                .left(px(16.0))
                .right(px(16.0))
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(Hsla::from(rgb(SIG_AMBER_BORDER)))
                        .bg(move || theme().popover)
                        .shadow_md()
                        .pointer_events(PointerEvents::Auto)
                        .child(
                            text(move || status_banner.get().unwrap_or_default())
                                .text_size(px(12.0))
                                .text_color(move || theme().popover_foreground),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("action.close"))
                                .on_press(move || status_banner.set(None))
                                .px_1()
                                .rounded(px(4.0))
                                .hover(|s| s.bg(move || theme().accent))
                                .child(
                                    text("×")
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(move || theme().muted_foreground),
                                ),
                        ),
                )
        },
    );

    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(widgets_layer)
        .child(choice_popover_layer)
        .child(status_toast_layer)
}

#[cfg(test)]
mod tests {
    use ecclesia_core::forms::{ChoiceKind, WidgetAppearance};

    use super::*;

    fn sample_overlay_form() -> AcroForm {
        let mut form = AcroForm::new();

        let mut name = FormField::text("full_name", "Ada");
        name.flags = name.flags.with(FieldFlags::REQUIRED);
        name.widgets.push(WidgetAppearance::at(
            0,
            PageRect {
                x0: 50.0,
                y0: 40.0,
                x1: 250.0,
                y1: 64.0,
            },
        ));
        form.add_field(name);

        let mut total = FormField::text("readonly_total", "100");
        total.flags = total.flags.with(FieldFlags::READ_ONLY);
        total.widgets.push(WidgetAppearance::at(
            0,
            PageRect {
                x0: 50.0,
                y0: 80.0,
                x1: 150.0,
                y1: 104.0,
            },
        ));
        form.add_field(total);

        let mut agree = FormField::checkbox("agree", "Yes", FieldValue::Boolean(false));
        agree.widgets.push(WidgetAppearance::at(
            0,
            PageRect {
                x0: 50.0,
                y0: 120.0,
                x1: 68.0,
                y1: 138.0,
            },
        ));
        form.add_field(agree);

        let mut country = FormField::text("country", "");
        country.kind = FieldKind::Choice {
            kind: ChoiceKind::Combo,
            options: vec![ChoiceOption::simple("US"), ChoiceOption::simple("UK")],
            editable: false,
            multi_select: false,
        };
        country.widgets.push(WidgetAppearance::at(
            1,
            PageRect {
                x0: 60.0,
                y0: 50.0,
                x1: 200.0,
                y1: 74.0,
            },
        ));
        form.add_field(country);

        let mut sig_visible = FormField::text("ApplicantSig", "");
        sig_visible.kind = FieldKind::Signature {
            signed: false,
            signer_name: None,
        };
        sig_visible.widgets.push(WidgetAppearance::at(
            0,
            PageRect {
                x0: 50.0,
                y0: 200.0,
                x1: 250.0,
                y1: 260.0,
            },
        ));
        form.add_field(sig_visible);

        let mut sig_invisible = FormField::text("CertSig", "");
        sig_invisible.kind = FieldKind::Signature {
            signed: true,
            signer_name: Some("Certifier".to_owned()),
        };
        sig_invisible.widgets.push(WidgetAppearance::at(
            0,
            PageRect {
                x0: 0.0,
                y0: 0.0,
                x1: 0.0,
                y1: 0.0,
            },
        ));
        form.add_field(sig_invisible);

        form
    }

    #[test]
    fn projects_widgets_across_zoom_offset_and_rotation_and_skips_zero_rect_signatures() {
        let form = sample_overlay_form();
        // Page 0 zoomed 1.5x with (100, 20) viewport offset.
        let map_p0 = ToScreen::through((100.0, 20.0), (101.5, 20.0), (100.0, 21.5));
        // Page 1 rotated 90 degrees clockwise, scaled 2x.
        let map_p1 = ToScreen::through((700.0, 40.0), (700.0, 42.0), (698.0, 40.0));
        let maps = vec![(0, map_p0, 612.0, 792.0), (1, map_p1, 612.0, 792.0)];

        let projected = project_form_widgets(&form, &maps);
        // Zero-rect CertSig must be filtered out; visible widgets on pages 0 and 1 remain.
        assert!(
            !projected.iter().any(|w| w.field_name == "CertSig"),
            "zero-area invisible signature must not produce an overlay hitbox"
        );

        let name = projected
            .iter()
            .find(|w| w.field_name == "full_name")
            .expect("full_name projected");
        assert!((name.x - 175.0).abs() < 0.01);
        assert!((name.y - 80.0).abs() < 0.01);
        assert!((name.w - 300.0).abs() < 0.01);
        assert!((name.h - 36.0).abs() < 0.01);

        let sig = projected
            .iter()
            .find(|w| w.field_name == "ApplicantSig")
            .expect("visible signature field must project");
        assert!(matches!(
            sig.kind,
            FieldKind::Signature { signed: false, .. }
        ));
        assert!((sig.w - 300.0).abs() < 0.01);
        assert!((sig.h - 90.0).abs() < 0.01);

        let country = projected
            .iter()
            .find(|w| w.field_name == "country")
            .expect("rotated page 1 choice field projected");
        // Under 90-deg rotation at 2x: page width (140pt) becomes screen height (280px),
        // page height (24pt) becomes screen width (48px).
        assert!((country.w - 48.0).abs() < 0.01);
        assert!((country.h - 280.0).abs() < 0.01);
    }

    #[test]
    fn tab_order_steps_forward_and_backward_skipping_readonly_and_invisible_fields() {
        let form = sample_overlay_form();
        let (f1, p1, _) = step_tab_field(&form, "full_name", false).expect("next after full_name");
        assert_eq!(f1, "agree", "read-only field must be skipped");
        assert_eq!(p1, 0);

        let (f2, p2, k2) = step_tab_field(&form, "agree", false).expect("next after agree");
        assert_eq!(f2, "ApplicantSig");
        assert_eq!(p2, 0);
        assert!(matches!(k2, FieldKind::Signature { signed: false, .. }));

        let (f3, p3, _) = step_tab_field(&form, "ApplicantSig", false).expect("next after sig");
        assert_eq!(f3, "country");
        assert_eq!(p3, 1);

        // Wraps around cleanly both forward and backward.
        let (wrapped_fwd, _, _) = step_tab_field(&form, "country", false).expect("wrap forward");
        assert_eq!(wrapped_fwd, "full_name");

        let (wrapped_back, _, _) = step_tab_field(&form, "full_name", true).expect("wrap backward");
        assert_eq!(wrapped_back, "country");
    }

    #[test]
    fn sig_badge_state_classifies_three_honest_states_and_never_trusts_self_signed() {
        use ecclesia_core::signing::{
            CertRole, CertValidity, DistinguishedName, SignDocumentRequest, SignatureAppearance,
            X509Certificate, sign_pdf_bytes,
        };
        use ed25519_dalek::SigningKey;

        assert_eq!(
            SigBadgeState::classify(TrustStatus::Trusted, PostSignModification::Unmodified),
            SigBadgeState::Trusted
        );
        assert_eq!(SigBadgeState::Trusted.border_hex(), 0x16_A34A);

        assert_eq!(
            SigBadgeState::classify(TrustStatus::Trusted, PostSignModification::Modified),
            SigBadgeState::ModifiedAfterSigning
        );
        assert_eq!(
            SigBadgeState::classify(TrustStatus::UnknownIssuer, PostSignModification::Unmodified),
            SigBadgeState::UnverifiedIdentity
        );
        assert_eq!(SigBadgeState::UnverifiedIdentity.border_hex(), 0xD9_7706);
        assert_eq!(
            SigBadgeState::classify(TrustStatus::UnknownIssuer, PostSignModification::Modified),
            SigBadgeState::ModifiedAfterSigning
        );
        assert_eq!(
            SigBadgeState::classify(TrustStatus::Tampered, PostSignModification::Unmodified),
            SigBadgeState::ModifiedAfterSigning
        );
        assert_eq!(
            SigBadgeState::classify(
                TrustStatus::ByteRangeIncomplete,
                PostSignModification::Unmodified
            ),
            SigBadgeState::ModifiedAfterSigning
        );
        assert_eq!(SigBadgeState::ModifiedAfterSigning.border_hex(), 0xDC_2626);

        let mut pdf = Vec::new();
        let mut offsets = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.7\n");
        let mut push_obj = |id: u32, body: &str| {
            offsets.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        push_obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        push_obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        push_obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
        let xref_off = pdf.len();
        pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
        for (_, off) in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n")
                .as_bytes(),
        );

        let key = SigningKey::from_bytes(&[7u8; 32]);
        let cert = X509Certificate::issue_ed25519(
            &DistinguishedName::with_common_name("Self Signer"),
            &key.verifying_key(),
            None,
            &key,
            CertValidity::default(),
            CertRole::EndEntity,
            99,
        )
        .expect("self-signed cert");
        let signed = sign_pdf_bytes(
            &pdf,
            &SignDocumentRequest {
                signer_cert: &cert,
                chain_certs: &[],
                signing_key: &key,
                field_name: "SelfSig".to_owned(),
                reason: Some("Review".to_owned()),
                location: None,
                signing_time: 1_760_000_000,
                appearance: SignatureAppearance::Invisible,
                certification: None,
                timestamp_token_der: None,
            },
        )
        .expect("sign self-signed pdf");

        let badges = verify_signature_badges(&signed);
        assert_eq!(
            badges.get("SelfSig").copied(),
            Some(SigBadgeState::UnverifiedIdentity),
            "self-signed signature must show UnverifiedIdentity (amber), never Trusted (green)"
        );

        let mut tampered = signed;
        let pos = tampered
            .windows(8)
            .position(|w| w == b"MediaBox")
            .expect("find MediaBox");
        tampered[pos] = b'X';
        let tampered_badges = verify_signature_badges(&tampered);
        assert_eq!(
            tampered_badges.get("SelfSig").copied(),
            Some(SigBadgeState::ModifiedAfterSigning),
            "tampered signature must show ModifiedAfterSigning (red)"
        );
    }
}
