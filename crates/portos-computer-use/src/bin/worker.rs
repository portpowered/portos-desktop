//! The computer-use plugin worker.
//!
//! By default it carries the in-process fake backend (instance config
//! `backend = "fake"`). With `PORTOS_COMPUTER_USE_BROKER` (the daemon's
//! broker endpoint) and `PORTOS_COMPUTER_USE_SESSION` (a login session) in
//! its environment, it attaches to that session's helper through the
//! user-session broker instead, and the instance's `backend` must match the
//! helper's. The daemon does not set them yet: it starts the broker
//! endpoint once it can identify peers (M4). Native backends land in M2.

use std::process::ExitCode;

use portos_computer_use::{ComputerUsePlugin, FakeBackend, broker};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let version = env!("CARGO_PKG_VERSION");
    match (std::env::var("PORTOS_COMPUTER_USE_BROKER"), std::env::var("PORTOS_COMPUTER_USE_SESSION")) {
        (Ok(endpoint), Ok(session)) => match broker::connect_worker(&endpoint, &session).await {
            Ok(remote) => portos_plugin_sdk::run_stdio(ComputerUsePlugin::new(remote), version).await,
            Err(e) => {
                eprintln!("portos-computer-use-worker: {}", e.message);
                return ExitCode::FAILURE;
            }
        },
        _ => portos_plugin_sdk::run_stdio(ComputerUsePlugin::new(FakeBackend::default()), version).await,
    }
    ExitCode::SUCCESS
}
