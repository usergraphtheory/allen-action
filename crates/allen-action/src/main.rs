//! The `allen-action` binary.

#![forbid(unsafe_code)]

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    // Before the API key is read: see the function for what this protects.
    allen_action::process::restrict_access_to_this_process();
    ExitCode::from(allen_action::cli::main_from(std::env::args().skip(1)).await)
}
