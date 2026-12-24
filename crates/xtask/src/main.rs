//! Workspace automation CLI (`cargo xtask <command>`).
//!
//! Keeps verification, Windows MSI packaging, MSI validation, and upstream MuPDF patch rebasing
//! behind one zero-dependency Rust entry point.

use std::env;
use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Network access mode for `cargo` invocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkMode {
    /// Pass `--offline` so builds never touch the network unexpectedly.
    Offline,
    /// Allow `cargo` to access crates.io when explicitly requested.
    Online,
}

/// Parsed `xtask` subcommand and options.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Task {
    /// Run `cargo clippy` and unit tests across the workspace.
    Verify { network: NetworkMode },
    /// Build the Windows MSI installer via `platforms/windows/build-msi.ps1`.
    Dist {
        release: u32,
        exe: Option<PathBuf>,
        out_dir: Option<PathBuf>,
        date: Option<String>,
    },
    /// Run the Windows MSI verification harness via `platforms/windows/test-msi.ps1`.
    TestMsi { exe: Option<PathBuf> },
    /// Rebase `vendor/mupdf` onto an upstream MuPDF tag via `vendor/scripts/update-mupdf.ps1`.
    UpdateMupdf { tag: String },
    /// Print CLI usage help.
    Help,
}

/// Error returned when parsing arguments or executing a workspace task fails.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TaskError {
    /// Invalid CLI arguments or unknown command.
    Usage(String),
    /// A task requires an operating system other than the host.
    UnsupportedHost(&'static str),
    /// Failed to locate the repository root.
    WorkspaceRootNotFound,
    /// Failed to spawn a child command.
    SpawnFailed { program: String, detail: String },
    /// A child command exited with a non-zero status.
    CommandFailed { program: String, status: String },
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(msg) => write!(f, "invalid arguments: {msg}\n\n{USAGE}"),
            Self::UnsupportedHost(msg) => write!(f, "unsupported host platform: {msg}"),
            Self::WorkspaceRootNotFound => {
                write!(f, "unable to locate workspace root containing Cargo.toml")
            }
            Self::SpawnFailed { program, detail } => {
                write!(f, "failed to launch `{program}`: {detail}")
            }
            Self::CommandFailed { program, status } => {
                write!(f, "`{program}` exited unsuccessfully ({status})")
            }
        }
    }
}

impl Error for TaskError {}

const USAGE: &str = "\
Usage: cargo xtask <command> [options]

Commands:
  verify [--online]                         Run clippy (-D warnings) and workspace unit tests
  dist --release <N> [--exe <PATH>] [--out-dir <DIR>] [--date <YY-MM-DD>]
                                            Build the Windows MSI installer
  test-msi [--exe <PATH>]                   Build and validate a temporary Windows MSI
  update-mupdf --tag <TAG>                  Update vendor/mupdf from an upstream MuPDF tag
  help                                      Show this help message";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_args(&args).and_then(run_task) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Parses CLI arguments after the program name into a strongly typed [`Task`].
fn parse_args(args: &[String]) -> Result<Task, TaskError> {
    let Some((cmd, rest)) = args.split_first() else {
        return Ok(Task::Help);
    };

    match cmd.as_str() {
        "help" | "-h" | "--help" => Ok(Task::Help),
        "verify" => parse_verify(rest),
        "dist" => parse_dist(rest),
        "test-msi" => parse_test_msi(rest),
        "update-mupdf" => parse_update_mupdf(rest),
        other => Err(TaskError::Usage(format!("unknown command `{other}`"))),
    }
}

fn parse_verify(args: &[String]) -> Result<Task, TaskError> {
    let mut network = NetworkMode::Offline;
    for arg in args {
        match arg.as_str() {
            "--online" => network = NetworkMode::Online,
            "--offline" => network = NetworkMode::Offline,
            other => {
                return Err(TaskError::Usage(format!(
                    "unexpected flag `{other}` for `verify`"
                )));
            }
        }
    }
    Ok(Task::Verify { network })
}

