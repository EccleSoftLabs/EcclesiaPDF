//! UI Control Channel loopback server & command bridge (plan E.4).
//!
//! Starts an authenticated loopback TCP control server (`LoopbackControlServer`) only when enabled
//! in settings (`control_channel_enabled`, default off) or via the `ECCLESIAPDF_CONTROL_CHANNEL`
//! environment variable, issues a read-only (`control_channel_mode = "read_only"`, default) or
//! full capability token written to `control.token` inside the app settings folder, and removes
//! stale token files when disabled.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use ecclesia_core::tools::control::{
    ControlCapability, ControlCommand, ControlError, ControlErrorCode, ControlHandler,
    ControlToken, FrameCodec, LoopbackControlServer,
};
use serde_json::{Value, json};

use crate::commands::COMMANDS;
use crate::settings;

/// `settings.toml` key controlling whether the UI control channel listens on startup (E.4).
/// Disabled by default for least-privilege local security.
pub(crate) const CONTROL_CHANNEL_ENABLED: &str = "control_channel_enabled";

/// `settings.toml` key selecting capability scope (`"read_only"` default, or `"full"`).
pub(crate) const CONTROL_CHANNEL_MODE: &str = "control_channel_mode";

/// `settings.toml` key optionally fixing the loopback port (`0` = OS ephemeral port).
pub(crate) const CONTROL_CHANNEL_PORT: &str = "control_channel_port";

/// Environment variable overriding `control_channel_enabled` and `control_channel_mode`
/// (`"1"`/`"true"`/`"full"`, `"read-only"`/`"readonly"`, or `"0"`/`"false"`).
const CONTROL_CHANNEL_ENV: &str = "ECCLESIAPDF_CONTROL_CHANNEL";

/// Capability scope granted to clients connecting to the local UI control channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ControlChannelMode {
    /// Permits read-only state inspection and screenshots (`InspectState`, `Screenshot`).
    #[default]
    ReadOnly,
    /// Permits all control commands, including opening files, navigation, and executing UI actions.
    Full,
}

impl ControlChannelMode {
    /// Parses a persisted `control_channel_mode` value, defaulting to [`Self::ReadOnly`].
    #[must_use]
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(val) if val.eq_ignore_ascii_case("full") => Self::Full,
            _ => Self::ReadOnly,
        }
    }

    /// Stable `settings.toml` identifier for this mode.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Full => "full",
        }
    }

    /// Capabilities issued to the session token under this mode.
    #[must_use]
    pub(crate) fn capabilities(self) -> BTreeSet<ControlCapability> {
        match self {
            Self::ReadOnly => ControlCapability::read_only(),
            Self::Full => ControlCapability::all(),
        }
    }
}

/// Action queued by an external control client for execution on the UI thread.
#[derive(Debug, Clone)]
pub(crate) enum PendingControlAction {
    OpenDocument(PathBuf),
    JumpToPage(usize),
    RunCommand(String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ControlStatusSnapshot {
    pub(crate) running: bool,
    pub(crate) endpoint: Option<String>,
    pub(crate) token_file: Option<PathBuf>,
    pub(crate) error: Option<String>,
}

#[derive(Default)]
struct SharedControlState {
    queue: VecDeque<PendingControlAction>,
    active_document: Option<String>,
    current_page: usize,
    status: ControlStatusSnapshot,
}

static STATE: OnceLock<Mutex<SharedControlState>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();

fn shared_state() -> &'static Mutex<SharedControlState> {
    STATE.get_or_init(|| Mutex::new(SharedControlState::default()))
}

fn resolve_activation(
    env_value: Option<&str>,
    settings_enabled: Option<bool>,
    settings_mode: Option<&str>,
) -> Option<ControlChannelMode> {
    if let Some(raw) = env_value {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if trimmed.eq_ignore_ascii_case("1")
                || trimmed.eq_ignore_ascii_case("true")
                || trimmed.eq_ignore_ascii_case("full")
            {
                return Some(ControlChannelMode::Full);
            }
            if trimmed.eq_ignore_ascii_case("read-only")
                || trimmed.eq_ignore_ascii_case("readonly")
                || trimmed.eq_ignore_ascii_case("read_only")
            {
                return Some(ControlChannelMode::ReadOnly);
            }
            if trimmed.eq_ignore_ascii_case("0")
                || trimmed.eq_ignore_ascii_case("false")
                || trimmed.eq_ignore_ascii_case("off")
            {
                return None;
            }
            log::warn!(
                "ignoring unrecognized {CONTROL_CHANNEL_ENV}={trimmed:?}; keeping control channel disabled"
            );
            return None;
        }
    }

