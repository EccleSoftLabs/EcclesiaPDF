//! Phase 7 Forms filling, validation, export/import, autofill profiles, flattening, and
//! digital signature verification/signing/LTV UI (`O.11`–`O.16`, `O.20`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ecclesia_core::forms::{
    AcroForm, FieldKind, FieldValue, FlattenTarget, FormField, flatten_pdf_bytes,
};
use ecclesia_core::signing::{
    CertRole, CertValidity, DistinguishedName, DocMdpPermission, DocumentEditKind, PadesLevel,
    SignatureAppearance, TrustStatus, TrustStore, VisibleAppearance, VisibleSignatureContent,
    X509Certificate, verify_pdf_signatures,
};
use ecclesia_features::forms::{
    ExportScope, FormProfile, FormSession, ProfileMatchMode, ProfileStore, apply_profile,
    export_csv, export_fdf, export_json, export_xfdf, import_csv, import_fdf, import_json,
    import_xfdf,
};
use ecclesia_features::signing::{
    EditGuardDecision, OnlineTimestampConsent, SignaturePanelModel, SigningWorkflow,
    TimestampConfig, evaluate_edit_guard, extract_signed_revision,
};
use ecclesia_mupdf::{Document, PageBox, PagePoint, PageRect};
use ed25519_dalek::SigningKey;
use nsh_base::{button, input, switch, theme, toggle};
use nsh_core::prelude::*;

use super::ai_ui::{labeled_field, pill_button, status_caption};
use crate::bookmarks::field;
use crate::editing::show_message;
use crate::forms_overlay::{
    SigBadgeState, apply_updated_pdf_bytes_live, commit_form_to_live_pdf, verify_signature_badges,
};
use crate::list_dialog::{card, list_dialog};
use crate::panes::{Pane, Panes};
use crate::settings::{self, Live, write_atomically};
use crate::settings_window::{SWITCH_THUMB, SWITCH_TRACK, segment_owned, segmented};
use crate::workspaces::Workspaces;

/// `settings.toml` key authorizing remote RFC 3161 TSA timestamping (`O.14` / `O.20`).
pub(crate) const TSA_REMOTE_CONSENT: &str = "tsa_remote_consent";
/// `settings.toml` key storing an optional remote TSA URL (`O.14` / `O.20`).
pub(crate) const TSA_REMOTE_URL: &str = "tsa_remote_url";

/// Domain-separation entropy bound to DPAPI-protected local Ed25519 signing seeds.
const SIGNING_KEY_DPAPI_ENTROPY: &[u8] = b"EcclesiaPDF.SigningKey.v1";
/// DPAPI-protected Ed25519 signing seed filename inside [`signing_dir`].
const PROTECTED_KEY_FILE: &str = "default-ed25519.dpapi";
/// Legacy plaintext Ed25519 signing seed filename rotated or migrated on load.
const LEGACY_KEY_FILE: &str = "default-ed25519.key";
/// Historical insecure hardcoded key seed that must never be reused.
const LEGACY_INSECURE_SEED: [u8; 32] = [0x42u8; 32];

/// Default dimensions and page-edge margin (points) for free-placed visible signature stamps.
const STAMP_WIDTH_PT: f32 = 200.0;
const STAMP_HEIGHT_PT: f32 = 56.0;
const STAMP_MARGIN_PT: f32 = 36.0;

/// Logical dimensions of the interactive handwritten signature drawing pad inside the signing modal.
const SIGN_PAD_W: f32 = 340.0;
const SIGN_PAD_H: f32 = 88.0;

/// High-contrast paper ink used for the signature preview and drawing pad (readable in Light & Dark modes).
const SIGN_PAPER_INK: u32 = 0x0F_172A;
const SIGN_PAPER_MUTED: u32 = 0x47_5569;
const SIGN_AMBER_BORDER: u32 = 0xD9_7706;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn profiles_db_path() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-profiles"))
        .join("form_profiles.sqlite")
}

fn signing_dir() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-signing"))
        .join("signing")
}

/// Active sub-view in the Forms dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FormsTab {
    /// Fill, validate & tab-navigate AcroForm fields (`O.11`).
    #[default]
    Fill,
    /// Import/export JSON, CSV, FDF, XFDF and manage reusable autofill profiles (`O.12`).
    ExchangeAndProfiles,
}

/// Visual appearance style inside the Digital Signatures wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SignatureStyle {
    /// Typed signer name rendered with Helvetica inside the signature box.
    #[default]
    Typed,
    /// Freehand handwritten strokes drawn on the signature pad.
    Handwritten,
}

/// Corner preset for placing a free-positioned visible signature stamp on the chosen page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SignPlacementPreset {
    /// Bottom-right corner of the target page (default).
    #[default]
    BottomRight,
    /// Bottom-left corner of the target page.
    BottomLeft,
    /// Top-right corner of the target page.
    TopRight,
    /// Top-left corner of the target page.
    TopLeft,
}

impl SignPlacementPreset {
    const ALL: [Self; 4] = [
        Self::BottomRight,
        Self::BottomLeft,
        Self::TopRight,
        Self::TopLeft,
    ];

    const fn label_key(self) -> &'static str {
        match self {
            Self::BottomRight => "sign.placement.bottom_right",
            Self::BottomLeft => "sign.placement.bottom_left",
            Self::TopRight => "sign.placement.top_right",
            Self::TopLeft => "sign.placement.top_left",
        }
    }

    #[must_use]
    fn rect_for_page_size(self, page_w: f32, page_h: f32) -> PageRect {
        let w = if page_w.is_finite() && page_w > 1.0 {
            page_w
        } else {
            612.0
        };
        let h = if page_h.is_finite() && page_h > 1.0 {
            page_h
        } else {
            792.0
        };
        let margin_x = STAMP_MARGIN_PT.min((w * 0.1).max(4.0));
        let margin_y = STAMP_MARGIN_PT.min((h * 0.1).max(4.0));
        let stamp_w = STAMP_WIDTH_PT.min((w - 2.0 * margin_x).max(20.0));
        let stamp_h = STAMP_HEIGHT_PT.min((h - 2.0 * margin_y).max(16.0));
        let (x0, y0) = match self {
            Self::BottomRight => (
                (w - margin_x - stamp_w).max(margin_x),
                (h - margin_y - stamp_h).max(margin_y),
            ),
            Self::BottomLeft => (margin_x, (h - margin_y - stamp_h).max(margin_y)),
            Self::TopRight => ((w - margin_x - stamp_w).max(margin_x), margin_y),
            Self::TopLeft => (margin_x, margin_y),
        };
        PageRect {
            x0,
            y0,
            x1: x0 + stamp_w,
            y1: y0 + stamp_h,
        }
    }
}

/// Visual emphasis for signing footer action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignButtonTone {
    Primary,
    Secondary,
}

/// Notice returned when loading or migrating the local DPAPI-protected Ed25519 signing seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SigningKeyNotice {
    None,
    ReplacedInsecureLegacyKey,
}

struct LoadedSigningKey {
    seed: [u8; 32],
    notice: SigningKeyNotice,
}

struct SignExecutionResult {
    bytes: Vec<u8>,
    notice: SigningKeyNotice,
}

/// Pre-targeted PDF signature form field (e.g. clicked directly on the page or in Forms Fill tab).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SignTarget {
    pub(crate) field_name: String,
    pub(crate) page: usize,
    pub(crate) rect: PageRect,
    pub(crate) already_signed: bool,
}

/// Lazily allocated reactive state backing Forms and Digital Signatures dialogs.
#[derive(Clone, Copy)]
struct FormsSignInner {
    forms_tab: Signal<FormsTab>,
    form_session: Stored<Option<FormSession>>,
    form_sig_badges: Stored<HashMap<String, SigBadgeState>>,
    form_rev: Signal<u64>,
    field_value_draft: Signal<String>,
    profile_name_draft: Signal<String>,
    saved_profiles: Stored<Vec<FormProfile>>,
    forms_status: Signal<String>,
    sig_panel: Stored<Option<SignaturePanelModel>>,
    sig_signed_again_later: Stored<Vec<bool>>,
    sig_rev: Signal<u64>,
    sign_target: Signal<Option<SignTarget>>,
    available_sig_fields: Stored<Vec<SignTarget>>,
    sign_page: Signal<usize>,
    sign_page_count: Signal<usize>,
    sign_placement: Signal<SignPlacementPreset>,
    sign_style: Signal<SignatureStyle>,
    drawn_strokes: Stored<Vec<Vec<PagePoint>>>,
    drawing_active: Signal<bool>,
    draw_rev: Signal<u64>,
    signer_name: Signal<String>,
    signer_organization: Signal<String>,
    signer_country: Signal<String>,
    sign_reason: Signal<String>,
    sign_location: Signal<String>,
    pades_level: Signal<PadesLevel>,
    sign_visible: Signal<bool>,
    sig_status: Signal<String>,
}

impl FormsSignInner {
    fn new() -> Self {
        Self {
            forms_tab: signal(FormsTab::Fill),
            form_session: stored(None),
            form_sig_badges: stored(HashMap::new()),
            form_rev: signal(0),
            field_value_draft: signal(String::new()),
            profile_name_draft: signal("Default Profile".to_owned()),
            saved_profiles: stored(Vec::new()),
            forms_status: signal(String::new()),
            sig_panel: stored(None),
            sig_signed_again_later: stored(Vec::new()),
            sig_rev: signal(0),
            sign_target: signal(None),
            available_sig_fields: stored(Vec::new()),
            sign_page: signal(0),
            sign_page_count: signal(1),
            sign_placement: signal(SignPlacementPreset::BottomRight),
            sign_style: signal(SignatureStyle::Typed),
            drawn_strokes: stored(Vec::new()),
            drawing_active: signal(false),
            draw_rev: signal(0),
            signer_name: signal(String::new()),
            signer_organization: signal(String::new()),
            signer_country: signal(String::new()),
            sign_reason: signal("Approved".to_owned()),
            sign_location: signal(String::new()),
            pades_level: signal(PadesLevel::B),
            sign_visible: signal(true),
            sig_status: signal(String::new()),
        }
    }
}

/// Persistent UI state for Forms & Digital Signatures dialogs and on-page form editing focus.
/// Heavy dialog signals and session/signature stores are deferred until first open.
#[derive(Clone, Copy)]
pub(crate) struct FormsSignUiState {
    owner: Owner,
    forms_open: Signal<bool>,
    signatures_open: Signal<bool>,
    inline_editing: Signal<bool>,
    inner: Stored<Option<FormsSignInner>>,
}

impl FormsSignUiState {
    /// Creates lightweight visibility state for Phase 7 Forms & Signing UI without startup allocations.
    pub(crate) fn new() -> Self {
        Self {
            owner: Owner::current(),
            forms_open: signal(false),
            signatures_open: signal(false),
            inline_editing: signal(false),
            inner: stored(None),
        }
    }

    fn ensure_initialized(self) -> FormsSignInner {
        self.inner
            .with(|slot| *slot.get_or_insert_with(|| self.owner.run(FormsSignInner::new)))
    }

