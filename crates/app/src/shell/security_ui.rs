//! Shared AES-256 PDF security, masked password inputs, and sanitization UI.
//!
//! Used by both [`super::pro_pdf_ui`] (`ProPdfDialog::ProtectSecurity`) and
//! [`super::all_tools_panels`] (Tool 22 Protect PDF and Tool 20 Certificates passphrase input)
//! so encryption policies, password masking, validation, off-thread execution, and non-destructive
//! Save-as-New output behavior stay consistent across every entry point.

use std::fmt;
use std::path::{Path, PathBuf};

use ecclesia_core::crypto::{
    EncryptionAlgorithm, MetadataEncryption, PermissionGrant, SanitizeOptions, decrypt_pdf,
    encrypt_pdf, inspect_encryption, sanitize_pdf,
};
use ecclesia_features::cert_sign::CertificatePolicyPreset;
use nsh_base::{button, input, theme};
use nsh_core::file_dialog::{FileFilter, SaveDialog};
use nsh_core::prelude::*;

use crate::bookmarks::field;
use crate::panes::Panes;
use crate::settings::write_atomically;
use crate::settings_window::{on_off, segment_owned, segmented};

/// Maximum UTF-8 byte length permitted by ISO 32000-2 for AES-256 Revision 6 passwords.
const MAX_PDF_PASSWORD_BYTES: usize = 127;

/// Alphanumeric alphabet for generated CSPRNG owner permissions passwords.
const OWNER_PASSWORD_ALPHABET: &[u8; 62] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Character length of generated CSPRNG owner permissions passwords.
const GENERATED_OWNER_PASSWORD_LEN: usize = 32;

/// Visual emphasis for action buttons in the shared security panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecurityButtonStyle {
    /// Primary call-to-action button using the theme accent surface.
    Primary,
    /// Secondary action button using the subtle neutral surface.
    Secondary,
}

/// Reusable AES-256 encryption policy preset for Protect PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SecurityPresetChoice {
    /// High-security AES-256 locking printing, copying, annotating, and content edits.
    #[default]
    HighSecurityAes256,
    /// Read-only distribution allowing low-res printing and accessibility while locking edits.
    ReadOnlyDistribution,
    /// Confidential internal policy allowing print, comments, forms, and accessibility.
    ConfidentialInternal,
}

impl SecurityPresetChoice {
    /// All security policy presets in selector order.
    pub(crate) const ALL: [Self; 3] = [
        Self::HighSecurityAes256,
        Self::ReadOnlyDistribution,
        Self::ConfidentialInternal,
    ];

    /// Localization key for this preset's segment label.
    #[must_use]
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::HighSecurityAes256 => "pro.security.preset_high",
            Self::ReadOnlyDistribution => "pro.security.preset_readonly",
            Self::ConfidentialInternal => "pro.security.preset_confidential",
        }
    }

    /// Converts this UI choice into the corresponding [`CertificatePolicyPreset`].
    #[must_use]
    pub(crate) const fn to_certificate_policy(self) -> CertificatePolicyPreset {
        match self {
            Self::HighSecurityAes256 => CertificatePolicyPreset::HighSecurityAes256,
            Self::ReadOnlyDistribution => CertificatePolicyPreset::ReadOnlyDistribution,
            Self::ConfidentialInternal => CertificatePolicyPreset::ConfidentialInternal,
        }
    }
}

/// Policy controlling how an empty owner permissions password field is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EmptyOwnerPolicy {
    /// Generate a unique 32-character CSPRNG alphanumeric owner password.
    #[default]
    GenerateRandom,
    /// Reuse the non-empty document-open password as the owner permissions password.
    ReuseOpenPassword,
}

/// Origin of the resolved owner permissions password produced by [`resolve_encryption_passwords`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerPasswordOrigin {
    /// Explicitly entered by the user in the owner password fields.
    UserSupplied,
    /// Mirrored from the document-open password per [`EmptyOwnerPolicy::ReuseOpenPassword`].
    ReusedOpenPassword,
    /// Generated from the OS cryptographic random number generator.
    GeneratedRandom,
}

