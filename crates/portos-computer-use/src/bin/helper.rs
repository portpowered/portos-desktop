//! The computer-use helper: serves a backend to the worker over stdio using
//! the helper protocol (`portos_computer_use::remote`).
//!
//! `portos-computer-use-helper --backend fake` serves the deterministic fake
//! backend; the test suites use it across a real process boundary. Native
//! backends, the broker connection and the helper's own consent checks land
//! with the native helper in M2. The backend must be named explicitly, so a
//! build can never quietly serve the fake as if it were the real desktop.
//!
//! Exit codes: 0 when the worker disconnects, 2 for a usage error.

use std::process::ExitCode;

const USAGE: &str = "usage: portos-computer-use-helper --backend fake";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let backend = match args.as_slice() {
        [flag, name] if flag == "--backend" => name.as_str(),
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let peer = match backend {
        "fake" => portos_computer_use::serve_backend(portos_computer_use::FakeBackend::default(), tokio::io::stdin(), tokio::io::stdout()),
        other => {
            eprintln!("portos-computer-use-helper: unknown backend {other:?}; this build has: fake\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    peer.closed().await;
    peer.close().await;
    ExitCode::SUCCESS
}