    /// True when either the Forms or Digital Signatures modal is displayed.
    pub(crate) fn any_dialog_open(self) -> bool {
        self.forms_open.get() || self.signatures_open.get()
    }

    /// True while an on-page AcroForm text input or choice dropdown has keyboard focus (tracked).
    pub(crate) fn is_inline_editing(self) -> bool {
        self.inline_editing.get()
    }

    /// Updates whether an on-page AcroForm widget is currently capturing keyboard input.
    pub(crate) fn set_inline_editing(self, editing: bool) {
        if untracked(|| self.inline_editing.try_get()).is_some_and(|cur| cur != editing) {
            let _ = self.inline_editing.try_set(editing);
        }
    }

    /// Opens the Forms dialog and loads the active PDF's AcroForm (`O.11`–`O.12`).
    pub(crate) fn open_forms(self, panes: Panes) {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let inner = self.ensure_initialized();
        let bytes = std::fs::read(&resolved).unwrap_or_default();
        match AcroForm::from_pdf_bytes(&bytes) {
            Ok(form) => {
                let has_signed_signature = form
                    .fields()
                    .iter()
                    .any(|f| matches!(f.kind, FieldKind::Signature { signed: true, .. }));
                let badges = if has_signed_signature {
                    verify_signature_badges(&bytes)
                } else {
                    HashMap::new()
                };
                let session = FormSession::new(form);
                let active_val = session
                    .active_field()
                    .and_then(|n| session.form().field(n))
                    .map(field_value_display)
                    .unwrap_or_default();
                inner.field_value_draft.set(active_val);
                inner.form_sig_badges.with(|slot| *slot = badges);
                inner.form_session.with(|slot| *slot = Some(session));
                inner.forms_status.set(String::new());
            }
            Err(err) => {
                inner.form_sig_badges.with(HashMap::clear);
                inner.form_session.with(|slot| *slot = None);
                inner.forms_status.set(err.to_string());
            }
        }
        if let Ok(conn) = ecclesia_store::rusqlite::Connection::open(profiles_db_path())
            && let Ok(store) = ProfileStore::load_from_sqlite(&conn)
        {
            let list: Vec<FormProfile> = store.list().into_iter().cloned().collect();
            inner.saved_profiles.with(|slot| *slot = list);
        }
        inner.form_rev.update(|r| *r = r.wrapping_add(1));
        self.forms_open.set(true);
    }

    /// Flattens AcroForm fields of the active PDF into a chosen output PDF (`O.13`).
    pub(crate) fn flatten_forms(self, panes: Panes) {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "form".to_owned());
        let answer = file_dialog()
            .title(t!("forms.flatten.title"))
            .file_name(format!("{stem}-flattened.pdf"))
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let res = blocking(move || {
                let bytes = std::fs::read(&resolved).map_err(|e| e.to_string())?;
                let flat = flatten_pdf_bytes(&bytes, FlattenTarget::FormsOnly)
                    .map_err(|e| e.to_string())?;
                write_atomically(&dest, &flat).map_err(|e| e.to_string())?;
                Ok::<_, String>(dest)
            })
            .await;
            match res {
                Ok(Ok(dest)) => show_message(
                    t!("forms.flatten.done_title"),
                    t!("forms.flatten.done_detail", path = dest.to_string_lossy()),
                ),
                Ok(Err(err)) => show_message(t!("forms.flatten.title"), err),
                Err(err) => show_message(t!("forms.flatten.title"), err.to_string()),
            }
        });
    }

    /// Opens the Digital Signatures inspector and signing wizard (`O.14`–`O.16`, `O.20`).
    pub(crate) fn open_signatures(self, panes: Panes) {
        let pane = panes.active();
        let Some(path) = pane.tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let inner = self.ensure_initialized();
        let current_page = untracked(|| pane.pages.current());
        let total_pages = untracked(|| pane.pages.count()).max(1);
        inner
            .sign_page
            .set(current_page.min(total_pages.saturating_sub(1)));
        inner.sign_page_count.set(total_pages);
        refresh_signatures_state(inner, &resolved);
        check_signing_key_on_open(inner);
        // Auto-select the first unsigned visible signature form field when present.
        let default_target = inner
            .available_sig_fields
            .with(|fields| fields.iter().find(|f| !f.already_signed).cloned());
        inner.sign_target.set(default_target);
        inner.sign_visible.set(true);
        self.signatures_open.set(true);
    }

    /// Opens the Digital Signatures dialog pre-targeted at a specific PDF signature form field
    /// (invoked directly from the on-page signature badge or the Forms Fill tab).
    pub(crate) fn open_sign_field(
        self,
        pane: Pane,
        field_name: String,
        page: usize,
        rect: PageRect,
        already_signed: bool,
    ) {
        let Some(path) = untracked(|| pane.tabs.shown_path()) else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let inner = self.ensure_initialized();
        let total_pages = untracked(|| pane.pages.count()).max(1);
        inner.sign_page.set(page.min(total_pages.saturating_sub(1)));
        inner.sign_page_count.set(total_pages);
        refresh_signatures_state(inner, &resolved);
        check_signing_key_on_open(inner);
        inner.sign_target.set(Some(SignTarget {
            field_name,
            page,
            rect,
            already_signed,
        }));
        inner.sign_visible.set(true);
        self.forms_open.set(false);
        self.signatures_open.set(true);
    }
}

fn collect_signature_targets(bytes: &[u8]) -> Vec<SignTarget> {
    let Ok(form) = AcroForm::from_pdf_bytes(bytes) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    for f in form.fields() {
        if let FieldKind::Signature { signed, .. } = &f.kind {
            if let Some(widget) = f.widgets.first() {
                let w = (widget.rect.x1 - widget.rect.x0).abs();
                let h = (widget.rect.y1 - widget.rect.y0).abs();
                let rect = if w >= 2.0 && h >= 2.0 {
                    widget.rect
                } else {
                    PageRect {
                        x0: 40.0,
                        y0: 40.0,
                        x1: 240.0,
                        y1: 96.0,
                    }
                };
                targets.push(SignTarget {
                    field_name: f.name.clone(),
                    page: widget.page,
                    rect,
                    already_signed: *signed,
                });
            } else {
                targets.push(SignTarget {
                    field_name: f.name.clone(),
                    page: 0,
                    rect: PageRect {
                        x0: 40.0,
                        y0: 40.0,
                        x1: 240.0,
                        y1: 96.0,
                    },
                    already_signed: *signed,
                });
            }
        }
    }
    targets
}

fn refresh_signatures_state(inner: FormsSignInner, resolved: &Path) {
    let bytes = std::fs::read(resolved).unwrap_or_default();
    let store = TrustStore::new();
    match SignaturePanelModel::inspect(&bytes, &store) {
        Ok(panel) => {
            inner.sig_panel.with(|slot| *slot = Some(panel));
            inner.sig_status.set(String::new());
        }
        Err(err) => {
            inner.sig_panel.with(|slot| *slot = None);
            inner.sig_status.set(err.to_string());
        }
    }
    let signed_again_flags = verify_pdf_signatures(&bytes, &store)
        .map(|vers| {
            vers.iter()
                .map(|v| v.is_valid_with_subsequent_signatures())
                .collect()
        })
        .unwrap_or_default();
    inner
        .sig_signed_again_later
        .with(|slot| *slot = signed_again_flags);
    let badges = verify_signature_badges(&bytes);
    inner.form_sig_badges.with(|slot| *slot = badges);
    let sig_fields = collect_signature_targets(&bytes);
    inner.available_sig_fields.with(|slot| *slot = sig_fields);
    inner.sig_rev.update(|r| *r = r.wrapping_add(1));
}

fn check_signing_key_on_open(inner: FormsSignInner) {
    let dir = signing_dir();
    if !dir.join(LEGACY_KEY_FILE).exists() {
        return;
    }
    match load_or_create_signing_key_in(&dir) {
        Ok(loaded) if loaded.notice == SigningKeyNotice::ReplacedInsecureLegacyKey => {
            inner.sig_status.set(t!("sign.legacy_key_replaced"));
        }
        Ok(_) => {}
        Err(err) => {
            inner.sig_status.set(err);
        }
    }
}

fn field_value_display(field: &FormField) -> String {
    match &field.kind {
        FieldKind::Signature {
            signed,
            signer_name,
        } => {
            if *signed {
                signer_name
                    .clone()
                    .unwrap_or_else(|| t!("forms.sig.signed_badge"))
            } else {
                String::new()
            }
        }
        _ => match &field.value {
            FieldValue::None => String::new(),
            FieldValue::Text(s) => s.clone(),
            FieldValue::Boolean(b) => {
                if *b {
                    "true".to_owned()
                } else {
                    "false".to_owned()
                }
            }
            FieldValue::Choice(v) => v.join(", "),
        },
    }
}

fn field_list_label(field: &FormField) -> String {
    let unsigned_tag = if matches!(field.kind, FieldKind::Signature { signed: false, .. }) {
        t!("forms.sig.sign_here")
    } else {
        String::new()
    };
    field_list_label_with(field, &unsigned_tag)
}

fn field_list_label_with(field: &FormField, unsigned_tag: &str) -> String {
    match &field.kind {
        FieldKind::Signature {
            signed: true,
            signer_name,
        } => {
            let who = signer_name.as_deref().unwrap_or("Signed");
            format!("✓ {} [{}]", field.name, who)
        }
        FieldKind::Signature { signed: false, .. } => {
            format!("✍ {} [{}]", field.name, unsigned_tag)
        }
        FieldKind::Checkbox { .. } => {
            let mark = if matches!(field.value, FieldValue::Boolean(true)) {
                "☑"
            } else {
                "☐"
            };
            format!("{mark} {}", field.name)
        }
        _ => {
            let disp = field_value_display(field);
            format!(
                "{}: {}",
                field.name,
                if disp.is_empty() { "-" } else { &disp }
            )
        }
    }
}

fn parse_value_for_field(kind: &FieldKind, raw: &str) -> FieldValue {
    match kind {
        FieldKind::Checkbox { .. } => {
            let trimmed = raw.trim();
            FieldValue::Boolean(
                trimmed.eq_ignore_ascii_case("true")
                    || trimmed == "1"
                    || trimmed.eq_ignore_ascii_case("yes")
                    || trimmed.eq_ignore_ascii_case("on"),
            )
        }
        FieldKind::RadioGroup { .. } => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
                FieldValue::None
            } else {
                FieldValue::Text(trimmed.to_owned())
            }
        }
        FieldKind::Choice { .. } => {
            let items: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if items.is_empty() {
                FieldValue::None
            } else {
                FieldValue::Choice(items)
            }
        }
        FieldKind::Text { .. } => {
            if raw.is_empty() {
                FieldValue::None
            } else {
                FieldValue::Text(raw.to_owned())
            }
        }
        _ => FieldValue::Text(raw.to_owned()),
    }
}