fn parse_dist(args: &[String]) -> Result<Task, TaskError> {
    let mut release: Option<u32> = None;
    let mut exe: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut date: Option<String> = None;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--release" => {
                let raw = next_value(args, &mut idx, "--release")?;
                let parsed = raw.parse::<u32>().map_err(|_| {
                    TaskError::Usage(format!(
                        "`--release` expects a non-negative integer, got `{raw}`"
                    ))
                })?;
                release = Some(parsed);
            }
            "--exe" => {
                let raw = next_value(args, &mut idx, "--exe")?;
                exe = Some(PathBuf::from(raw));
            }
            "--out-dir" => {
                let raw = next_value(args, &mut idx, "--out-dir")?;
                out_dir = Some(PathBuf::from(raw));
            }
            "--date" => {
                let raw = next_value(args, &mut idx, "--date")?;
                date = Some(raw.to_owned());
            }
            other => {
                return Err(TaskError::Usage(format!(
                    "unexpected argument `{other}` for `dist`"
                )));
            }
        }
        idx += 1;
    }

    let release = release.ok_or_else(|| {
        TaskError::Usage("`dist` requires `--release <N>` (for example `--release 1`)".to_owned())
    })?;

    Ok(Task::Dist {
        release,
        exe,
        out_dir,
        date,
    })
}

fn parse_test_msi(args: &[String]) -> Result<Task, TaskError> {
    let mut exe: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--exe" => {
                let raw = next_value(args, &mut idx, "--exe")?;
                exe = Some(PathBuf::from(raw));
            }
            other => {
                return Err(TaskError::Usage(format!(
                    "unexpected argument `{other}` for `test-msi`"
                )));
            }
        }
        idx += 1;
    }
    Ok(Task::TestMsi { exe })
}

fn parse_update_mupdf(args: &[String]) -> Result<Task, TaskError> {
    let mut tag: Option<String> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--tag" => {
                let raw = next_value(args, &mut idx, "--tag")?;
                tag = Some(raw.to_owned());
            }
            other => {
                return Err(TaskError::Usage(format!(
                    "unexpected argument `{other}` for `update-mupdf`"
                )));
            }
        }
        idx += 1;
    }

    let tag = tag.ok_or_else(|| {
        TaskError::Usage(
            "`update-mupdf` requires `--tag <TAG>` (for example `--tag 1.28.8`)".to_owned(),
        )
    })?;

    Ok(Task::UpdateMupdf { tag })
}

fn next_value<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, TaskError> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| TaskError::Usage(format!("`{flag}` requires a value")))
}

fn run_task(task: Task) -> Result<(), TaskError> {
    if matches!(task, Task::Help) {
        println!("{USAGE}");
        return Ok(());
    }

    let root = workspace_root()?;
    match task {
        Task::Verify { network } => run_verify(&root, network),
        Task::Dist {
            release,
            exe,
            out_dir,
            date,
        } => run_dist(
            &root,
            release,
            exe.as_deref(),
            out_dir.as_deref(),
            date.as_deref(),
        ),
        Task::TestMsi { exe } => run_test_msi(&root, exe.as_deref()),
        Task::UpdateMupdf { tag } => run_update_mupdf(&root, &tag),
        Task::Help => Ok(()),
    }
}

/// Resolves the repository root from `CARGO_MANIFEST_DIR` (`crates/xtask` -> workspace root).
fn workspace_root() -> Result<PathBuf, TaskError> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or(TaskError::WorkspaceRootNotFound)?;
    if root.join("Cargo.toml").is_file() {
        Ok(root)
    } else {
        Err(TaskError::WorkspaceRootNotFound)
    }
}

fn cargo_program() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn powershell_program() -> &'static str {
    if cfg!(windows) {
        "powershell.exe"
    } else {
        "pwsh"
    }
}

fn run_verify(root: &Path, network: NetworkMode) -> Result<(), TaskError> {
    let cargo = cargo_program();

    let mut clippy_args: Vec<&str> = vec!["clippy"];
    if matches!(network, NetworkMode::Offline) {
        clippy_args.push("--offline");
    }
    clippy_args.extend(["--workspace", "--all-targets", "--", "-D", "warnings"]);
    run_command(root, &cargo, &clippy_args)?;

    let mut test_args: Vec<&str> = vec!["test"];
    if matches!(network, NetworkMode::Offline) {
        test_args.push("--offline");
    }
    test_args.extend(["--workspace", "--lib"]);
    run_command(root, &cargo, &test_args)?;

    let mut xtask_args: Vec<&str> = vec!["test"];
    if matches!(network, NetworkMode::Offline) {
        xtask_args.push("--offline");
    }
    xtask_args.extend(["-p", "xtask"]);
    run_command(root, &cargo, &xtask_args)
}

