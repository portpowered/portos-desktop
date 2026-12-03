//! Test plan F23: stopping the runtime leaves no worker processes behind,
//! whether it stops cleanly, is killed outright, or was a one-shot command.
//!
//! The mock light worker writes `worker.pid` into its data directory.
//! Needs `cargo build --workspace` first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::zombie_processes)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use portos_testkit::{TestHome, workspace_bin};

const PORTOS: &str = env!("CARGO_BIN_EXE_portos");

fn portos(home: &Path) -> Command {
    let mut c = Command::new(PORTOS);
    c.arg("--home").arg(home).env_remove("PORTOS_HOME").env("PORTOS_LOG", "warn");
    c
}

fn home_with_light() -> (TestHome, PathBuf) {
    let th = TestHome::new();
    th.install_mock_light(&workspace_bin("portos-mock-light-worker"));
    th.add_mock_instance("lights", "");
    let pid_file = th.home.instance_data_dir("lights").join("worker.pid");
    (th, pid_file)
}

fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    } else {
        Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap().success()
    }
}

/// Kills the daemon if a test fails before stopping it.
struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until(within: Duration, what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + within;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts a daemon and returns it with the running worker's PID.
fn daemon_with_worker(home: &Path, pid_file: &Path) -> (Guard, u32) {
    let child = portos(home).arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let child = Guard(child);
    until(Duration::from_secs(20), "the worker to start", || pid_file.is_file());
    let pid: u32 = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
    assert!(alive(pid), "worker {pid} should be running");
    (child, pid)
}

fn exits_within(child: &mut Child, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn f23_stopping_the_daemon_stops_its_workers() {
    let (th, pid_file) = home_with_light();
    let (mut daemon, pid) = daemon_with_worker(th.path(), &pid_file);
    assert!(portos(th.path()).arg("stop").status().unwrap().success());
    assert!(exits_within(&mut daemon.0, Duration::from_secs(15)), "daemon did not stop");
    until(Duration::from_secs(5), "the worker to exit", || !alive(pid));
}

#[test]
fn f23_killing_the_daemon_outright_still_ends_its_workers() {
    let (th, pid_file) = home_with_light();
    let (mut daemon, pid) = daemon_with_worker(th.path(), &pid_file);
    // No graceful shutdown: workers see stdin close and must exit on their own.
    daemon.0.kill().unwrap();
    daemon.0.wait().unwrap();
    until(Duration::from_secs(10), "the orphaned worker to exit", || !alive(pid));
}

#[test]
fn f23_one_shot_commands_leave_no_workers() {
    let (th, pid_file) = home_with_light();
    let out = portos(th.path()).args(["devices", "list"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    until(Duration::from_secs(5), "the temporary runtime's worker to exit", || !alive(pid));
}