/// Encodes normalized `[0..1] × [0..1]` handwritten strokes as a crisp inline SVG data URI for
/// live rendering in the Digital Signatures drawing pad.
fn signature_strokes_svg_data_uri(strokes: &[Vec<PagePoint>], width: f32, height: f32) -> String {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width:.0} {height:.0}" width="{width:.0}" height="{height:.0}">"#
    );
    let _ = write!(
        svg,
        r##"<line x1="12" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#CBD5E1" stroke-width="1" stroke-dasharray="4 3"/>"##,
        height - 18.0,
        width - 12.0,
        height - 18.0
    );
    for stroke in strokes {
        if let Some((first, rest)) = stroke.split_first() {
            let mut path = format!("M {:.1} {:.1}", first.x * width, first.y * height);
            if rest.is_empty() {
                let _ = write!(
                    path,
                    " L {:.1} {:.1}",
                    first.x * width + 0.5,
                    first.y * height + 0.5
                );
            } else {
                for pt in rest {
                    let _ = write!(path, " L {:.1} {:.1}", pt.x * width, pt.y * height);
                }
            }
            let _ = write!(
                svg,
                r##"<path d="{path}" fill="none" stroke="#0F172A" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
        }
    }
    svg.push_str("</svg>");
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg.as_bytes())
    )
}

/// Renders open Forms and Signatures modals.
pub(crate) fn forms_sign_dialogs(
    state: FormsSignUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    when(
        move || state.any_dialog_open(),
        move || {
            view()
                .child(when(
                    move || state.forms_open.get(),
                    move || forms_dialog(state, panes, workspaces),
                ))
                .child(when(
                    move || state.signatures_open.get(),
                    move || signatures_dialog(state, panes, workspaces, live),
                ))
        },
    )
}

fn forms_dialog(state: FormsSignUiState, panes: Panes, workspaces: Workspaces) -> impl IntoElement {
    let close = move || state.forms_open.set(false);
    let ui = state;
    let state = state.ensure_initialized();

    let tabs = segmented()
        .child(segment_owned(
            t!("forms.tab.fill"),
            move || state.forms_tab.get() == FormsTab::Fill,
            move || state.forms_tab.set(FormsTab::Fill),
        ))
        .child(segment_owned(
            t!("forms.tab.exchange"),
            move || state.forms_tab.get() == FormsTab::ExchangeAndProfiles,
            move || state.forms_tab.set(FormsTab::ExchangeAndProfiles),
        ));

    let apply_live = move || {
        let Some(session) = state.form_session.with(|s| s.clone()) else {
            return;
        };
        match commit_form_to_live_pdf(panes.active(), session.form(), None) {
            Ok(()) => {
                state.forms_status.set(t!("forms.saved"));
            }
            Err(err) => {
                state.forms_status.set(err);
            }
        }
    };

    let save_pdf = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let Some(session) = state.form_session.with(|s| s.clone()) else {
            return;
        };
        let orig = std::fs::read(&resolved).unwrap_or_default();
        if let Ok(EditGuardDecision::WarnUser { reason, .. }) =
            evaluate_edit_guard(&orig, &DocumentEditKind::FormFill { field_name: None })
        {
            state.forms_status.set(reason);
            return;
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "filled".to_owned());
        let answer = file_dialog()
            .title(t!("forms.save_pdf"))
            .file_name(format!("{stem}-filled.pdf"))
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            match session.form().to_pdf_bytes(&orig) {
                Ok(out_bytes) => {
                    if let Err(err) = write_atomically(&dest, &out_bytes) {
                        state.forms_status.set(err.to_string());
                    } else {
                        state.forms_status.set(t!("forms.saved"));
                        workspaces.open_paths(vec![dest]);
                    }
                }
                Err(err) => state.forms_status.set(err.to_string()),
            }
        });
    };

    let body = card(
        view()
            .w(px(660.0))
            .max_h(px(600.0))
            .p_5()
            .gap_3()
            .child(tabs)
            .child(when(
                move || !state.forms_status.get().is_empty(),
                move || status_caption(move || state.forms_status.get()),
            ))
            .child(when(
                move || state.forms_tab.get() == FormsTab::Fill,
                move || forms_fill_body(ui, state, panes),
            ))
            .child(when(
                move || state.forms_tab.get() == FormsTab::ExchangeAndProfiles,
                move || forms_exchange_body(state),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(pill_button(t!("forms.flatten.button"), false, move || {
                        ui.flatten_forms(panes);
                    }))
                    .child(pill_button(t!("forms.save_pdf"), false, save_pdf))
                    .child(pill_button(t!("forms.apply_live"), true, apply_live))
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );

    list_dialog(t!("forms.title"), close, body)
}

fn forms_fill_body(ui: FormsSignUiState, state: FormsSignInner, panes: Panes) -> impl IntoElement {
    let apply_active = move || {
        let val_str = state.field_value_draft.get_untracked();
        let mut committed_form: Option<(AcroForm, String)> = None;
        state.form_session.with(|opt| {
            let Some(session) = opt else {
                return;
            };
            let Some(name) = session.active_field().map(str::to_owned) else {
                return;
            };
            if let Some(f) = session.form().field(&name).cloned() {
                let parsed = parse_value_for_field(&f.kind, &val_str);
                match session.set_field(&name, parsed) {
                    Ok(report) => {
                        state.forms_status.set(t!(
                            "forms.recalculated",
                            count = report.updated_fields.len()
                        ));
                        committed_form = Some((session.form().clone(), name));
                    }
                    Err(err) => state.forms_status.set(err.to_string()),
                }
            }
        });
        if let Some((form, fname)) = committed_form
            && let Err(err) = commit_form_to_live_pdf(panes.active(), &form, Some(fname))
        {
            state.forms_status.set(err);
        }
        state.form_rev.update(|r| *r = r.wrapping_add(1));
    };

    let apply_direct_value = move |name: String, val: FieldValue| {
        let mut committed_form: Option<AcroForm> = None;
        state.form_session.with(|opt| {
            let Some(session) = opt else {
                return;
            };
            match session.set_field(&name, val) {
                Ok(report) => {
                    state.forms_status.set(t!(
                        "forms.recalculated",
                        count = report.updated_fields.len()
                    ));
                    if let Some(f) = session.form().field(&name) {
                        state.field_value_draft.set(field_value_display(f));
                    }
                    committed_form = Some(session.form().clone());
                }
                Err(err) => state.forms_status.set(err.to_string()),
            }
        });
        if let Some(form) = committed_form
            && let Err(err) = commit_form_to_live_pdf(panes.active(), &form, Some(name))
        {
            state.forms_status.set(err);
        }
        state.form_rev.update(|r| *r = r.wrapping_add(1));
    };

    let step_tab = move |forward: bool| {
        state.form_session.with(|opt| {
            let Some(session) = opt else {
                return;
            };
            let next = if forward {
                session.next_tab_field().map(str::to_owned)
            } else {
                session.previous_tab_field().map(str::to_owned)
            };
            if let Some(name) = next
                && let Some(f) = session.form().field(&name)
            {
                state.field_value_draft.set(field_value_display(f));
            }
        });
        state.form_rev.update(|r| *r = r.wrapping_add(1));
    };

    let validate_all = move || {
        state.form_session.with(|opt| {
            let Some(session) = opt else {
                return;
            };
            let report = session.validate();
            let highlights = session.highlights();
            if report.is_valid() {
                state
                    .forms_status
                    .set(t!("forms.valid", highlights = highlights.len()));
            } else {
                state.forms_status.set(t!(
                    "forms.invalid",
                    errors = report.issues.len(),
                    highlights = highlights.len()
                ));
            }
        });
    };

    let reset_all = move || {
        let mut committed_form: Option<AcroForm> = None;
        state.form_session.with(|opt| {
            if let Some(session) = opt {
                let _ = session.reset_to_defaults();
                if let Some(active) = session.active_field()
                    && let Some(f) = session.form().field(active)
                {
                    state.field_value_draft.set(field_value_display(f));
                }
                committed_form = Some(session.form().clone());
            }
        });
        if let Some(form) = committed_form
            && let Err(err) = commit_form_to_live_pdf(panes.active(), &form, None)
        {
            state.forms_status.set(err);
        }
        state.form_rev.update(|r| *r = r.wrapping_add(1));
    };

    let active_editor = dynamic(move || {
        let _rev = state.form_rev.get();
        let active_field = state.form_session.with(|opt| {
            opt.as_ref()
                .and_then(|s| s.active_field().and_then(|n| s.form().field(n)).cloned())
        });
        let Some(f) = active_field else {
            return view().into_element();
        };

        let fname = f.name.clone();
        match f.kind.clone() {
            FieldKind::Signature {
                signed,
                signer_name,
            } => {
                let (page, rect) = f.widgets.first().map_or(
                    (
                        0usize,
                        PageRect {
                            x0: 40.0,
                            y0: 40.0,
                            x1: 240.0,
                            y1: 96.0,
                        },
                    ),
                    |w| (w.page, w.rect),
                );
                let badge_state = signed.then(|| {
                    state
                        .form_sig_badges
                        .with(|m| m.get(&fname).copied())
                        .unwrap_or(SigBadgeState::UnverifiedIdentity)
                });
                let border_hex = badge_state.map_or(SIGN_AMBER_BORDER, SigBadgeState::border_hex);
                let status_line = if let Some(bstate) = badge_state {
                    let who = signer_name.as_deref().unwrap_or("Signer");
                    let badge_txt = t!(bstate.label_key());
                    t!(
                        "forms.sig.signed_status_tooltip",
                        name = who,
                        status = badge_txt
                    )
                } else {
                    t!("forms.sig.unsigned_tooltip", field = fname.clone())
                };
                let btn_label = if signed {
                    t!("forms.sig.inspect_field")
                } else {
                    t!("forms.sig.sign_field")
                };
                let mut title_row = view().flex_row().flex_wrap().items_center().gap_2().child(
                    text(format!("✍ {fname}"))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                );
                if let Some(bstate) = badge_state {
                    title_row = title_row.child(
                        view()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(Hsla::from(rgb(bstate.badge_bg_hex())))
                            .child(
                                text(t!(bstate.label_key()))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Hsla::from(rgb(bstate.badge_fg_hex()))),
                            ),
                    );
                }
                view()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_2()
                    .border_color(Hsla::from(rgb(border_hex)))
                    .bg(move || theme().card)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view().flex_1().gap_1().child(title_row).child(
                            text(status_line)
                                .text_size(px(11.5))
                                .text_color(move || theme().muted_foreground),
                        ),
                    )
                    .child(pill_button(btn_label, true, move || {
                        ui.open_sign_field(panes.active(), fname.clone(), page, rect, signed);
                    }))
                    .into_element()
            }
            FieldKind::Checkbox { .. } => {
                let checked = matches!(f.value, FieldValue::Boolean(true));
                let fname_toggle = fname.clone();
                view()
                    .p_2()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        text(format!("{} ({})", fname, if checked { "☑" } else { "☐" }))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(pill_button(
                        if checked {
                            t!("forms.checkbox.checked")
                        } else {
                            t!("forms.checkbox.unchecked")
                        },
                        checked,
                        move || {
                            apply_direct_value(fname_toggle.clone(), FieldValue::Boolean(!checked))
                        },
                    ))
                    .into_element()
            }
            FieldKind::RadioGroup { options } => {
                let selected = match &f.value {
                    FieldValue::Text(s) => Some(s.clone()),
                    _ => None,
                };
                let mut row = view().flex_row().flex_wrap().items_center().gap_2().child(
                    text(format!("{fname}:"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                );
                for opt in options {
                    let on = opt.on_state.clone();
                    let caption = opt.caption.unwrap_or_else(|| on.clone());
                    let is_sel = selected.as_deref() == Some(on.as_str());
                    let fname_pick = fname.clone();
                    row = row.child(pill_button(caption, is_sel, move || {
                        apply_direct_value(fname_pick.clone(), FieldValue::Text(on.clone()));
                    }));
                }
                row.into_element()
            }
            FieldKind::Choice {
                options,
                editable,
                multi_select,
                ..
            } => {
                let current_items: Vec<String> = match &f.value {
                    FieldValue::Choice(v) => v.clone(),
                    FieldValue::Text(s) if !s.is_empty() => vec![s.clone()],
                    _ => Vec::new(),
                };
                let mut container = view().gap_2();
                let mut chips = view().flex_row().flex_wrap().items_center().gap_1().child(
                    text(format!("{fname}:"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                );
                for opt in options {
                    let exp = opt.export_value.clone();
                    let disp = opt.display_label.clone();
                    let is_sel = current_items
                        .iter()
                        .any(|s| s == &opt.export_value || s == &opt.display_label);
                    let cur = current_items.clone();
                    let fname_pick = fname.clone();
                    chips = chips.child(pill_button(disp, is_sel, move || {
                        let next = if multi_select {
                            let mut v = cur.clone();
                            if let Some(pos) = v.iter().position(|s| s == &exp) {
                                v.remove(pos);
                            } else {
                                v.push(exp.clone());
                            }
                            v
                        } else {
                            vec![exp.clone()]
                        };
                        let val = if next.is_empty() {
                            FieldValue::None
                        } else {
                            FieldValue::Choice(next)
                        };
                        apply_direct_value(fname_pick.clone(), val);
                    }));
                }
                container = container.child(chips);
                if editable {
                    container = container.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                field(
                                    input()
                                        .value(move || state.field_value_draft.get())
                                        .on_change(move |v: &str| {
                                            state.field_value_draft.set(v.to_owned())
                                        })
                                        .on_submit(move |_: &str| apply_active())
                                        .placeholder(t!("forms.value_placeholder"))
                                        .label(t!("forms.value_label")),
                                )
                                .flex_1(),
                            )
                            .child(pill_button(t!("forms.apply_field"), true, apply_active)),
                    );
                }
                container.into_element()
            }
            _ => view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    field(
                        input()
                            .value(move || state.field_value_draft.get())
                            .on_change(move |v: &str| state.field_value_draft.set(v.to_owned()))
                            .on_submit(move |_: &str| apply_active())
                            .placeholder(t!("forms.value_placeholder"))
                            .label(t!("forms.value_label")),
                    )
                    .flex_1(),
                )
                .child(pill_button(t!("forms.apply_field"), true, apply_active))
                .into_element(),
        }
    });

    view()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(pill_button(t!("forms.prev_field"), false, move || {
                    step_tab(false)
                }))
                .child(pill_button(t!("forms.next_field"), false, move || {
                    step_tab(true)
                }))
                .child(pill_button(t!("forms.validate"), false, validate_all))
                .child(pill_button(t!("forms.reset"), false, reset_all)),
        )
        .child(active_editor)
        .child(
            crate::scroll_bar::popup_scroll(dynamic(move || {
                let _rev = state.form_rev.get();
                let Some(session) = state.form_session.with(|s| s.clone()) else {
                    return status_caption(move || t!("forms.none")).into_element();
                };
                let active = session.active_field().map(str::to_owned);
                let mut list = view().gap_1();
                for f in session.form().tab_ordered_fields() {
                    let fname = f.name.clone();
                    let is_active = active.as_deref() == Some(fname.as_str());
                    let val_for_pick = field_value_display(f);
                    let label = field_list_label(f);
                    list = list.child(pill_button(label, is_active, move || {
                        state.form_session.with(|opt| {
                            if let Some(s) = opt {
                                s.focus_field(&fname);
                            }
                        });
                        state.field_value_draft.set(val_for_pick.clone());
                        state.form_rev.update(|r| *r = r.wrapping_add(1));
                    }));
                }
                list.into_element()
            }))
            .max_h(px(230.0)),
        )
}

