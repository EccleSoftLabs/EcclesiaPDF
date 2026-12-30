//! Platform services (plan K.19, §5.4): what the app asks of the operating system.
//!
//! Built so far: [`instance`] (single instance) and [`associations`] (file types), for R.11; `print` (the print
//! dialog and the printer), for O.22; [`display`] (the system's high contrast), for U.4; [`secret_store`]
//! (OS DPAPI, Credential Manager, and CSPRNG); [`speech`] (text-to-speech); and installer scope / auto-update
//! preference detection ([`InstallScope`], [`detected_install_scope`], [`installer_auto_check_updates_preference`]).

pub mod app_icon;
pub mod associations;
pub mod display;
mod install;
pub mod instance;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod print;
pub mod secret_store;
pub mod speech;

pub use install::{InstallScope, detected_install_scope, installer_auto_check_updates_preference};