    if !settings_enabled.unwrap_or(false) {
        return None;
    }
    Some(ControlChannelMode::parse(settings_mode))
}

fn token_file_path() -> Option<PathBuf> {
    settings::folder().map(|dir| dir.join("control.token"))
}

fn remove_stale_token_file() {
    if let Some(path) = token_file_path() {
        match fs::remove_file(&path) {
            Ok(()) => log::debug!("removed stale control token file {}", path.display()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => log::warn!(
                "failed to remove stale control token file {}: {err}",
                path.display()
            ),
        }
    }
}

fn set_status(snapshot: ControlStatusSnapshot) {
    if let Ok(mut guard) = shared_state().lock() {
        guard.status = snapshot;
    }
}

struct AppControlHandler;

impl ControlHandler for AppControlHandler {
    fn handle(&mut self, command: ControlCommand) -> Result<Value, ControlError> {
        let Ok(mut guard) = shared_state().lock() else {
            return Err(ControlError::new(
                ControlErrorCode::ExecutionFailed,
                "control channel state unavailable",
            ));
        };
        match command {
            ControlCommand::Ping => Ok(json!({ "pong": true })),
            ControlCommand::OpenDocument { path } => {
                guard
                    .queue
                    .push_back(PendingControlAction::OpenDocument(PathBuf::from(&path)));
                guard.active_document = Some(path.clone());
                Ok(json!({ "queued": true, "active_document": path }))
            }
            ControlCommand::JumpToPage { page } => {
                guard
                    .queue
                    .push_back(PendingControlAction::JumpToPage(page));
                guard.current_page = page;
                Ok(json!({ "queued": true, "current_page": page }))
            }
            ControlCommand::RunAction { action, .. } => {
                if !COMMANDS.iter().any(|c| c.name == action) {
                    return Err(ControlError::new(
                        ControlErrorCode::ExecutionFailed,
                        format!("unknown action '{action}'"),
                    ));
                }
                guard
                    .queue
                    .push_back(PendingControlAction::RunCommand(action.clone()));
                Ok(json!({ "queued": true, "action": action }))
            }
            ControlCommand::RunTool { name, .. } => Err(ControlError::new(
                ControlErrorCode::ExecutionFailed,
                format!("use ecclesiapdf-cli run {name} for headless document tools"),
            )),
            ControlCommand::InspectState => {
                let names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
                Ok(json!({
                    "active_document": guard.active_document,
                    "current_page": guard.current_page,
                    "registered_actions_count": names.len(),
                }))
            }
            ControlCommand::Screenshot { output, page, dpi } => Ok(json!({
                "captured": false,
                "reason": "use ecclesiapdf-cli render for deterministic headless page rendering",
                "output": output,
                "page": page.unwrap_or(guard.current_page),
                "dpi": dpi.unwrap_or(150),
            })),
        }
    }
}

/// Starts the loopback UI control channel once per process if enabled in settings or env (E.4).
pub(crate) fn ensure_started() {
    STARTED.get_or_init(|| {
        let env_override = std::env::var(CONTROL_CHANNEL_ENV).ok();
        let (settings_enabled, settings_mode, port) = {
            let cfg = settings::shared();
            let port = cfg
                .number(CONTROL_CHANNEL_PORT)
                .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 65535.0)
                .map_or(0, |n| n as u16);
            (
                cfg.flag(CONTROL_CHANNEL_ENABLED),
                cfg.text(CONTROL_CHANNEL_MODE).map(str::to_owned),
                port,
            )
        };
        let Some(mode) = resolve_activation(
            env_override.as_deref(),
            settings_enabled,
            settings_mode.as_deref(),
        ) else {
            remove_stale_token_file();
            set_status(ControlStatusSnapshot::default());
            return;
        };

        let token = match ControlToken::try_generate(mode.capabilities()) {
            Ok(token) => token,
            Err(err) => {
                remove_stale_token_file();
                set_status(ControlStatusSnapshot {
                    running: false,
                    endpoint: None,
                    token_file: None,
                    error: Some(err.to_string()),
                });
                return;
            }
        };

        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        match LoopbackControlServer::bind(addr, vec![token.clone()], FrameCodec::LengthPrefixed) {
            Ok(server) => {
                let bound = server.addr();
                let endpoint = format!("tcp://{bound}");
                let token_file = token_file_path().and_then(|path| {
                    match token.write_token_file(&path, &endpoint) {
                        Ok(()) => Some(path),
                        Err(err) => {
                            log::warn!(
                                "failed to write control token file {}: {err}",
                                path.display()
                            );
                            None
                        }
                    }
                });
                log::info!(
                    "UI control channel listening on {endpoint} (mode={})",
                    mode.as_str()
                );
                set_status(ControlStatusSnapshot {
                    running: true,
                    endpoint: Some(endpoint),
                    token_file,
                    error: None,
                });
                let _ = std::thread::Builder::new()
                    .name("control-channel".to_owned())
                    .spawn(move || {
                        let mut handler = AppControlHandler;
                        if let Err(err) = server.serve(&mut handler, None) {
                            log::warn!("control channel stopped: {err}");
                        }
                    });
            }
            Err(err) => {
                remove_stale_token_file();
                set_status(ControlStatusSnapshot {
                    running: false,
                    endpoint: None,
                    token_file: None,
                    error: Some(err.to_string()),
                });
            }
        }
    });
}