#[derive(Clone, Copy)]
enum ExchangeFmt {
    Json,
    Csv,
    Fdf,
    Xfdf,
}

fn forms_exchange_body(state: FormsSignInner) -> impl IntoElement {
    let do_export = move |fmt: ExchangeFmt| {
        let Some(session) = state.form_session.with(|s| s.clone()) else {
            return;
        };
        let (ext, title, res): (&str, String, Result<Vec<u8>, String>) = match fmt {
            ExchangeFmt::Json => (
                "json",
                t!("forms.export.json"),
                export_json(session.form(), ExportScope::ExportableOnly)
                    .map(String::into_bytes)
                    .map_err(|e| e.to_string()),
            ),
            ExchangeFmt::Csv => (
                "csv",
                t!("forms.export.csv"),
                export_csv(session.form(), ExportScope::ExportableOnly)
                    .map(String::into_bytes)
                    .map_err(|e| e.to_string()),
            ),
            ExchangeFmt::Fdf => (
                "fdf",
                t!("forms.export.fdf"),
                Ok(export_fdf(
                    session.form(),
                    None,
                    ExportScope::ExportableOnly,
                )),
            ),
            ExchangeFmt::Xfdf => (
                "xfdf",
                t!("forms.export.xfdf"),
                Ok(export_xfdf(session.form(), None, ExportScope::ExportableOnly).into_bytes()),
            ),
        };
        let data = match res {
            Ok(s) => s,
            Err(err) => {
                state.forms_status.set(err);
                return;
            }
        };
        let answer = file_dialog()
            .title(title)
            .file_name(format!("form-data.{ext}"))
            .filter(FileFilter::new(ext.to_uppercase(), [ext]))
            .save_file();
        spawn(async move {
            if let Ok(Some(path)) = answer.await {
                let _ = write_atomically(&path, &data);
                state.forms_status.set(t!("forms.exported"));
            }
        });
    };

    let do_import = move || {
        let answer = file_dialog()
            .title(t!("forms.import"))
            .filter(FileFilter::new(
                t!("forms.import_filter"),
                ["json", "csv", "fdf", "xfdf"],
            ))
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                return;
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            state.form_session.with(|opt| {
                let Some(session) = opt else {
                    return;
                };
                let res = match ext.as_str() {
                    "csv" => import_csv(session.form_mut(), &text),
                    "fdf" => import_fdf(session.form_mut(), text.as_bytes()),
                    "xfdf" => import_xfdf(session.form_mut(), &text),
                    _ => import_json(session.form_mut(), &text),
                };
                match res {
                    Ok(summary) => state
                        .forms_status
                        .set(t!("forms.imported", updated = summary.updated)),
                    Err(err) => state.forms_status.set(err.to_string()),
                }
            });
            state.form_rev.update(|r| *r = r.wrapping_add(1));
        });
    };

    let save_profile = move || {
        let name = state.profile_name_draft.get_untracked();
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let Some(session) = state.form_session.with(|s| s.clone()) else {
            return;
        };
        let profile = FormProfile::from_form(
            trimmed.to_ascii_lowercase().replace(' ', "-"),
            trimmed,
            session.form(),
            now_secs(),
        );
        let db = profiles_db_path();
        if let Some(parent) = db.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(conn) = ecclesia_store::rusqlite::Connection::open(&db) {
            let mut store = ProfileStore::load_from_sqlite(&conn).unwrap_or_default();
            store.save(profile);
            if let Err(err) = store.save_to_sqlite(&conn) {
                state.forms_status.set(err.to_string());
            } else {
                let list: Vec<FormProfile> = store.list().into_iter().cloned().collect();
                state.saved_profiles.with(|slot| *slot = list);
                state.forms_status.set(t!("forms.profile.saved"));
                state.form_rev.update(|r| *r = r.wrapping_add(1));
            }
        }
    };

    view()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(pill_button(t!("forms.export.json"), false, move || {
                    do_export(ExchangeFmt::Json)
                }))
                .child(pill_button(t!("forms.export.csv"), false, move || {
                    do_export(ExchangeFmt::Csv)
                }))
                .child(pill_button(t!("forms.export.fdf"), false, move || {
                    do_export(ExchangeFmt::Fdf)
                }))
                .child(pill_button(t!("forms.export.xfdf"), false, move || {
                    do_export(ExchangeFmt::Xfdf)
                }))
                .child(pill_button(t!("forms.import"), true, do_import)),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(labeled_field(
                    move || state.profile_name_draft.get(),
                    move |v| state.profile_name_draft.set(v),
                    t!("forms.profile.placeholder"),
                    t!("forms.profile.label"),
                ))
                .child(pill_button(t!("forms.profile.save"), false, save_profile)),
        )
        .child(
            crate::scroll_bar::popup_scroll(dynamic(move || {
                let _rev = state.form_rev.get();
                let profiles = state.saved_profiles.with(|v| v.clone());
                if profiles.is_empty() {
                    return status_caption(move || t!("forms.profile.empty")).into_element();
                }
                let mut list = view().gap_1();
                for prof in profiles {
                    let p_clone = prof.clone();
                    list = list.child(pill_button(
                        t!(
                            "forms.profile.apply",
                            name = prof.name,
                            count = prof.values.len()
                        ),
                        false,
                        move || {
                            state.form_session.with(|opt| {
                                if let Some(session) = opt {
                                    match apply_profile(
                                        &p_clone,
                                        session.form_mut(),
                                        ProfileMatchMode::NormalizedName,
                                    ) {
                                        Ok(rep) => state.forms_status.set(t!(
                                            "forms.imported",
                                            updated = rep.matched_fields.len()
                                        )),
                                        Err(err) => state.forms_status.set(err.to_string()),
                                    }
                                }
                            });
                            state.form_rev.update(|r| *r = r.wrapping_add(1));
                        },
                    ));
                }
                list.into_element()
            }))
            .max_h(px(170.0)),
        )
}

struct SignExecutionParams {
    bytes: Vec<u8>,
    signer: String,
    organization: String,
    country: String,
    reason: String,
    location: String,
    visible: bool,
    page: usize,
    placement: SignPlacementPreset,
    pades_level: PadesLevel,
    style: SignatureStyle,
    strokes: Vec<Vec<PagePoint>>,
    target: Option<SignTarget>,
    tsa_consent: OnlineTimestampConsent,
    tsa_url: String,
}

fn build_self_signed_dn(signer_name: &str, organization: &str, country: &str) -> DistinguishedName {
    let org_trimmed = organization.trim();
    let country_trimmed = country.trim();
    DistinguishedName {
        common_name: signer_name.trim().to_owned(),
        organization: (!org_trimmed.is_empty()).then(|| org_trimmed.to_owned()),
        country: (!country_trimmed.is_empty()).then(|| country_trimmed.to_owned()),
    }
}

