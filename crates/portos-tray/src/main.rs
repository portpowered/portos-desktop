//! `portos-tray`: the Port OS launcher. A notification-area icon (Windows)
//! or menu-bar icon (macOS) that makes sure Port OS runs and opens the
//! droid. See `docs/guides/cli.md` ("The tray").
//!
//! ```text
//! portos-tray [--home <dir>] [--setup | --choose-agent | --settings]
//!                                           the tray (one per user and home)
//! portos-tray [--home <dir>] --check [--show]
//! portos-tray [--home <dir>] --quit         the running tray quits
//! portos-tray [--home <dir>] --start-at-sign-in on|off
//! portos-tray [--home <dir>] --status       whether a tray runs, as JSON
//! ```
//!
//! `--check` is the tray's start without the tray: it starts the daemon and
//! the droid if needed, prints what it found as one JSON line and exits
//! (0, or 1 with `ok: false`). `--show` also asks the droid to come forward.
//! It works on every system; the tray itself needs Windows or macOS.
//! `--quit` asks the tray running for the home to quit, as its menu's Quit
//! does, and waits for it (the installer runs it before changing files).
//! `--start-at-sign-in` turns start at sign-in on or off, as the menu item
//! does: the tray is the only one that writes it (the installer runs `on`
//! after a first install and `off` before an uninstall); a running tray's
//! menu shows the change. `--setup` and `--choose-agent` open the setup
//! page or its agents (Choose agent) in the running tray, or start one;
//! `--settings`, the Droid settings window.
//! `--status` prints `{"running": bool, "startAtSignIn": bool | null}`
//! (null where there is no start at sign-in) and exits 0: the droid's
//! window asks it before it offers the tray's actions.

#![cfg_attr(windows, windows_subsystem = "windows")]
// Elsewhere only `--check` and `--quit` are built in: the menu, the setup
// page and start at sign-in are compiled (and unit-tested) but unused.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

mod autostart;
mod instance;
#[cfg(any(windows, target_os = "macos"))]
mod tray;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use portos_config::Home;
use portos_tray::{first_run, portos};

const USAGE: &str = "usage: portos-tray [--home <dir>] [--setup | --choose-agent | --settings | --quit | --status | --start-at-sign-in on|off] | [--home <dir>] --check [--show]";

/// What this run does.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The tray (or, if one runs, ask it to show the droid).
    #[default]
    Tray,
    /// The tray with its setup page open (or ask the running one to open it).
    Setup,
    /// The tray with Choose agent open (or ask the running one to open it).
    Choose,
    /// The tray with Droid settings open (or ask the running one to open it).
    Settings,
    /// Whether a tray runs for the home, and start at sign-in.
    Status,
    /// The tray's start without the tray; `show` also shows the droid.
    Check { show: bool },
    /// Ask the running tray to quit.
    Quit,
    /// Turn start at sign-in on or off.
    StartAtSignIn(bool),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    home: Option<PathBuf>,
    mode: Mode,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let (mut modes, mut show) = (Vec::new(), false);
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => out.home = Some(args.next().ok_or("--home needs a directory")?.into()),
            "--check" => modes.push(Mode::Check { show: false }),
            "--show" => show = true,
            "--setup" => modes.push(Mode::Setup),
            "--choose-agent" => modes.push(Mode::Choose),
            "--settings" => modes.push(Mode::Settings),
            "--status" => modes.push(Mode::Status),
            "--quit" => modes.push(Mode::Quit),
            "--start-at-sign-in" => modes.push(Mode::StartAtSignIn(match args.next().as_deref() {
                Some("on") => true,
                Some("off") => false,
                _ => return Err("--start-at-sign-in needs `on` or `off`".into()),
            })),
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    out.mode = match (modes.as_slice(), show) {
        ([], false) => Mode::Tray,
        ([Mode::Check { .. }], show) => Mode::Check { show },
        ([mode], false) => *mode,
        ([_] | [], true) => return Err("--show goes with --check (a second launch of the tray already shows the droid)".into()),
        _ => return Err("--check, --setup, --choose-agent, --settings, --status, --quit and --start-at-sign-in go alone".into()),
    };
    Ok(out)
}

/// The `portos` CLI beside this executable, for `home`.
fn cli(args: &Args, home: &Home) -> Result<portos::Cli, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let beside = exe.parent();
    let portos = portos::find_portos(beside).ok_or("`portos` was not found beside portos-tray or on PATH")?;
    Ok(portos::Cli { exe: portos, home_arg: args.home.clone(), home: home.root().to_owned() })
}

fn check(args: &Args, home: &Home, show: bool) -> ExitCode {
    let cli = match cli(args, home) {
        Ok(cli) => cli,
        Err(e) => {
            println!("{}", serde_json::json!({"ok": false, "error": {"type": "UNAVAILABLE", "reason": "PORTOS_NOT_FOUND", "message": e}}));
            return ExitCode::FAILURE;
        }
    };
    let report = portos::ensure(&cli, Duration::from_millis(200));
    let mut out = report.to_json();
    let mut ok = report.problem.is_none();
    if ok && show {
        match portos::droid_message(&cli, "show-avatar") {
            Ok(()) => out["shown"] = true.into(),
            Err(p) => {
                ok = false;
                out["ok"] = false.into();
                out["error"] = p.to_json();
            }
        }
    }
    out["setupDone"] = (!first_run::needs_setup(home)).into();
    println!("{out}");
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Runs `f` to its end on a runtime of its own.
fn block_on<T>(f: impl std::future::Future<Output = std::io::Result<T>>) -> std::io::Result<T> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().and_then(|rt| rt.block_on(f))
}