/// Raw password inputs submitted from the Protect PDF UI before validation.
#[derive(Clone, Copy)]
pub(crate) struct PasswordDraft<'a> {
    /// Document-open (user) password; may be empty for permissions-only protection.
    pub(crate) user_pw: &'a str,
    /// Confirmation input matching [`Self::user_pw`].
    pub(crate) user_pw_confirm: &'a str,
    /// Permissions (owner) password; may be empty to follow [`Self::empty_owner`].
    pub(crate) owner_pw: &'a str,
    /// Confirmation input matching [`Self::owner_pw`].
    pub(crate) owner_pw_confirm: &'a str,
    /// Fallback policy when [`Self::owner_pw`] is empty.
    pub(crate) empty_owner: EmptyOwnerPolicy,
}

impl fmt::Debug for PasswordDraft<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordDraft")
            .field("user_pw", &"<redacted>")
            .field("user_pw_confirm", &"<redacted>")
            .field("owner_pw", &"<redacted>")
            .field("owner_pw_confirm", &"<redacted>")
            .field("empty_owner", &self.empty_owner)
            .finish()
    }
}

/// Validated open and owner passwords ready for ISO 32000-2 AES-256 PDF encryption.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ResolvedEncryptionPasswords {
    /// Document-open (user) password (empty for permissions-only lock).
    pub(crate) user_password: String,
    /// Non-empty owner permissions password.
    pub(crate) owner_password: String,
    /// How [`Self::owner_password`] was resolved.
    pub(crate) owner_origin: OwnerPasswordOrigin,
}

impl fmt::Debug for ResolvedEncryptionPasswords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedEncryptionPasswords")
            .field("user_password", &"<redacted>")
            .field("owner_password", &"<redacted>")
            .field("owner_origin", &self.owner_origin)
            .finish()
    }
}