fn generate_random_seed() -> Result<[u8; 32], String> {
    let mut seed = [0u8; 32];
    for _ in 0..4 {
        ecclesia_platform::secret_store::fill_random(&mut seed)?;
        if seed != [0u8; 32] && seed != LEGACY_INSECURE_SEED {
            return Ok(seed);
        }
    }
    Err("OS CSPRNG returned an unusable signing key seed".to_owned())
}

fn generate_cert_serial() -> Result<u64, String> {
    let mut raw = [0u8; 8];
    ecclesia_platform::secret_store::fill_random(&mut raw)?;
    // Mask off bit 63 for a strictly positive 63-bit ASN.1 INTEGER serial.
    Ok((u64::from_be_bytes(raw) & 0x7FFF_FFFF_FFFF_FFFF).max(1))
}

fn remove_legacy_key_file(legacy_path: &Path) -> Result<(), String> {
    match std::fs::remove_file(legacy_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "Could not delete legacy plaintext signing key: {err}"
        )),
    }
}

fn write_protected_seed(dpapi_path: &Path, seed: &[u8; 32]) -> Result<(), String> {
    let protected =
        ecclesia_platform::secret_store::protect_secret(seed, SIGNING_KEY_DPAPI_ENTROPY)?;
    write_atomically(dpapi_path, protected)
        .map_err(|err| format!("Could not save OS-protected signing key: {err}"))
}

fn load_protected_seed(dpapi_path: &Path) -> Result<[u8; 32], String> {
    let blob = std::fs::read(dpapi_path)
        .map_err(|err| format!("Could not read OS-protected signing key: {err}"))?;
    let plain =
        ecclesia_platform::secret_store::unprotect_secret(&blob, SIGNING_KEY_DPAPI_ENTROPY)?;
    if plain.len() != 32 {
        return Err("OS-protected signing key has unexpected length".to_owned());
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&plain);
    Ok(seed)
}

fn load_or_create_signing_key_in(dir: &Path) -> Result<LoadedSigningKey, String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Could not create signing key directory: {err}"))?;
    let dpapi_path = dir.join(PROTECTED_KEY_FILE);
    let legacy_path = dir.join(LEGACY_KEY_FILE);

    if legacy_path.exists() {
        let legacy_bytes = std::fs::read(&legacy_path)
            .map_err(|err| format!("Could not read legacy signing key: {err}"))?;
        if legacy_bytes.as_slice() == LEGACY_INSECURE_SEED {
            let fresh_seed = generate_random_seed()?;
            write_protected_seed(&dpapi_path, &fresh_seed)?;
            remove_legacy_key_file(&legacy_path)?;
            return Ok(LoadedSigningKey {
                seed: fresh_seed,
                notice: SigningKeyNotice::ReplacedInsecureLegacyKey,
            });
        }
        if legacy_bytes.len() == 32 {
            if dpapi_path.exists() {
                let existing = load_protected_seed(&dpapi_path)?;
                remove_legacy_key_file(&legacy_path)?;
                if existing == LEGACY_INSECURE_SEED {
                    let fresh_seed = generate_random_seed()?;
                    write_protected_seed(&dpapi_path, &fresh_seed)?;
                    return Ok(LoadedSigningKey {
                        seed: fresh_seed,
                        notice: SigningKeyNotice::ReplacedInsecureLegacyKey,
                    });
                }
                return Ok(LoadedSigningKey {
                    seed: existing,
                    notice: SigningKeyNotice::None,
                });
            }
            let mut migrated = [0u8; 32];
            migrated.copy_from_slice(&legacy_bytes);
            write_protected_seed(&dpapi_path, &migrated)?;
            remove_legacy_key_file(&legacy_path)?;
            return Ok(LoadedSigningKey {
                seed: migrated,
                notice: SigningKeyNotice::None,
            });
        }
        // Corrupt plaintext key file: remove it before falling through.
        remove_legacy_key_file(&legacy_path)?;
    }

    if dpapi_path.exists() {
        let existing = load_protected_seed(&dpapi_path)?;
        if existing == LEGACY_INSECURE_SEED {
            let fresh_seed = generate_random_seed()?;
            write_protected_seed(&dpapi_path, &fresh_seed)?;
            return Ok(LoadedSigningKey {
                seed: fresh_seed,
                notice: SigningKeyNotice::ReplacedInsecureLegacyKey,
            });
        }
        return Ok(LoadedSigningKey {
            seed: existing,
            notice: SigningKeyNotice::None,
        });
    }

    let fresh_seed = generate_random_seed()?;
    write_protected_seed(&dpapi_path, &fresh_seed)?;
    Ok(LoadedSigningKey {
        seed: fresh_seed,
        notice: SigningKeyNotice::None,
    })
}

fn resolve_free_stamp_placement(
    pdf_bytes: &[u8],
    requested_page: usize,
    placement: SignPlacementPreset,
) -> (usize, PageRect) {
    if let Ok(doc) = Document::from_bytes(pdf_bytes, "application/pdf") {
        let count = doc.page_count().unwrap_or(1).max(1);
        let page = requested_page.min(count.saturating_sub(1));
        if let Ok(box_rect) = doc
            .page_box(page, PageBox::Crop)
            .or_else(|_| doc.page_box(page, PageBox::Media))
        {
            return (
                page,
                placement.rect_for_page_size(box_rect.width(), box_rect.height()),
            );
        }
        return (page, placement.rect_for_page_size(612.0, 792.0));
    }
    (requested_page, placement.rect_for_page_size(612.0, 792.0))
}

fn execute_signing_bytes(params: SignExecutionParams) -> Result<SignExecutionResult, String> {
    let dir = signing_dir();
    execute_signing_bytes_in(params, &dir)
}

fn execute_signing_bytes_in(
    params: SignExecutionParams,
    key_dir: &Path,
) -> Result<SignExecutionResult, String> {
    let signer_name = params.signer.trim().to_owned();
    if signer_name.is_empty() {
        return Err("Signer name is required before signing.".to_owned());
    }

    let timestamp = match params.pades_level {
        PadesLevel::None | PadesLevel::B => TimestampConfig::None,
        PadesLevel::T => {
            let url = params.tsa_url.trim();
            if url.is_empty() {
                return Err(
                    "PAdES B-T requires a configured remote TSA URL in Settings > Advanced > AI & Pro."
                        .to_owned(),
                );
            }
            if params.tsa_consent != OnlineTimestampConsent::Allowed {
                return Err(
                    "PAdES B-T requires enabling remote TSA consent in Settings > Advanced > AI & Pro."
                        .to_owned(),
                );
            }
            TimestampConfig::Remote {
                url: url.to_owned(),
                consent: params.tsa_consent,
            }
        }
        PadesLevel::LT | PadesLevel::LTA => {
            return Err(
                "PAdES B-LT and B-LTA require a configured OCSP/CRL revocation source.".to_owned(),
            );
        }
    };

    let loaded_key = load_or_create_signing_key_in(key_dir)?;
    let key = SigningKey::from_bytes(&loaded_key.seed);
    let serial = generate_cert_serial()?;
    let now = now_secs();
    let subject_dn = build_self_signed_dn(&signer_name, &params.organization, &params.country);
    let cert = X509Certificate::issue_ed25519(
        &subject_dn,
        &key.verifying_key(),
        None,
        &key,
        CertValidity {
            not_before: now.saturating_sub(60),
            not_after: now.saturating_add(365 * 24 * 3600),
        },
        CertRole::EndEntity,
        serial,
    )
    .map_err(|e| e.to_string())?;

    let reason_trimmed = params.reason.trim().to_owned();
    let location_trimmed = params.location.trim().to_owned();

    let (field_name, page, rect) = match &params.target {
        Some(t) => (t.field_name.clone(), t.page, t.rect),
        None => {
            let (resolved_page, resolved_rect) = if params.visible {
                resolve_free_stamp_placement(&params.bytes, params.page, params.placement)
            } else {
                (0, PageRect::default())
            };
            (format!("Sig_{now}"), resolved_page, resolved_rect)
        }
    };

    let appearance = if params.visible {
        let content = match params.style {
            SignatureStyle::Handwritten if !params.strokes.is_empty() => {
                VisibleSignatureContent::Handwritten {
                    strokes: params.strokes,
                    stroke_width: 2.2,
                }
            }
            _ => VisibleSignatureContent::Typed {
                text: signer_name.clone(),
                font_name: "Helv".to_owned(),
            },
        };
        let caption_text = if reason_trimmed.is_empty() {
            Some(format!("Signed by {signer_name}"))
        } else {
            Some(format!("{signer_name} | {reason_trimmed}"))
        };
        SignatureAppearance::Visible(VisibleAppearance {
            page,
            rect,
            content,
            caption: caption_text,
        })
    } else {
        SignatureAppearance::Invisible
    };

    let wf = SigningWorkflow {
        signer_cert: &cert,
        chain_certs: &[],
        signing_key: &key,
        field_name,
        reason: (!reason_trimmed.is_empty()).then_some(reason_trimmed),
        location: (!location_trimmed.is_empty()).then_some(location_trimmed),
        signing_time: now,
        appearance,
        certification: Some(DocMdpPermission::FormFillAndSign),
        timestamp,
        ltv_revocation: None,
    };
    let signed_bytes = wf.execute(&params.bytes).map_err(|e| e.to_string())?;
    Ok(SignExecutionResult {
        bytes: signed_bytes,
        notice: loaded_key.notice,
    })
}

fn collect_sign_params(state: FormsSignInner, live: Live, bytes: Vec<u8>) -> SignExecutionParams {
    let tsa_consent = if live.read(|s| {
        crate::updater::internet_allowed_for_feature(s)
            && s.flag(TSA_REMOTE_CONSENT).unwrap_or(false)
    }) {
        OnlineTimestampConsent::Allowed
    } else {
        OnlineTimestampConsent::Denied
    };
    let tsa_url = live.read(|s| s.text(TSA_REMOTE_URL).unwrap_or_default().to_owned());
    SignExecutionParams {
        bytes,
        signer: state.signer_name.get_untracked(),
        organization: state.signer_organization.get_untracked(),
        country: state.signer_country.get_untracked(),
        reason: state.sign_reason.get_untracked(),
        location: state.sign_location.get_untracked(),
        visible: state.sign_visible.get_untracked(),
        page: state.sign_page.get_untracked(),
        placement: state.sign_placement.get_untracked(),
        pades_level: state.pades_level.get_untracked(),
        style: state.sign_style.get_untracked(),
        strokes: state.drawn_strokes.with(|v| v.clone()),
        target: state.sign_target.get_untracked(),
        tsa_consent,
        tsa_url,
    }
}

fn sign_action_button(
    label: String,
    tone: SignButtonTone,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let a11y = label.clone();
    button()
        .accessibility_label(a11y)
        .disabled(disabled)
        .on_press(on_press)
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || match tone {
            SignButtonTone::Primary => theme().primary,
            SignButtonTone::Secondary => theme().secondary,
        })
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .disabled_style(|s| s.opacity(0.45))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || match tone {
                    SignButtonTone::Primary => theme().primary_foreground,
                    SignButtonTone::Secondary => theme().secondary_foreground,
                }),
        )
}

