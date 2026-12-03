//! The computer-use helper: serves a backend to the worker over stdio using
//! the helper protocol (`portos_computer_use::remote`).
//!
//! `portos-computer-use-helper --backend fake` serves the deterministic fake
//! backend directly. With `--session <id>`, it first registers that login
//! session with the user-session broker (`portos_computer_use::broker`) on
//! the same stream, then serves the worker the broker attaches. The test
//! suites use both across a real process boundary. Native backends, the
//! connection to the daemon's broker endpoint and the helper's own consent
//! checks land with the native helper. The backend must be named
//! explicitly, so a build can never quietly serve the fake as if it were the
//! real desktop.
//!
//! Exit codes: 0 when the worker disconnects, 1 when the broker refuses
//! registration, 2 for a usage error.

use std::process::ExitCode;

use portos_computer_use::{FakeBackend, broker, serve_backend};

const USAGE: &str = "usage: portos-computer-use-helper --backend fake [--session <login-session>]";

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (backend, session) = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--backend", name] => (name.to_string(), None),
        ["--backend", name, "--session", session] => (name.to_string(), Some(session.to_string())),
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => return usage(),
    };
    if backend != "fake" {
        eprintln!("portos-computer-use-helper: unknown backend {backend:?}; this build has: fake");
        return usage();
    }
    let stdio = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    let peer = match session {
        None => {
            let (r, w) = tokio::io::split(stdio);
            serve_backend(FakeBackend::default(), r, w)
        }
        Some(session) => match broker::register_helper(stdio, &session).await {
            Ok((_, link)) => {
                let (r, w) = tokio::io::split(link);
                serve_backend(FakeBackend::default(), r, w)
            }
            Err(e) => {
                eprintln!("portos-computer-use-helper: the broker refused session {session}: {}", e.message);
                return ExitCode::from(1);
            }
        },
    };
    peer.closed().await;
    peer.close().await;
    ExitCode::SUCCESS
}
