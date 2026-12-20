//! Binary entry point for `ecclesiapdf-cli`.

use std::process::ExitCode;

fn main() -> ExitCode {
    ecclesiapdf_cli::run_cli(std::env::args_os())
}