fn disabled_pades_segment(label: String, tooltip_text: String) -> impl IntoElement {
    view()
        .tooltip(crate::toolbar_icons::placed_tooltip(
            tooltip_text,
            Placement::Top,
        ))
        .child(
            toggle()
                .pressed(false)
                .disabled(true)
                .accessibility_label(label.clone())
                .h(px(28.0))
                .px_3()
                .rounded(px(6.0))
                .items_center()
                .justify_center()
                .disabled_style(|s| s.opacity(0.45))
                .child(
                    text(label)
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
}

fn signatures_dialog(
    state: FormsSignUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    let close = move || state.signatures_open.set(false);
    let ui = state;
    let state = state.ensure_initialized();

    let sign_in_place = move || {
        if state.signer_name.get_untracked().trim().is_empty() {
            state.sig_status.set(t!("sign.signer_required"));
            return;
        }
        let pane = panes.active();
        let Some(path) = pane.tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        if let Some(doc) = pane.editing.document()
            && doc.has_unsaved_changes()
        {
            let _ = doc.save();
        }
        let Ok(bytes) = std::fs::read(&resolved) else {
            state
                .sig_status
                .set("Could not read active PDF file".to_owned());
            return;
        };
        let params = collect_sign_params(state, live, bytes);
        spawn(async move {
            let res = blocking(move || execute_signing_bytes(params)).await;
            match res {
                Ok(Ok(outcome)) => {
                    match apply_updated_pdf_bytes_live(pane, &resolved, &outcome.bytes) {
                        Ok(()) => {
                            refresh_signatures_state(state, &resolved);
                            state.sign_target.set(None);
                            if outcome.notice == SigningKeyNotice::ReplacedInsecureLegacyKey {
                                let warn_msg = t!("sign.legacy_key_replaced");
                                state.sig_status.set(warn_msg.clone());
                                show_message(t!("sign.title"), warn_msg);
                            } else {
                                state
                                    .sig_status
                                    .set(t!("sign.signed_ok", path = resolved.to_string_lossy()));
                            }
                            ui.signatures_open.set(false);
                        }
                        Err(err) => state.sig_status.set(err),
                    }
                }
                Ok(Err(err)) => state.sig_status.set(err),
                Err(err) => state.sig_status.set(err.to_string()),
            }
        });
    };

    let sign_save_copy = move || {
        if state.signer_name.get_untracked().trim().is_empty() {
            state.sig_status.set(t!("sign.signer_required"));
            return;
        }
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let resolved = crate::expdf::resolve_open_path(&path);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "signed".to_owned());
        let answer = file_dialog()
            .title(t!("sign.save_title"))
            .file_name(format!("{stem}-signed.pdf"))
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let Ok(bytes) = std::fs::read(&resolved) else {
                state
                    .sig_status
                    .set("Could not read active PDF file".to_owned());
                return;
            };
            let params = collect_sign_params(state, live, bytes);
            let res = blocking(move || {
                let outcome = execute_signing_bytes(params)?;
                write_atomically(&dest, outcome.bytes).map_err(|e| e.to_string())?;
                Ok::<_, String>((dest, outcome.notice))
            })
            .await;
            match res {
                Ok(Ok((dest, notice))) => {
                    if notice == SigningKeyNotice::ReplacedInsecureLegacyKey {
                        let warn_msg = t!("sign.legacy_key_replaced");
                        state.sig_status.set(warn_msg.clone());
                        show_message(t!("sign.title"), warn_msg);
                    } else {
                        state
                            .sig_status
                            .set(t!("sign.signed_ok", path = dest.to_string_lossy()));
                    }
                    workspaces.open_paths(vec![dest]);
                }
                Ok(Err(err)) => state.sig_status.set(err),
                Err(err) => state.sig_status.set(err.to_string()),
            }
        });
    };

    let target_selector = dynamic(move || {
        let _rev = state.sig_rev.get();
        let active_target = state.sign_target.get();
        let available = state.available_sig_fields.with(|v| v.clone());
        let badges = state.form_sig_badges.with(|m| m.clone());
        if active_target.is_none() && available.is_empty() {
            return view().into_element();
        }
        let mut section = view()
            .p_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(Hsla::from(rgb(SIGN_AMBER_BORDER)))
            .bg(move || theme().card)
            .gap_2();

        if let Some(target) = active_target.clone() {
            section = section.child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        text(t!(
                            "sign.target_field",
                            field = target.field_name.clone(),
                            page = target.page + 1
                        ))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                    )
                    .child(pill_button(t!("sign.clear_target"), false, move || {
                        state.sign_target.set(None);
                    })),
            );
        }

        if !available.is_empty() {
            let mut chips = view().flex_row().flex_wrap().items_center().gap_1();
            for item in available {
                let is_selected = active_target
                    .as_ref()
                    .is_some_and(|t| t.field_name == item.field_name);
                let label = if item.already_signed {
                    let prefix = match badges
                        .get(&item.field_name)
                        .copied()
                        .unwrap_or(SigBadgeState::UnverifiedIdentity)
                    {
                        SigBadgeState::Trusted => "✓",
                        SigBadgeState::UnverifiedIdentity => "!",
                        SigBadgeState::ModifiedAfterSigning => "⚠",
                    };
                    format!("{prefix} {} (p.{})", item.field_name, item.page + 1)
                } else {
                    format!("✍ {} (p.{})", item.field_name, item.page + 1)
                };
                let pick = item.clone();
                chips = chips.child(pill_button(label, is_selected, move || {
                    state.sign_target.set(Some(pick.clone()));
                    state.sign_visible.set(true);
                }));
            }
            section = section.child(chips);
        }

        section.into_element()
    });

    let visual_signature_section = when(
        move || state.sign_visible.get(),
        move || {
            let placement_row = when(
                move || state.sign_target.with(Option::is_none),
                move || {
                    let step_page = move |delta: isize| {
                        let max_idx = state.sign_page_count.get_untracked().saturating_sub(1);
                        state.sign_page.update(|p| {
                            *p = p.saturating_add_signed(delta).min(max_idx);
                        });
                    };
                    let page_controls = view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            text(t!("sign.placement.page_label"))
                                .text_size(px(12.0))
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("sign.placement.prev_page"))
                                .disabled(move || state.sign_page.get() == 0)
                                .on_press(move || step_page(-1))
                                .w(px(24.0))
                                .h(px(26.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().secondary)
                                .items_center()
                                .justify_center()
                                .disabled_style(|s| s.opacity(0.4))
                                .child(
                                    text("−")
                                        .text_size(px(12.0))
                                        .text_color(move || theme().secondary_foreground),
                                ),
                        )
                        .child(
                            text(move || {
                                format!(
                                    "{} / {}",
                                    state.sign_page.get() + 1,
                                    state.sign_page_count.get().max(1)
                                )
                            })
                            .px_2()
                            .text_size(px(12.0))
                            .tabular_nums()
                            .text_color(move || theme().foreground),
                        )
                        .child(
                            button()
                                .accessibility_label(t!("sign.placement.next_page"))
                                .disabled(move || {
                                    state.sign_page.get() + 1 >= state.sign_page_count.get().max(1)
                                })
                                .on_press(move || step_page(1))
                                .w(px(24.0))
                                .h(px(26.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().secondary)
                                .items_center()
                                .justify_center()
                                .disabled_style(|s| s.opacity(0.4))
                                .child(
                                    text("+")
                                        .text_size(px(12.0))
                                        .text_color(move || theme().secondary_foreground),
                                ),
                        );
                    let corner_bar =
                        SignPlacementPreset::ALL
                            .into_iter()
                            .fold(segmented(), |bar, preset| {
                                bar.child(segment_owned(
                                    t!(preset.label_key()),
                                    move || state.sign_placement.get() == preset,
                                    move || state.sign_placement.set(preset),
                                ))
                            });
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(page_controls)
                        .child(corner_bar)
                },
            );

            let style_tabs = segmented()
                .child(segment_owned(
                    t!("sign.style.typed"),
                    move || state.sign_style.get() == SignatureStyle::Typed,
                    move || state.sign_style.set(SignatureStyle::Typed),
                ))
                .child(segment_owned(
                    t!("sign.style.draw"),
                    move || state.sign_style.get() == SignatureStyle::Handwritten,
                    move || state.sign_style.set(SignatureStyle::Handwritten),
                ));

            let typed_preview = when(
                move || state.sign_style.get() == SignatureStyle::Typed,
                move || {
                    view()
                        .w(px(SIGN_PAD_W))
                        .h(px(64.0))
                        .px_3()
                        .py_2()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(Hsla::from(rgb(0xFF_FFFF)))
                        .justify_center()
                        .gap_1()
                        .child(
                            text(move || {
                                let name = state.signer_name.get();
                                if name.trim().is_empty() {
                                    t!("sign.signer_placeholder")
                                } else {
                                    name
                                }
                            })
                            .text_size(px(18.0))
                            .italic()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                if state.signer_name.get().trim().is_empty() {
                                    Hsla::from(rgb(SIGN_PAPER_MUTED))
                                } else {
                                    Hsla::from(rgb(SIGN_PAPER_INK))
                                }
                            }),
                        )
                        .child(
                            text(move || {
                                let r = state.sign_reason.get();
                                if r.trim().is_empty() {
                                    t!("sign.preview_caption")
                                } else {
                                    r
                                }
                            })
                            .text_size(px(11.0))
                            .text_color(Hsla::from(rgb(SIGN_PAPER_MUTED))),
                        )
                },
            );

            let draw_pad = when(
                move || state.sign_style.get() == SignatureStyle::Handwritten,
                move || {
                    let add_point = move |x: f32, y: f32, start_new: bool| {
                        let nx = (x / SIGN_PAD_W).clamp(0.0, 1.0);
                        let ny = (y / SIGN_PAD_H).clamp(0.0, 1.0);
                        let pt = PagePoint { x: nx, y: ny };
                        state.drawn_strokes.with(|strokes| {
                            if start_new || strokes.is_empty() {
                                strokes.push(vec![pt]);
                            } else if let Some(last) = strokes.last_mut() {
                                let far_enough = last.last().is_none_or(|prev| {
                                    (prev.x - pt.x).hypot(prev.y - pt.y) > 0.008
                                });
                                if far_enough {
                                    last.push(pt);
                                }
                            }
                        });
                        state.draw_rev.update(|r| *r = r.wrapping_add(1));
                    };

                    view()
                        .gap_1()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    text(t!("sign.draw_hint"))
                                        .text_size(px(11.5))
                                        .text_color(move || theme().muted_foreground),
                                )
                                .child(pill_button(t!("sign.clear_drawing"), false, move || {
                                    state.drawn_strokes.with(Vec::clear);
                                    state.draw_rev.update(|r| *r = r.wrapping_add(1));
                                })),
                        )
                        .child(
                            view()
                                .w(px(SIGN_PAD_W))
                                .h(px(SIGN_PAD_H))
                                .rounded(px(8.0))
                                .border_2()
                                .border_color(move || theme().ring)
                                .bg(Hsla::from(rgb(0xFF_FFFF)))
                                .overflow_hidden()
                                .cursor(Cursor::Crosshair)
                                .on_press_down(move |ev: &PressEvent| {
                                    state.drawing_active.set(true);
                                    add_point(ev.position.x.0, ev.position.y.0, true);
                                })
                                .on_mouse_move(move |ev: &MouseEvent| {
                                    if !untracked(|| state.drawing_active.get()) {
                                        return;
                                    }
                                    if ev.pressed_button.is_none() {
                                        state.drawing_active.set(false);
                                        return;
                                    }
                                    add_point(ev.position.x.0, ev.position.y.0, false);
                                })
                                .on_mouse_up(move |_: &MouseEvent| {
                                    state.drawing_active.set(false);
                                })
                                .on_press_up(move |_: &PressEvent| {
                                    state.drawing_active.set(false);
                                })
                                .child(
                                    view()
                                        .w(px(SIGN_PAD_W))
                                        .h(px(SIGN_PAD_H))
                                        .pointer_events(PointerEvents::None)
                                        .child(
                                            image(move || {
                                                let _rev = state.draw_rev.get();
                                                state.drawn_strokes.with(|strokes| {
                                                    signature_strokes_svg_data_uri(
                                                        strokes, SIGN_PAD_W, SIGN_PAD_H,
                                                    )
                                                })
                                            })
                                            .w(px(SIGN_PAD_W))
                                            .h(px(SIGN_PAD_H)),
                                        ),
                                ),
                        )
                },
            );

            view()
                .gap_2()
                .child(placement_row)
                .child(style_tabs)
                .child(typed_preview)
                .child(draw_pad)
        },
    );

    let visible_stamp_switch = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            switch()
                .checked(move || state.sign_visible.get())
                .accessibility_label(t!("sign.visible_stamp"))
                .on_change(move |checked: &bool| state.sign_visible.set(*checked))
                .track_class(SWITCH_TRACK)
                .thumb_class(SWITCH_THUMB),
        )
        .child(
            text(t!("sign.visible_stamp"))
                .text_size(px(12.5))
                .text_color(move || theme().foreground),
        );

    let scrollable_content = crate::scroll_bar::popup_scroll(
        view()
            .gap_3()
            .child(when(
                move || !state.sig_status.get().is_empty(),
                move || status_caption(move || state.sig_status.get()),
            ))
            .child(target_selector)
            .child(
                crate::scroll_bar::popup_scroll(dynamic(move || {
                    let _rev = state.sig_rev.get();
                    let Some(panel) = state.sig_panel.with(|p| p.clone()) else {
                        return status_caption(move || t!("sign.empty")).into_element();
                    };
                    if panel.signatures.is_empty() {
                        return status_caption(move || t!("sign.empty")).into_element();
                    }
                    let signed_again_flags = state.sig_signed_again_later.with(|v| v.clone());
                    let mut list = view().gap_2();
                    for (idx, sig) in panel.signatures.into_iter().enumerate() {
                        let badge_state = SigBadgeState::from_summary(&sig);
                        let signed_again_later =
                            signed_again_flags.get(idx).copied().unwrap_or(false);
                        let signer_and_level = format!(
                            "{}: {} ({:?})",
                            sig.field_name, sig.signer_name, panel.pades.achieved_level
                        );
                        let issuer_caption = if sig.trust_status == TrustStatus::UnknownIssuer
                            && sig.issuer_name == sig.signer_name
                            && !sig.issuer_name.is_empty()
                        {
                            t!("sign.issuer_self_signed", issuer = sig.issuer_name)
                        } else {
                            sig.issuer_name
                        };
                        let mut header_row = view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(
                                text(signer_and_level)
                                    .text_size(px(12.0))
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                view()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(Hsla::from(rgb(badge_state.badge_bg_hex())))
                                    .child(
                                        text(t!(badge_state.label_key()))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Hsla::from(
                                                rgb(badge_state.badge_fg_hex()),
                                            )),
                                    ),
                            );
                        if signed_again_later {
                            header_row = header_row.child(
                                view()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(move || theme().secondary)
                                    .child(
                                        text(t!("sign.badge.signed_again_later"))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || theme().secondary_foreground),
                                    ),
                            );
                        }
                        list = list.child(
                            view()
                                .p_2()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(Hsla::from(rgb(badge_state.border_hex())))
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    view()
                                        .flex_1()
                                        .gap_1()
                                        .child(header_row)
                                        .child(status_caption(move || issuer_caption.clone())),
                                )
                                .child(pill_button(t!("sign.view_revision"), false, move || {
                                    if let Some(path) = panes.active().tabs.shown_path() {
                                        let resolved = crate::expdf::resolve_open_path(&path);
                                        if let Ok(bytes) = std::fs::read(&resolved)
                                            && let Ok(rev_bytes) =
                                                extract_signed_revision(&bytes, idx)
                                        {
                                            let tmp = std::env::temp_dir()
                                                .join(format!("signed-rev-{}.pdf", idx + 1));
                                            if write_atomically(&tmp, &rev_bytes).is_ok() {
                                                workspaces.open_paths(vec![tmp]);
                                            }
                                        }
                                    }
                                })),
                        );
                    }
                    list.into_element()
                }))
                .max_h(px(130.0)),
            )
            .child(
                view()
                    .gap_2()
                    .child(
                        view()
                            .p_2()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().muted)
                            .child(
                                text(move || t!("sign.self_signed_notice"))
                                    .text_size(px(11.5))
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(labeled_field(
                        move || state.signer_name.get(),
                        move |v| state.signer_name.set(v),
                        t!("sign.signer_placeholder"),
                        t!("sign.signer_label"),
                    ))
                    .child(when(
                        move || state.signer_name.get().trim().is_empty(),
                        move || status_caption(move || t!("sign.signer_required")),
                    ))
                    .child(labeled_field(
                        move || state.signer_organization.get(),
                        move |v| state.signer_organization.set(v),
                        t!("sign.organization_placeholder"),
                        t!("sign.organization_label"),
                    ))
                    .child(labeled_field(
                        move || state.signer_country.get(),
                        move |v| state.signer_country.set(v),
                        t!("sign.country_placeholder"),
                        t!("sign.country_label"),
                    ))
                    .child(labeled_field(
                        move || state.sign_reason.get(),
                        move |v| state.sign_reason.set(v),
                        t!("sign.reason_placeholder"),
                        t!("sign.reason_label"),
                    ))
                    .child(labeled_field(
                        move || state.sign_location.get(),
                        move |v| state.sign_location.set(v),
                        t!("sign.location_placeholder"),
                        t!("sign.location_label"),
                    ))
                    .child(visual_signature_section)
                    .child(
                        view()
                            .gap_1()
                            .child(
                                segmented()
                                    .child(segment_owned(
                                        t!("sign.pades.bb"),
                                        move || state.pades_level.get() == PadesLevel::B,
                                        move || state.pades_level.set(PadesLevel::B),
                                    ))
                                    .child(segment_owned(
                                        t!("sign.pades.bt"),
                                        move || state.pades_level.get() == PadesLevel::T,
                                        move || state.pades_level.set(PadesLevel::T),
                                    ))
                                    .child(disabled_pades_segment(
                                        t!("sign.pades.blt"),
                                        t!("sign.pades.revocation_required"),
                                    ))
                                    .child(disabled_pades_segment(
                                        t!("sign.pades.blta"),
                                        t!("sign.pades.revocation_required"),
                                    )),
                            )
                            .child(status_caption(move || t!("sign.pades.revocation_note")))
                            .child(when(
                                move || {
                                    state.pades_level.get() == PadesLevel::T
                                        && live.read(|s| {
                                            s.text(TSA_REMOTE_URL)
                                                .map(str::trim)
                                                .is_none_or(str::is_empty)
                                                || !s.flag(TSA_REMOTE_CONSENT).unwrap_or(false)
                                                || !crate::updater::internet_allowed_for_feature(s)
                                        })
                                },
                                move || {
                                    text(t!("sign.pades.tsa_required_note"))
                                        .text_size(px(11.5))
                                        .text_color(move || theme().destructive)
                                },
                            )),
                    ),
            ),
    )
    .flex_auto()
    .min_h(px(0.0));

    let signer_empty = move || state.signer_name.get().trim().is_empty();

    let footer = view()
        .flex_shrink_0()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .pt(px(8.0))
        .border_t_1()
        .border_t_color(move || theme().border)
        .child(visible_stamp_switch)
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(pill_button(t!("action.close"), false, close))
                .child(sign_action_button(
                    t!("sign.apply_current"),
                    SignButtonTone::Secondary,
                    signer_empty,
                    sign_in_place,
                ))
                .child(sign_action_button(
                    t!("sign.apply_button"),
                    SignButtonTone::Primary,
                    signer_empty,
                    sign_save_copy,
                )),
        );

    let body = card(
        view()
            .w(px(640.0))
            .max_h(px(680.0))
            .p_5()
            .gap_3()
            .child(scrollable_content)
            .child(footer),
    );

    list_dialog(t!("sign.title"), close, body)
}