fn run_dist(
    root: &Path,
    release: u32,
    exe: Option<&Path>,
    out_dir: Option<&Path>,
    date: Option<&str>,
) -> Result<(), TaskError> {
    if !cfg!(windows) {
        return Err(TaskError::UnsupportedHost(
            "building the Windows MSI requires Windows Installer COM APIs on Windows",
        ));
    }

    let script = root.join("platforms").join("windows").join("build-msi.ps1");
    let release_str = release.to_string();
    let mut args: Vec<String> = vec![
        "-NoProfile".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-File".to_owned(),
        script.display().to_string(),
        "-Release".to_owned(),
        release_str,
    ];
    if let Some(exe_path) = exe {
        args.push("-Exe".to_owned());
        args.push(exe_path.display().to_string());
    }
    if let Some(dir) = out_dir {
        args.push("-OutDir".to_owned());
        args.push(dir.display().to_string());
    }
    if let Some(d) = date {
        args.push("-Date".to_owned());
        args.push(d.to_owned());
    }
    run_command(root, powershell_program(), &args)
}

fn run_test_msi(root: &Path, exe: Option<&Path>) -> Result<(), TaskError> {
    if !cfg!(windows) {
        return Err(TaskError::UnsupportedHost(
            "validating the Windows MSI requires Windows Installer COM APIs on Windows",
        ));
    }

    let script = root.join("platforms").join("windows").join("test-msi.ps1");
    let mut args: Vec<String> = vec![
        "-NoProfile".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-File".to_owned(),
        script.display().to_string(),
    ];
    if let Some(exe_path) = exe {
        args.push("-Exe".to_owned());
        args.push(exe_path.display().to_string());
    }
    run_command(root, powershell_program(), &args)
}

fn run_update_mupdf(root: &Path, tag: &str) -> Result<(), TaskError> {
    let script = root.join("vendor").join("scripts").join("update-mupdf.ps1");
    let args: Vec<String> = vec![
        "-NoProfile".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-File".to_owned(),
        script.display().to_string(),
        "-Tag".to_owned(),
        tag.to_owned(),
    ];
    run_command(root, powershell_program(), &args)
}

fn run_command<S: AsRef<OsStr>>(cwd: &Path, program: &str, args: &[S]) -> Result<(), TaskError> {
    let status = Command::new(program)
        .current_dir(cwd)
        .args(args)
        .status()
        .map_err(|err| TaskError::SpawnFailed {
            program: program.to_owned(),
            detail: err.to_string(),
        })?;

    if status.success() {
        Ok(())
    } else {
        Err(TaskError::CommandFailed {
            program: program.to_owned(),
            status: status.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_str(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_empty_args_shows_help() {
        assert_eq!(parse_args(&[]), Ok(Task::Help));
        assert_eq!(parse_args(&vec_str(&["--help"])), Ok(Task::Help));
    }

    #[test]
    fn parse_verify_defaults_offline_and_accepts_online() {
        assert_eq!(
            parse_args(&vec_str(&["verify"])),
            Ok(Task::Verify {
                network: NetworkMode::Offline
            })
        );
        assert_eq!(
            parse_args(&vec_str(&["verify", "--online"])),
            Ok(Task::Verify {
                network: NetworkMode::Online
            })
        );
    }

    #[test]
    fn parse_dist_requires_release_number() {
        assert!(matches!(
            parse_args(&vec_str(&["dist"])),
            Err(TaskError::Usage(_))
        ));
        assert_eq!(
            parse_args(&vec_str(&[
                "dist",
                "--release",
                "52",
                "--out-dir",
                "dist",
                "--date",
                "26-12-19"
            ])),
            Ok(Task::Dist {
                release: 52,
                exe: None,
                out_dir: Some(PathBuf::from("dist")),
                date: Some("26-12-19".to_owned()),
            })
        );
    }

    #[test]
    fn parse_test_msi_and_update_mupdf() {
        assert_eq!(
            parse_args(&vec_str(&[
                "test-msi",
                "--exe",
                "target/release/ecclesiapdf.exe"
            ])),
            Ok(Task::TestMsi {
                exe: Some(PathBuf::from("target/release/ecclesiapdf.exe")),
            })
        );
        assert_eq!(
            parse_args(&vec_str(&["update-mupdf", "--tag", "1.28.8"])),
            Ok(Task::UpdateMupdf {
                tag: "1.28.8".to_owned(),
            })
        );
        assert!(matches!(
            parse_args(&vec_str(&["update-mupdf"])),
            Err(TaskError::Usage(_))
        ));
    }

    #[test]
    fn workspace_root_contains_cargo_toml_and_platforms() {
        let root = workspace_root().expect("xtask sits inside workspace");
        assert!(root.join("Cargo.toml").is_file());
        assert!(
            root.join("platforms")
                .join("windows")
                .join("build-msi.ps1")
                .is_file()
        );
        assert!(
            root.join("vendor")
                .join("scripts")
                .join("update-mupdf.ps1")
                .is_file()
        );
    }
}