/// Records the active pane's current file and page so `InspectState` stays up to date.
pub(crate) fn update_state(active_document: Option<PathBuf>, current_page: usize) {
    if let Ok(mut guard) = shared_state().try_lock() {
        guard.active_document = active_document.map(|p| p.to_string_lossy().into_owned());
        guard.current_page = current_page;
    }
}

/// Drains queued control commands so the UI shell can dispatch them on its main thread.
pub(crate) fn drain_pending() -> Vec<PendingControlAction> {
    let Ok(mut guard) = shared_state().try_lock() else {
        return Vec::new();
    };
    guard.queue.drain(..).collect()
}

/// Current control channel status for settings & CLI/MCP docs dialogs.
#[must_use]
pub(crate) fn status_snapshot() -> ControlStatusSnapshot {
    shared_state()
        .lock()
        .map(|guard| guard.status.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_channel_defaults_off_and_read_only_when_enabled() {
        assert_eq!(resolve_activation(None, None, None), None);
        assert_eq!(resolve_activation(None, Some(false), Some("full")), None);
        assert_eq!(
            resolve_activation(None, Some(true), None),
            Some(ControlChannelMode::ReadOnly)
        );
        assert_eq!(
            resolve_activation(None, Some(true), Some("read_only")),
            Some(ControlChannelMode::ReadOnly)
        );
        assert_eq!(
            resolve_activation(None, Some(true), Some("full")),
            Some(ControlChannelMode::Full)
        );
    }

    #[test]
    fn env_override_takes_precedence_over_settings() {
        for full_val in ["1", "true", "TRUE", "full", " Full "] {
            assert_eq!(
                resolve_activation(Some(full_val), Some(false), None),
                Some(ControlChannelMode::Full),
                "env={full_val:?}"
            );
        }
        for ro_val in ["read-only", "readonly", "READ_ONLY"] {
            assert_eq!(
                resolve_activation(Some(ro_val), Some(false), Some("full")),
                Some(ControlChannelMode::ReadOnly),
                "env={ro_val:?}"
            );
        }
        for off_val in ["0", "false", "FALSE", "off"] {
            assert_eq!(
                resolve_activation(Some(off_val), Some(true), Some("full")),
                None,
                "env={off_val:?}"
            );
        }
        // Empty env falls through to settings; invalid env fails closed.
        assert_eq!(
            resolve_activation(Some("   "), Some(true), None),
            Some(ControlChannelMode::ReadOnly)
        );
        assert_eq!(
            resolve_activation(Some("unexpected"), Some(true), Some("full")),
            None
        );
    }

    #[test]
    fn mode_maps_to_expected_capabilities_and_setting_strings() {
        assert_eq!(ControlChannelMode::default(), ControlChannelMode::ReadOnly);
        assert_eq!(ControlChannelMode::ReadOnly.as_str(), "read_only");
        assert_eq!(ControlChannelMode::Full.as_str(), "full");
        assert_eq!(
            ControlChannelMode::ReadOnly.capabilities(),
            ControlCapability::read_only()
        );
        assert_eq!(
            ControlChannelMode::Full.capabilities(),
            ControlCapability::all()
        );
    }
}