#[cfg(test)]
mod tests {
    use ecclesia_core::forms::{ChoiceKind, ChoiceOption, RadioOption};

    use super::*;

    #[test]
    fn parse_value_for_field_handles_radio_checkbox_choice_and_text() {
        let radio = FieldKind::RadioGroup {
            options: vec![
                RadioOption {
                    on_state: "PlanA".to_owned(),
                    caption: None,
                },
                RadioOption {
                    on_state: "PlanB".to_owned(),
                    caption: None,
                },
            ],
        };
        assert_eq!(
            parse_value_for_field(&radio, "PlanB"),
            FieldValue::Text("PlanB".to_owned())
        );
        assert_eq!(parse_value_for_field(&radio, "Off"), FieldValue::None);

        let checkbox = FieldKind::Checkbox {
            export_value: "Yes".to_owned(),
        };
        assert_eq!(
            parse_value_for_field(&checkbox, "yes"),
            FieldValue::Boolean(true)
        );
        assert_eq!(
            parse_value_for_field(&checkbox, "false"),
            FieldValue::Boolean(false)
        );

        let choice = FieldKind::Choice {
            kind: ChoiceKind::Combo,
            options: vec![ChoiceOption::simple("Alpha"), ChoiceOption::simple("Beta")],
            editable: false,
            multi_select: false,
        };
        assert_eq!(
            parse_value_for_field(&choice, "Alpha"),
            FieldValue::Choice(vec!["Alpha".to_owned()])
        );
        assert_eq!(parse_value_for_field(&choice, "   "), FieldValue::None);
    }

