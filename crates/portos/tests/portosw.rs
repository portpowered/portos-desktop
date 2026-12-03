//! `portosw` runs the `portos` beside it with no console and its output
//! in a log file, and exits with its exit code: what the Windows logon
//! task relies on (architecture plan §11a).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

use portos_testkit::workspace_bin;

#[test]
fn portosw_runs_portos_with_its_output_in_the_log_and_its_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs").join("daemon.log");
    let portosw = workspace_bin("portosw");

    let o = Command::new(&portosw).arg("--log").arg(&log).arg("--version").output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "everything goes to the log");
    let first = std::fs::read_to_string(&log).unwrap();
    assert!(first.contains(&format!("portos {}", env!("CARGO_PKG_VERSION"))), "{first}");

    // Appends, and passes a failure's code on so the task restarts it.
    let o = Command::new(&portosw).arg("--log").arg(&log).arg("no-such-command").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let second = std::fs::read_to_string(&log).unwrap();
    assert!(second.starts_with(&first) && second.len() > first.len(), "{second}");

    let o = Command::new(&portosw).arg("--version").output().unwrap();
    assert_eq!(o.status.code(), Some(2), "--log is required");
}