/// Generates a 32-character alphanumeric password using the operating system CSPRNG.
fn generate_random_owner_password() -> Result<String, String> {
    // 248 is the largest multiple of 62 <= u8::MAX, eliminating modulo bias.
    const LIMIT: u8 = (u8::MAX / 62) * 62;
    let mut out = String::with_capacity(GENERATED_OWNER_PASSWORD_LEN);
    let mut buf = [0u8; 64];
    while out.len() < GENERATED_OWNER_PASSWORD_LEN {
        ecclesia_platform::secret_store::fill_random(&mut buf)?;
        for &byte in &buf {
            if byte < LIMIT {
                let idx = usize::from(byte % 62);
                out.push(char::from(OWNER_PASSWORD_ALPHABET[idx]));
                if out.len() == GENERATED_OWNER_PASSWORD_LEN {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// Validates user and owner password drafts and resolves the effective AES-256 credentials.
///
/// Rejects empty password pairs, confirmation mismatches, NUL bytes, and passwords exceeding
/// 127 UTF-8 bytes. When the owner password is empty and the open password is set, either mirrors
/// the open password or generates a unique 32-character CSPRNG password; never falls back to a
/// hardcoded literal.
///
/// # Errors
///
/// Returns a user-facing diagnostic message if validation or OS CSPRNG generation fails.
pub(crate) fn resolve_encryption_passwords(
    draft: &PasswordDraft<'_>,
) -> Result<ResolvedEncryptionPasswords, String> {
    if draft.user_pw.contains('\0')
        || draft.user_pw_confirm.contains('\0')
        || draft.owner_pw.contains('\0')
        || draft.owner_pw_confirm.contains('\0')
    {
        return Err("Passwords must not contain NUL bytes.".to_owned());
    }
    if draft.user_pw.len() > MAX_PDF_PASSWORD_BYTES || draft.owner_pw.len() > MAX_PDF_PASSWORD_BYTES
    {
        return Err("PDF AES-256 passwords must be at most 127 UTF-8 bytes.".to_owned());
    }
    if draft.user_pw.is_empty() && draft.owner_pw.is_empty() {
        return Err("Enter an open password, an owner permissions password, or both.".to_owned());
    }
    if draft.user_pw != draft.user_pw_confirm {
        return Err("Open password and confirmation do not match.".to_owned());
    }
    if draft.owner_pw != draft.owner_pw_confirm {
        return Err("Owner permissions password and confirmation do not match.".to_owned());
    }

    let (owner_password, owner_origin) = if draft.owner_pw.is_empty() {
        match draft.empty_owner {
            EmptyOwnerPolicy::ReuseOpenPassword => (
                draft.user_pw.to_owned(),
                OwnerPasswordOrigin::ReusedOpenPassword,
            ),
            EmptyOwnerPolicy::GenerateRandom => (
                generate_random_owner_password()?,
                OwnerPasswordOrigin::GeneratedRandom,
            ),
        }
    } else {
        (draft.owner_pw.to_owned(), OwnerPasswordOrigin::UserSupplied)
    };

    Ok(ResolvedEncryptionPasswords {
        user_password: draft.user_pw.to_owned(),
        owner_password,
        owner_origin,
    })
}

/// Builds a non-destructive suggested output filename (`{stem}-{suffix}.pdf`) from `source`.
#[must_use]
pub(crate) fn derived_pdf_filename(source: &Path, suffix: &str) -> String {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    format!("{stem}-{suffix}.pdf")
}

/// Returns `true` when `a` and `b` refer to the same file on disk.
#[must_use]
pub(crate) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Reactive state backing the shared Protect / Security panel across modal and All Tools views.
#[derive(Clone, Copy)]
pub(crate) struct SecurityUiState {
    /// Selected AES-256 security permission preset.
    pub(crate) preset: Signal<SecurityPresetChoice>,
    /// Document-open (user) password input.
    pub(crate) user_pw: Signal<String>,
    /// Confirmation input for [`Self::user_pw`].
    pub(crate) user_pw_confirm: Signal<String>,
    /// Owner permissions password input.
    pub(crate) owner_pw: Signal<String>,
    /// Confirmation input for [`Self::owner_pw`].
    pub(crate) owner_pw_confirm: Signal<String>,
    /// Password used when unlocking an encrypted PDF.
    pub(crate) unlock_pw: Signal<String>,
    /// Whether password fields currently display plaintext instead of bullets.
    pub(crate) show_passwords: Signal<bool>,
    /// When `true` and owner password is empty, reuses the open password instead of generating a
    /// random 32-character CSPRNG owner password (default `false`).
    pub(crate) owner_match_open: Signal<bool>,
    /// Last encryption inspection summary for the active PDF.
    pub(crate) info_summary: Signal<String>,
    /// Latest user-facing status or error message.
    pub(crate) status: Signal<String>,
    /// `true` while an asynchronous background security operation is running.
    pub(crate) busy: Signal<bool>,
}

impl SecurityUiState {
    /// Allocates reactive state for the shared PDF security controls.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            preset: signal(SecurityPresetChoice::HighSecurityAes256),
            user_pw: signal(String::new()),
            user_pw_confirm: signal(String::new()),
            owner_pw: signal(String::new()),
            owner_pw_confirm: signal(String::new()),
            unlock_pw: signal(String::new()),
            show_passwords: signal(false),
            owner_match_open: signal(false),
            info_summary: signal(String::new()),
            status: signal(String::new()),
            busy: signal(false),
        }
    }

    /// Wipes all password inputs and re-masks visibility when a security dialog or panel closes.
    pub(crate) fn clear_secrets(self) {
        let _ = self.user_pw.try_set(String::new());
        let _ = self.user_pw_confirm.try_set(String::new());
        let _ = self.owner_pw.try_set(String::new());
        let _ = self.owner_pw_confirm.try_set(String::new());
        let _ = self.unlock_pw.try_set(String::new());
        let _ = self.show_passwords.try_set(false);
    }
}

/// Renders a labeled masked password field paired with a crisp Show/Hide visibility toggle.
pub(crate) fn masked_password_field(
    value: impl Fn() -> String + 'static,
    on_change: impl Fn(String) + 'static,
    revealed: Signal<bool>,
    placeholder_text: String,
    label_text: String,
) -> impl IntoElement {
    let caption_text = label_text.clone();
    view()
        .w_full()
        .gap_1()
        .child(
            text(caption_text)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(
                    view().flex_1().min_w(px(0.0)).child(field(
                        input()
                            .value(value)
                            .on_change(move |v: &str| on_change(v.to_owned()))
                            .placeholder(placeholder_text)
                            .label(label_text)
                            .masked(move || !revealed.get())
                            .auto_correct(false)
                            .auto_capitalize(AutoCapitalize::None),
                    )),
                )
                .child(
                    button()
                        .accessibility_label(t!("pro.security.toggle_visibility"))
                        .on_press(move || revealed.update(|v| *v = !*v))
                        .h(px(34.0))
                        .px_2p5()
                        .flex_shrink_0()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().secondary)
                        .items_center()
                        .justify_center()
                        .hover(|s| s.opacity(0.9))
                        .active(|s| s.opacity(0.75))
                        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
                        .child(
                            text(move || {
                                if revealed.get() {
                                    t!("pro.security.hide")
                                } else {
                                    t!("pro.security.show")
                                }
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().secondary_foreground),
                        ),
                ),
        )
}

fn security_action_button(
    label: String,
    emphasis: SecurityButtonStyle,
    busy: Signal<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let is_primary = emphasis == SecurityButtonStyle::Primary;
    let a11y = label.clone();
    button()
        .accessibility_label(a11y)
        .disabled(move || busy.get())
        .busy(move || busy.get())
        .style_when(move || busy.get(), |s| s.opacity(0.45))
        .on_press(on_press)
        .h(px(30.0))
        .px_3()
        .rounded(px(6.0))
        .items_center()
        .justify_center()
        .bg(move || {
            if is_primary {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .hover(|s| s.opacity(0.9))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.border_2().border_color(move || theme().ring))
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if is_primary {
                        theme().primary_foreground
                    } else {
                        theme().secondary_foreground
                    }
                }),
        )
}

fn active_pdf_path(state: SecurityUiState, panes: Panes) -> Option<PathBuf> {
    if let Some(path) = panes.active().tabs.shown_path() {
        Some(path)
    } else {
        state.status.set(t!("pro_tools.hub.open_doc_hint"));
        None
    }
}

fn format_grant(grant: PermissionGrant) -> &'static str {
    match grant {
        PermissionGrant::Allow => "Allow",
        _ => "Deny",
    }
}

/// Renders the shared AES-256 PDF security, unlock, inspection, and hidden-data sanitization UI.
///
/// Every file read, cryptographic transform, and atomic write runs off the UI thread via
/// [`blocking`] inside [`spawn`], saving non-destructive copies (`{stem}-protected.pdf`,
/// `{stem}-unlocked.pdf`, `{stem}-sanitized.pdf`) without overwriting the open source file.
pub(crate) fn security_panel_body(state: SecurityUiState, panes: Panes) -> impl IntoElement {
    let run_inspect = move || {
        if state.busy.get_untracked() {
            return;
        }
        let Some(path) = active_pdf_path(state, panes) else {
            return;
        };
        state.busy.set(true);
        state.status.set(t!("pro_tools.hub.working"));
        spawn(async move {
            let res = blocking(move || -> Result<Option<String>, String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                match inspect_encryption(&bytes).map_err(|e| e.to_string())? {
                    Some(desc) => Ok(Some(format!(
                        "Encrypted: {:?} ({} bits, /V {} /R {}) | Print: {} | Copy: {} | Modify: {} | Annotate: {} | Metadata: {:?}",
                        desc.algorithm,
                        desc.key_bits,
                        desc.version,
                        desc.revision,
                        format_grant(desc.permissions.print_low_res),
                        format_grant(desc.permissions.copy_content),
                        format_grant(desc.permissions.modify_contents),
                        format_grant(desc.permissions.modify_annotations),
                        desc.metadata_encrypted,
                    ))),
                    None => Ok(None),
                }
            })
            .await;
            let _ = state.busy.try_set(false);
            match res {
                Ok(Ok(summary_opt)) => {
                    let summary = summary_opt.unwrap_or_else(|| t!("pro.security.unencrypted"));
                    let _ = state.info_summary.try_set(summary.clone());
                    let _ = state.status.try_set(summary);
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let run_encrypt = move || {
        if state.busy.get_untracked() {
            return;
        }
        let Some(path) = active_pdf_path(state, panes) else {
            return;
        };
        let user_pw = state.user_pw.get_untracked();
        let user_pw_confirm = state.user_pw_confirm.get_untracked();
        let owner_pw = state.owner_pw.get_untracked();
        let owner_pw_confirm = state.owner_pw_confirm.get_untracked();
        let empty_owner = if state.owner_match_open.get_untracked() {
            EmptyOwnerPolicy::ReuseOpenPassword
        } else {
            EmptyOwnerPolicy::GenerateRandom
        };
        let resolved = match resolve_encryption_passwords(&PasswordDraft {
            user_pw: &user_pw,
            user_pw_confirm: &user_pw_confirm,
            owner_pw: &owner_pw,
            owner_pw_confirm: &owner_pw_confirm,
            empty_owner,
        }) {
            Ok(creds) => creds,
            Err(err) => {
                state.status.set(err);
                return;
            }
        };
        let preset = state.preset.get_untracked();
        let suggested = derived_pdf_filename(&path, "protected");
        let save = SaveDialog::new()
            .title(t!("pro.security.save"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(save);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                let _ = state.status.try_set(t!("pro.security.same_file_refused"));
                return;
            }
            let _ = state.busy.try_set(true);
            let _ = state.status.try_set(t!("pro_tools.hub.working"));
            let owner_origin = resolved.owner_origin;
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<(), String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let mut policy = preset
                    .to_certificate_policy()
                    .to_security_policy(resolved.user_password, resolved.owner_password);
                policy.algorithm = EncryptionAlgorithm::Aes256;
                policy.encrypt_metadata = MetadataEncryption::Encrypted;
                let encrypted = encrypt_pdf(&bytes, &policy).map_err(|e| e.to_string())?;
                write_atomically(&dest_for_worker, &encrypted).map_err(|e| e.to_string())?;
                Ok(())
            })
            .await;
            let _ = state.busy.try_set(false);
            match res {
                Ok(Ok(())) => {
                    state.clear_secrets();
                    let msg = if owner_origin == OwnerPasswordOrigin::GeneratedRandom {
                        t!(
                            "pro.security.encrypted_random_owner",
                            path = dest.display().to_string()
                        )
                    } else {
                        t!(
                            "pro.security.encrypted_ok",
                            path = dest.display().to_string()
                        )
                    };
                    let _ = state.status.try_set(msg);
                    panes.active().tabs.open_paths(vec![dest]);
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let run_decrypt = move || {
        if state.busy.get_untracked() {
            return;
        }
        let Some(path) = active_pdf_path(state, panes) else {
            return;
        };
        let unlock = state.unlock_pw.get_untracked();
        let owner = state.owner_pw.get_untracked();
        let user = state.user_pw.get_untracked();
        let pass = if !unlock.is_empty() {
            unlock
        } else if !owner.is_empty() {
            owner
        } else {
            user
        };
        if pass.is_empty() {
            state.status.set(t!("pro.security.unlock_required"));
            return;
        }
        let suggested = derived_pdf_filename(&path, "unlocked");
        let save = SaveDialog::new()
            .title(t!("pro.security.save_unlocked"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(save);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                let _ = state.status.try_set(t!("pro.security.same_file_refused"));
                return;
            }
            let _ = state.busy.try_set(true);
            let _ = state.status.try_set(t!("pro_tools.hub.working"));
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<(), String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let unlocked = decrypt_pdf(&bytes, &pass).map_err(|e| e.to_string())?;
                write_atomically(&dest_for_worker, &unlocked).map_err(|e| e.to_string())?;
                Ok(())
            })
            .await;
            let _ = state.busy.try_set(false);
            match res {
                Ok(Ok(())) => {
                    state.clear_secrets();
                    let _ = state.status.try_set(t!(
                        "pro.security.unlocked_ok",
                        path = dest.display().to_string()
                    ));
                    panes.active().tabs.open_paths(vec![dest]);
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let run_sanitize = move || {
        if state.busy.get_untracked() {
            return;
        }
        let Some(path) = active_pdf_path(state, panes) else {
            return;
        };
        let suggested = derived_pdf_filename(&path, "sanitized");
        let save = SaveDialog::new()
            .title(t!("pro.security.sanitize"))
            .file_name(suggested)
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]));
        let answer = pick_save_path(save);
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            if paths_refer_to_same_file(&path, &dest) {
                let _ = state.status.try_set(t!("pro.security.same_file_refused"));
                return;
            }
            let _ = state.busy.try_set(true);
            let _ = state.status.try_set(t!("pro_tools.hub.working"));
            let dest_for_worker = dest.clone();
            let res = blocking(move || -> Result<(), String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let sanitized =
                    sanitize_pdf(&bytes, SanitizeOptions::default()).map_err(|e| e.to_string())?;
                write_atomically(&dest_for_worker, &sanitized).map_err(|e| e.to_string())?;
                Ok(())
            })
            .await;
            let _ = state.busy.try_set(false);
            match res {
                Ok(Ok(())) => {
                    let _ = state.status.try_set(t!(
                        "pro.security.sanitized_ok",
                        path = dest.display().to_string()
                    ));
                    panes.active().tabs.open_paths(vec![dest]);
                }
                Ok(Err(err)) => {
                    let _ = state.status.try_set(err);
                }
                Err(err) => {
                    let _ = state.status.try_set(err.to_string());
                }
            }
        });
    };

    let presets = segmented().children(SecurityPresetChoice::ALL.into_iter().map(|preset| {
        segment_owned(
            t!(preset.label_key()),
            move || state.preset.get() == preset,
            move || state.preset.set(preset),
        )
    }));

    let owner_match_row = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap_3()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(move || t!("pro.security.owner_match_open"))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text(move || t!("pro.security.owner_match_open_hint"))
                        .text_size(px(11.5))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(on_off(
            "pro.security.owner_match_open",
            move || state.owner_match_open.get(),
            move |checked| state.owner_match_open.set(checked),
        ));

    view()
        .w_full()
        .gap_3()
        .child(
            view().w_full().gap_1p5().child(presets).child(
                text(move || t!("pro.security.aes256_note"))
                    .text_size(px(11.5))
                    .text_color(move || theme().muted_foreground),
            ),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .gap_2p5()
                .child(view().flex_1().min_w(px(0.0)).child(masked_password_field(
                    move || state.user_pw.get(),
                    move |v| state.user_pw.set(v),
                    state.show_passwords,
                    t!("pro.security.user_pw_placeholder"),
                    t!("pro.security.user_pw"),
                )))
                .child(view().flex_1().min_w(px(0.0)).child(masked_password_field(
                    move || state.user_pw_confirm.get(),
                    move |v| state.user_pw_confirm.set(v),
                    state.show_passwords,
                    t!("pro.security.user_pw_confirm_placeholder"),
                    t!("pro.security.user_pw_confirm"),
                ))),
        )
        .child(
            view()
                .w_full()
                .flex_row()
                .gap_2p5()
                .child(view().flex_1().min_w(px(0.0)).child(masked_password_field(
                    move || state.owner_pw.get(),
                    move |v| state.owner_pw.set(v),
                    state.show_passwords,
                    t!("pro.security.owner_pw_placeholder"),
                    t!("pro.security.owner_pw"),
                )))
                .child(view().flex_1().min_w(px(0.0)).child(masked_password_field(
                    move || state.owner_pw_confirm.get(),
                    move |v| state.owner_pw_confirm.set(v),
                    state.show_passwords,
                    t!("pro.security.owner_pw_confirm_placeholder"),
                    t!("pro.security.owner_pw_confirm"),
                ))),
        )
        .child(owner_match_row)
        .child(masked_password_field(
            move || state.unlock_pw.get(),
            move |v| state.unlock_pw.set(v),
            state.show_passwords,
            t!("pro.security.unlock_pw_placeholder"),
            t!("pro.security.unlock_pw"),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(security_action_button(
                    t!("pro.security.inspect"),
                    SecurityButtonStyle::Secondary,
                    state.busy,
                    run_inspect,
                ))
                .child(security_action_button(
                    t!("pro.security.encrypt"),
                    SecurityButtonStyle::Primary,
                    state.busy,
                    run_encrypt,
                ))
                .child(security_action_button(
                    t!("pro.security.decrypt"),
                    SecurityButtonStyle::Secondary,
                    state.busy,
                    run_decrypt,
                ))
                .child(security_action_button(
                    t!("pro.security.sanitize"),
                    SecurityButtonStyle::Secondary,
                    state.busy,
                    run_sanitize,
                )),
        )
        .child(when(
            move || !state.status.get().is_empty(),
            move || {
                view()
                    .w_full()
                    .p_2p5()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().muted)
                    .child(
                        text(move || state.status.get())
                            .text_size(px(12.0))
                            .text_color(move || theme().foreground),
                    )
            },
        ))
        .child(when(
            move || !state.info_summary.get().is_empty(),
            move || {
                view()
                    .w_full()
                    .p_2p5()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().background)
                    .child(
                        text(move || state.info_summary.get())
                            .text_size(px(12.0))
                            .text_color(move || theme().foreground),
                    )
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_when_both_passwords_are_empty() {
        let err = resolve_encryption_passwords(&PasswordDraft {
            user_pw: "",
            user_pw_confirm: "",
            owner_pw: "",
            owner_pw_confirm: "",
            empty_owner: EmptyOwnerPolicy::GenerateRandom,
        })
        .expect_err("empty passwords must be rejected");
        assert!(err.contains("password"), "unexpected error: {err}");
    }

    #[test]
    fn resolve_rejects_mismatched_confirmations() {
        assert!(
            resolve_encryption_passwords(&PasswordDraft {
                user_pw: "secret-open",
                user_pw_confirm: "different",
                owner_pw: "",
                owner_pw_confirm: "",
                empty_owner: EmptyOwnerPolicy::GenerateRandom,
            })
            .is_err()
        );
        assert!(
            resolve_encryption_passwords(&PasswordDraft {
                user_pw: "secret-open",
                user_pw_confirm: "",
                owner_pw: "",
                owner_pw_confirm: "",
                empty_owner: EmptyOwnerPolicy::GenerateRandom,
            })
            .is_err()
        );
        assert!(
            resolve_encryption_passwords(&PasswordDraft {
                user_pw: "",
                user_pw_confirm: "",
                owner_pw: "owner-secret",
                owner_pw_confirm: "owner-mismatch",
                empty_owner: EmptyOwnerPolicy::GenerateRandom,
            })
            .is_err()
        );
    }

    #[test]
    fn resolve_rejects_overlong_and_nul_passwords() {
        let too_long = "a".repeat(128);
        assert!(
            resolve_encryption_passwords(&PasswordDraft {
                user_pw: &too_long,
                user_pw_confirm: &too_long,
                owner_pw: "",
                owner_pw_confirm: "",
                empty_owner: EmptyOwnerPolicy::GenerateRandom,
            })
            .is_err()
        );

        let exact_limit = "b".repeat(127);
        let ok = resolve_encryption_passwords(&PasswordDraft {
            user_pw: &exact_limit,
            user_pw_confirm: &exact_limit,
            owner_pw: "",
            owner_pw_confirm: "",
            empty_owner: EmptyOwnerPolicy::ReuseOpenPassword,
        })
        .expect("127 bytes must be accepted");
        assert_eq!(ok.user_password.len(), 127);

        let with_nul = "abc\0def";
        assert!(
            resolve_encryption_passwords(&PasswordDraft {
                user_pw: with_nul,
                user_pw_confirm: with_nul,
                owner_pw: "",
                owner_pw_confirm: "",
                empty_owner: EmptyOwnerPolicy::GenerateRandom,
            })
            .is_err()
        );
    }

    #[test]
    fn resolve_empty_owner_generates_unique_32_char_non_literal_password() {
        let draft = PasswordDraft {
            user_pw: "my-open-pass",
            user_pw_confirm: "my-open-pass",
            owner_pw: "",
            owner_pw_confirm: "",
            empty_owner: EmptyOwnerPolicy::GenerateRandom,
        };
        let first = resolve_encryption_passwords(&draft).expect("first resolution");
        let second = resolve_encryption_passwords(&draft).expect("second resolution");

        assert_eq!(first.user_password, "my-open-pass");
        assert_eq!(first.owner_origin, OwnerPasswordOrigin::GeneratedRandom);
        assert_eq!(first.owner_password.len(), 32);
        assert!(
            first
                .owner_password
                .chars()
                .all(|c| c.is_ascii_alphanumeric())
        );
        assert_ne!(first.owner_password, "owner");
        assert_ne!(first.owner_password, "ecclesia-owner");
        assert_ne!(first.owner_password, first.user_password);
        assert_ne!(
            first.owner_password, second.owner_password,
            "two generated owner passwords must be unique"
        );
    }

    #[test]
    fn resolve_owner_match_open_mirrors_open_password() {
        let resolved = resolve_encryption_passwords(&PasswordDraft {
            user_pw: "shared-secret",
            user_pw_confirm: "shared-secret",
            owner_pw: "",
            owner_pw_confirm: "",
            empty_owner: EmptyOwnerPolicy::ReuseOpenPassword,
        })
        .expect("reuse open password");

        assert_eq!(resolved.user_password, "shared-secret");
        assert_eq!(resolved.owner_password, "shared-secret");
        assert_eq!(
            resolved.owner_origin,
            OwnerPasswordOrigin::ReusedOpenPassword
        );
    }

    #[test]
    fn resolve_preserves_explicit_owner_password() {
        let resolved = resolve_encryption_passwords(&PasswordDraft {
            user_pw: "",
            user_pw_confirm: "",
            owner_pw: "explicit-owner-99",
            owner_pw_confirm: "explicit-owner-99",
            empty_owner: EmptyOwnerPolicy::GenerateRandom,
        })
        .expect("explicit owner-only lock");

        assert!(resolved.user_password.is_empty());
        assert_eq!(resolved.owner_password, "explicit-owner-99");
        assert_eq!(resolved.owner_origin, OwnerPasswordOrigin::UserSupplied);
    }

    #[test]
    fn derived_pdf_filename_appends_suffix_to_stem() {
        assert_eq!(
            derived_pdf_filename(Path::new("/docs/report.pdf"), "protected"),
            "report-protected.pdf"
        );
        assert_eq!(
            derived_pdf_filename(Path::new("contract.PDF"), "redacted"),
            "contract-redacted.pdf"
        );
        assert_eq!(
            derived_pdf_filename(Path::new(""), "sanitized"),
            "document-sanitized.pdf"
        );
    }
}