    #[test]
    fn signature_fields_render_distinct_labels_and_svg_pad_uri() {
        let mut unsigned = FormField::text("ApplicantSig", "");
        unsigned.kind = FieldKind::Signature {
            signed: false,
            signer_name: None,
        };
        let unsigned_label = field_list_label_with(&unsigned, "Sign here");
        assert!(unsigned_label.contains("ApplicantSig"));
        assert!(unsigned_label.contains('✍'));
        assert!(unsigned_label.contains("Sign here"));

        let mut signed = FormField::text("ApproverSig", "");
        signed.kind = FieldKind::Signature {
            signed: true,
            signer_name: Some("Ada Lovelace".to_owned()),
        };
        let label = field_list_label_with(&signed, "Sign here");
        assert!(label.contains("ApproverSig"));
        assert!(label.contains("Ada Lovelace"));

        let empty_uri = signature_strokes_svg_data_uri(&[], 320.0, 88.0);
        assert!(empty_uri.starts_with("data:image/svg+xml;base64,"));

        let stroke_uri = signature_strokes_svg_data_uri(
            &[vec![
                PagePoint { x: 0.1, y: 0.6 },
                PagePoint { x: 0.5, y: 0.3 },
                PagePoint { x: 0.9, y: 0.7 },
            ]],
            320.0,
            88.0,
        );
        assert!(stroke_uri.len() > empty_uri.len());
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_signing_dir(label: &str) -> (PathBuf, TempDirGuard) {
        let mut suffix = [0u8; 8];
        ecclesia_platform::secret_store::fill_random(&mut suffix).expect("CSPRNG suffix");
        let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!(
            "ecclesiapdf-sign-test-{label}-{}-{hex}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let guard = TempDirGuard(dir.clone());
        (dir, guard)
    }

    fn minimal_two_page_pdf() -> Vec<u8> {
        let mut out = Vec::new();
        let mut offsets = Vec::new();
        out.extend_from_slice(b"%PDF-1.7\n");
        let mut push_obj = |id: u32, body: &str| {
            offsets.push((id, out.len()));
            out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        push_obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        push_obj(2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
        push_obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
        push_obj(4, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 842 595] >>");
        let xref_off = out.len();
        out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for (_, off) in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n")
                .as_bytes(),
        );
        out
    }

    #[test]
    fn cert_serial_is_positive_63_bit_and_non_repeating() {
        let s1 = generate_cert_serial().expect("first serial");
        let s2 = generate_cert_serial().expect("second serial");
        assert!((1..=0x7FFF_FFFF_FFFF_FFFF).contains(&s1));
        assert!((1..=0x7FFF_FFFF_FFFF_FFFF).contains(&s2));
        assert_ne!(s1, s2, "two random X.509 serials must not collide");
    }

    #[test]
    fn execute_signing_validates_signer_name_and_pades_requirements() {
        let (dir, _guard) = temp_signing_dir("validation");
        let base =
            |signer: &str, pades_level: PadesLevel, url: &str, consent| SignExecutionParams {
                bytes: minimal_two_page_pdf(),
                signer: signer.to_owned(),
                organization: String::new(),
                country: String::new(),
                reason: "Review".to_owned(),
                location: String::new(),
                visible: true,
                page: 0,
                placement: SignPlacementPreset::BottomRight,
                pades_level,
                style: SignatureStyle::Typed,
                strokes: Vec::new(),
                target: None,
                tsa_consent: consent,
                tsa_url: url.to_owned(),
            };

        assert!(
            execute_signing_bytes_in(
                base("   ", PadesLevel::B, "", OnlineTimestampConsent::Denied),
                &dir
            )
            .is_err(),
            "empty signer name must be rejected"
        );
        assert!(
            execute_signing_bytes_in(
                base(
                    "Ada Lovelace",
                    PadesLevel::T,
                    "",
                    OnlineTimestampConsent::Allowed
                ),
                &dir
            )
            .is_err(),
            "PAdES B-T without TSA URL must return an error"
        );
        assert!(
            execute_signing_bytes_in(
                base(
                    "Ada Lovelace",
                    PadesLevel::T,
                    "https://tsa.example.invalid",
                    OnlineTimestampConsent::Denied
                ),
                &dir
            )
            .is_err(),
            "PAdES B-T without remote TSA consent must return an error"
        );
        assert!(
            execute_signing_bytes_in(
                base(
                    "Ada Lovelace",
                    PadesLevel::LT,
                    "https://tsa.example.invalid",
                    OnlineTimestampConsent::Allowed
                ),
                &dir
            )
            .is_err(),
            "PAdES B-LT without revocation source must return an error"
        );
        assert!(
            execute_signing_bytes_in(
                base(
                    "Ada Lovelace",
                    PadesLevel::LTA,
                    "https://tsa.example.invalid",
                    OnlineTimestampConsent::Allowed
                ),
                &dir
            )
            .is_err(),
            "PAdES B-LTA without revocation source must return an error"
        );
    }

    #[test]
    fn placement_presets_respect_actual_page_dimensions() {
        let pdf = minimal_two_page_pdf();
        // Page 1 (0-indexed) is landscape 842 x 595 pt.
        let (p_br, br) = resolve_free_stamp_placement(&pdf, 1, SignPlacementPreset::BottomRight);
        let (p_tl, tl) = resolve_free_stamp_placement(&pdf, 1, SignPlacementPreset::TopLeft);
        let (p_bl, bl) = resolve_free_stamp_placement(&pdf, 1, SignPlacementPreset::BottomLeft);
        let (p_tr, tr) = resolve_free_stamp_placement(&pdf, 1, SignPlacementPreset::TopRight);
        assert_eq!((p_br, p_tl, p_bl, p_tr), (1, 1, 1, 1));
        assert!(br.x0 > bl.x0 && br.y0 > tr.y0);
        assert!(tl.x0 < tr.x0 && tl.y0 < bl.y0);
        assert!(br.x1 <= 842.0 && br.y1 <= 595.0);
        assert!(
            br.x0 > 600.0,
            "landscape bottom-right uses actual 842pt width"
        );

        // Out-of-range page index clamps safely to the last page.
        let (clamped, _) = resolve_free_stamp_placement(&pdf, 99, SignPlacementPreset::BottomRight);
        assert_eq!(clamped, 1);
    }

    #[cfg(windows)]
    #[test]
    fn signing_key_uses_dpapi_rotates_insecure_0x42_and_migrates_custom_legacy_key() {
        // 1. Fresh directory creates DPAPI-protected CSPRNG seed, never plaintext .key or 0x42.
        let (fresh_dir, _g1) = temp_signing_dir("fresh");
        let first = load_or_create_signing_key_in(&fresh_dir).expect("create fresh key");
        assert_eq!(first.notice, SigningKeyNotice::None);
        assert_ne!(first.seed, LEGACY_INSECURE_SEED);
        assert_ne!(first.seed, [0u8; 32]);
        assert!(fresh_dir.join(PROTECTED_KEY_FILE).is_file());
        assert!(!fresh_dir.join(LEGACY_KEY_FILE).exists());
        let reloaded = load_or_create_signing_key_in(&fresh_dir).expect("reload dpapi key");
        assert_eq!(reloaded.seed, first.seed);
        assert_eq!(reloaded.notice, SigningKeyNotice::None);

        // 2. Legacy hardcoded [0x42; 32] file is NEVER used: replaced, deleted, and flagged.
        let (insecure_dir, _g2) = temp_signing_dir("insecure");
        std::fs::create_dir_all(&insecure_dir).expect("mkdir");
        std::fs::write(insecure_dir.join(LEGACY_KEY_FILE), LEGACY_INSECURE_SEED)
            .expect("write legacy 0x42");
        let rotated = load_or_create_signing_key_in(&insecure_dir).expect("rotate insecure key");
        assert_eq!(rotated.notice, SigningKeyNotice::ReplacedInsecureLegacyKey);
        assert_ne!(rotated.seed, LEGACY_INSECURE_SEED);
        assert!(insecure_dir.join(PROTECTED_KEY_FILE).is_file());
        assert!(!insecure_dir.join(LEGACY_KEY_FILE).exists());

        // 3. Legacy non-0x42 32-byte key is migrated verbatim into DPAPI and plaintext deleted.
        let (custom_dir, _g3) = temp_signing_dir("custom");
        std::fs::create_dir_all(&custom_dir).expect("mkdir");
        let custom_seed = [0x19u8; 32];
        std::fs::write(custom_dir.join(LEGACY_KEY_FILE), custom_seed).expect("write custom key");
        let migrated = load_or_create_signing_key_in(&custom_dir).expect("migrate custom key");
        assert_eq!(migrated.notice, SigningKeyNotice::None);
        assert_eq!(migrated.seed, custom_seed);
        assert!(custom_dir.join(PROTECTED_KEY_FILE).is_file());
        assert!(!custom_dir.join(LEGACY_KEY_FILE).exists());
        let after_migrate =
            load_or_create_signing_key_in(&custom_dir).expect("reload migrated key");
        assert_eq!(after_migrate.seed, custom_seed);
    }

    #[test]
    fn self_signed_dn_omits_organization_and_country_unless_entered() {
        let empty = build_self_signed_dn("  Ada Lovelace  ", "   ", "");
        assert_eq!(empty.common_name, "Ada Lovelace");
        assert_eq!(empty.organization, None);
        assert_eq!(empty.country, None);

        let key = SigningKey::from_bytes(&[0x27; 32]);
        let cert_empty = X509Certificate::issue_ed25519(
            &empty,
            &key.verifying_key(),
            None,
            &key,
            CertValidity::default(),
            CertRole::EndEntity,
            401,
        )
        .expect("issue empty org/country cert");
        assert_eq!(cert_empty.subject.organization, None);
        assert_eq!(cert_empty.subject.country, None);

        let populated = build_self_signed_dn("Ada Lovelace", " Analytical Engine ", " GB ");
        assert_eq!(populated.organization.as_deref(), Some("Analytical Engine"));
        assert_eq!(populated.country.as_deref(), Some("GB"));
        let cert_pop = X509Certificate::issue_ed25519(
            &populated,
            &key.verifying_key(),
            None,
            &key,
            CertValidity::default(),
            CertRole::EndEntity,
            402,
        )
        .expect("issue populated cert");
        assert_eq!(
            cert_pop.subject.organization.as_deref(),
            Some("Analytical Engine")
        );
        assert_eq!(cert_pop.subject.country.as_deref(), Some("GB"));
    }

    #[cfg(windows)]
    #[test]
    fn execute_signing_does_not_hardcode_organization_or_country() {
        let (dir, _guard) = temp_signing_dir("self-signed-dn");
        let signed = execute_signing_bytes_in(
            SignExecutionParams {
                bytes: minimal_two_page_pdf(),
                signer: "Ada Lovelace".to_owned(),
                organization: String::new(),
                country: String::new(),
                reason: "Approved".to_owned(),
                location: String::new(),
                visible: false,
                page: 0,
                placement: SignPlacementPreset::BottomRight,
                pades_level: PadesLevel::B,
                style: SignatureStyle::Typed,
                strokes: Vec::new(),
                target: None,
                tsa_consent: OnlineTimestampConsent::Denied,
                tsa_url: String::new(),
            },
            &dir,
        )
        .expect("sign with blank org/country");

        let sigs = verify_pdf_signatures(&signed.bytes, &TrustStore::new()).expect("verify");
        assert_eq!(sigs.len(), 1);
        assert_eq!(sigs[0].trust_status, TrustStatus::UnknownIssuer);
        assert_eq!(sigs[0].signer.common_name, "Ada Lovelace");
        assert_eq!(sigs[0].signer.organization, None);
        assert_eq!(sigs[0].signer.country, None);
    }
}