/// `--status`: one JSON line, `{"running", "startAtSignIn"}`; always 0.
fn status(args: &Args, home: &Home) -> ExitCode {
    let running = block_on(instance::send(home, instance::Request::Ping)).unwrap_or(false);
    let sign_in = std::env::current_exe().ok().and_then(|exe| autostart::for_this_system(&exe, args.home.as_deref())).map(|a| a.enabled());
    println!("{}", serde_json::json!({"running": running, "startAtSignIn": sign_in}));
    ExitCode::SUCCESS
}

/// `--quit`: 0 whether or not a tray was running, 1 if it did not quit.
fn quit(home: &Home) -> ExitCode {
    match block_on(instance::quit(home, Duration::from_secs(10))) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("portos-tray: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--start-at-sign-in on|off`: 0 when it is set, 1 if it could not be
/// written, 2 where there is no start at sign-in (Linux).
fn start_at_sign_in(args: &Args, home: &Home, on: bool) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("portos-tray: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(autostart) = autostart::for_this_system(&exe, args.home.as_deref()) else {
        eprintln!("portos-tray: start at sign-in is supported on Windows and macOS only");
        return ExitCode::from(2);
    };
    match autostart.set(on) {
        Ok(()) => {
            // A running tray's menu shows the change.
            let _ = block_on(instance::send(home, instance::Request::SignIn));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("portos-tray: cannot change start at sign-in: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    // A daemon the tray starts must not hold its caller's pipes open, or
    // `$out = portos-tray --check` waits until that daemon exits.
    #[cfg(windows)]
    if let Err(e) = portos_ipc_security::disinherit_std_handles() {
        eprintln!("portos-tray: cannot keep the standard handles from children: {e}");
    }
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("portos-tray: {e}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let home = match Home::resolve(args.home.clone()) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("portos-tray: {e}");
            return ExitCode::FAILURE;
        }
    };
    match args.mode {
        Mode::Check { show } => check(&args, &home, show),
        Mode::Quit => quit(&home),
        Mode::StartAtSignIn(on) => start_at_sign_in(&args, &home, on),
        Mode::Status => status(&args, &home),
        Mode::Tray | Mode::Setup | Mode::Choose | Mode::Settings => run_tray(&args, home),
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn run_tray(args: &Args, home: Home) -> ExitCode {
    let cli = match cli(args, &home) {
        Ok(cli) => cli,
        Err(e) => {
            tray::log(&home, &format!("Port OS cannot start: {e}."));
            return ExitCode::FAILURE;
        }
    };
    let request = match args.mode {
        Mode::Setup => instance::Request::Setup,
        Mode::Choose => instance::Request::Choose,
        Mode::Settings => instance::Request::Settings,
        _ => instance::Request::Show,
    };
    let home_for_log = home.clone();
    match tray::run(home, cli, request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tray::log(&home_for_log, &format!("Port OS cannot start: {e}."));
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run_tray(_args: &Args, _home: Home) -> ExitCode {
    eprintln!("portos-tray: the tray is supported on Windows and macOS only (`portos-tray --check` works everywhere)");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Result<Args, String> {
        parse(a.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn arguments() {
        assert_eq!(args(&[]).unwrap(), Args::default());
        let a = args(&["--home", "h", "--check", "--show"]).unwrap();
        assert_eq!((a.home, a.mode), (Some(PathBuf::from("h")), Mode::Check { show: true }));
        assert_eq!(args(&["--check"]).unwrap().mode, Mode::Check { show: false });
        assert_eq!(args(&["--setup"]).unwrap().mode, Mode::Setup);
        assert_eq!(args(&["--choose-agent"]).unwrap().mode, Mode::Choose);
        assert_eq!(args(&["--settings"]).unwrap().mode, Mode::Settings);
        assert_eq!(args(&["--status"]).unwrap().mode, Mode::Status);
        assert!(args(&["--status", "--setup"]).is_err());
        assert_eq!(args(&["--quit"]).unwrap().mode, Mode::Quit);
        assert_eq!(args(&["--start-at-sign-in", "on"]).unwrap().mode, Mode::StartAtSignIn(true));
        assert_eq!(args(&["--start-at-sign-in", "off"]).unwrap().mode, Mode::StartAtSignIn(false));
        assert!(args(&["--start-at-sign-in"]).is_err());
        assert!(args(&["--start-at-sign-in", "yes"]).is_err());
        assert!(args(&["--start-at-sign-in", "on", "--quit"]).is_err());
        assert!(args(&["--quit", "--setup"]).is_err());
        assert!(args(&["--show"]).is_err());
        assert!(args(&["--home"]).is_err());
        assert!(args(&["--quiet"]).is_err());
    }
}
