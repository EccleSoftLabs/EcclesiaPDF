//! EcclesiaPDF on the machine's native backend (`cargo run -p ecclesia-app`).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    env_logger::Builder::from_default_env()
        .format_timestamp_millis()
        .init();
    log::debug!("app: main started");
    // Silent zero-flash Windows shell helper modes invoked by the MSI installer (unelevated user
    // session) to flush Explorer's icon cache or open Ecclesia PDF's Default Apps page.
    #[cfg(target_os = "windows")]
    {
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        if args.iter().any(|a| a == "--refresh-shell") {
            ecclesia_platform::associations::notify_shell_associations();
            std::process::exit(0);
        }
        if args
            .iter()
            .any(|a| a == "--set-default-pdf" || a == "--open-default-apps")
        {
            ecclesia_platform::associations::notify_shell_associations();
            let _ = ecclesia_platform::associations::open_default_apps();
            std::process::exit(0);
        }
    }
    // A second launch hands its files to the running app and ends, before anything else loads (R.11).
    if ecclesia_app::start() == ecclesia_app::Started::Forwarded {
        log::debug!("app: the running instance took the command line");
        std::process::exit(0);
    }
    ecclesia_app::load_settings();
    ecclesia_app::cleanup_updater_leftovers();
    ecclesia_app::keep_edit_logs();
    ecclesia_app::open_library();
    ecclesia_app::offer_first_run_guide();
    let components = platform::Components::default();
    ecclesia_app::components(&components);
    let exit_code = platform::run_app(
        platform::AppSource::Rust(ecclesia_app::root()),
        platform::AppOptions {
            title: "Ecclesia PDF".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: ecclesia_app::APP_ID.to_owned(),
            size: (1280, 800),
            components,
            ..Default::default()
        },
    );
    ecclesia_app::finish_scheduled_update_on_exit();
    exit_code
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "The desktop binary runs on Windows, macOS and Linux; tablets get their own shells (plan D10)."
);
