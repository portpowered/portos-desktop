//! `portos service install|uninstall` (architecture plan §11a): registers
//! this binary as a per-user service, so a home started from the CLI keeps
//! running across logins without the installer. systemd `--user` on Linux,
//! a launchd `LaunchAgent` on macOS. The Windows service (SCM) arrives with
//! the installer, which owns its registration.
//!
//! The definitions are pure functions of their inputs, so every platform's
//! is tested everywhere; only `install` and `uninstall` touch the system.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The systemd unit name and the launchd label.
pub const SYSTEMD_UNIT: &str = "portos.service";
pub const LAUNCHD_LABEL: &str = "com.portoperatingsystem.portos";

/// A per-user service: where its definition goes, what it says, and the
/// commands that load and unload it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub path: PathBuf,
    pub contents: String,
    pub load: Vec<Vec<String>>,
    pub unload: Vec<Vec<String>>,
    /// Shown after installing.
    pub note: Option<&'static str>,
}

/// Where the user's files are, for [`definition`].
#[derive(Debug, Clone)]
pub struct UserDirs {
    /// `$HOME`.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`, when set (Linux).
    pub config_home: Option<PathBuf>,
    /// The numeric user ID (macOS `launchctl` domain).
    pub uid: Option<String>,
}

impl UserDirs {
    pub fn current() -> Result<Self, String> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).ok_or("HOME is not set")?;
        let config_home = std::env::var_os("XDG_CONFIG_HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
        let uid = if cfg!(target_os = "macos") {
            let o = Command::new("id").arg("-u").output().map_err(|e| format!("cannot run `id -u`: {e}"))?;
            Some(String::from_utf8_lossy(&o.stdout).trim().to_owned()).filter(|u| !u.is_empty() && u.bytes().all(|b| b.is_ascii_digit()))
        } else {
            None
        };
        Ok(Self { home, config_home, uid })
    }
}

/// The per-user service definition on `os` (`std::env::consts::OS`) that
/// runs `exe daemon --home <portos_home>`.
pub fn definition(os: &str, exe: &Path, portos_home: &Path, dirs: &UserDirs) -> Result<Definition, String> {
    for (what, p) in [("the portos executable", exe), ("the Port OS home", portos_home)] {
        let s = p.to_str().ok_or_else(|| format!("{what} path is not valid UTF-8: {}", p.display()))?;
        // Checked for the target OS, so every definition is testable anywhere.
        let absolute = if os == "windows" { p.is_absolute() } else { s.starts_with('/') };
        if !absolute || s.chars().any(char::is_control) {
            return Err(format!("{what} path must be absolute with no control characters: {s:?}"));
        }
    }
    let (exe, home) = (exe.to_str().unwrap_or_default(), portos_home.to_str().unwrap_or_default());
    match os {
        "linux" => {
            let dir = dirs.config_home.clone().unwrap_or_else(|| dirs.home.join(".config")).join("systemd").join("user");
            let systemctl = |args: &[&str]| {
                std::iter::once("systemctl").chain(std::iter::once("--user")).chain(args.iter().copied()).map(str::to_owned).collect()
            };
            Ok(Definition {
                path: dir.join(SYSTEMD_UNIT),
                contents: systemd_unit(exe, home),
                load: vec![systemctl(&["daemon-reload"]), systemctl(&["enable", "--now", SYSTEMD_UNIT])],
                unload: vec![systemctl(&["disable", "--now", SYSTEMD_UNIT])],
                note: Some(
                    "A user service runs while you are logged in. To start it at boot without logging in, run `loginctl enable-linger`.",
                ),
            })
        }
        "macos" => {
            let uid = dirs.uid.as_deref().ok_or("cannot find your user ID")?;
            let path = dirs.home.join("Library").join("LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist"));
            let path_str = path.to_str().ok_or("the LaunchAgents path is not valid UTF-8")?.to_owned();
            Ok(Definition {
                contents: launchd_plist(exe, home),
                load: vec![vec!["launchctl".into(), "bootstrap".into(), format!("gui/{uid}"), path_str]],
                unload: vec![vec!["launchctl".into(), "bootout".into(), format!("gui/{uid}/{LAUNCHD_LABEL}")]],
                path,
                note: None,
            })
        }
        "windows" => {
            Err("the Windows service is registered by the Port OS installer (M4); until then, run `portos daemon` in a terminal".into())
        }
        other => Err(format!("no per-user service manager is supported on {other}")),
    }
}

/// systemd quoting: double quotes with `\` and `"` escaped, and `%` and `$`
/// doubled so they are not specifiers or variables.
fn systemd_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    format!("\"{escaped}\"")
}

fn systemd_unit(exe: &str, home: &str) -> String {
    format!(
        "# Written by `portos service install`; remove with `portos service uninstall`.\n\
         [Unit]\n\
         Description=Port OS daemon\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={} daemon --home {}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         TimeoutStopSec=30\n\
         NoNewPrivileges=true\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quote(exe),
        systemd_quote(home)
    )
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// launchd has no journal: stdout and stderr go to `<home>/logs/daemon.log`.
fn launchd_plist(exe: &str, home: &str) -> String {
    let log = xml(&format!("{}/logs/daemon.log", home.trim_end_matches('/')));
    let args = [exe, "daemon", "--home", home].iter().fold(String::new(), |mut out, a| {
        out.push_str("\n    <string>");
        out.push_str(&xml(a));
        out.push_str("</string>");
        out
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Written by `portos service install`; remove with `portos service uninstall`. -->\n\
         <plist version=\"1.0\">\n\
         <dict>\n  \
           <key>Label</key>\n  <string>{LAUNCHD_LABEL}</string>\n  \
           <key>ProgramArguments</key>\n  <array>{args}\n  </array>\n  \
           <key>RunAtLoad</key>\n  <true/>\n  \
           <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n  \
           <key>ProcessType</key>\n  <string>Background</string>\n  \
           <key>StandardOutPath</key>\n  <string>{log}</string>\n  \
           <key>StandardErrorPath</key>\n  <string>{log}</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// Runs one command; its stderr becomes the error.
pub fn run(command: &[String]) -> Result<(), String> {
    let (program, args) = command.split_first().ok_or("empty command")?;
    let o = Command::new(program).args(args).output().map_err(|e| format!("cannot run `{program}`: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("`{}` failed: {}", command.join(" "), String::from_utf8_lossy(&o.stderr).trim())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> UserDirs {
        UserDirs { home: PathBuf::from("/home/ada"), config_home: None, uid: Some("501".into()) }
    }

    #[test]
    fn the_systemd_user_unit_runs_this_binary_on_this_home() {
        let d = definition("linux", Path::new("/opt/portos/bin/portos"), Path::new("/home/ada/.local/share/portos"), &dirs()).unwrap();
        assert_eq!(d.path, Path::new("/home/ada/.config/systemd/user/portos.service"));
        assert!(
            d.contents.contains("ExecStart=\"/opt/portos/bin/portos\" daemon --home \"/home/ada/.local/share/portos\"\n"),
            "{}",
            d.contents
        );
        assert!(d.contents.contains("Restart=on-failure") && d.contents.contains("WantedBy=default.target"));
        assert_eq!(d.load.last().unwrap(), &["systemctl", "--user", "enable", "--now", "portos.service"]);
        assert_eq!(d.unload, [["systemctl", "--user", "disable", "--now", "portos.service"]]);

        let custom = UserDirs { config_home: Some(PathBuf::from("/cfg")), ..dirs() };
        assert_eq!(
            definition("linux", Path::new("/p"), Path::new("/h"), &custom).unwrap().path,
            Path::new("/cfg/systemd/user/portos.service")
        );
    }

    #[test]
    fn paths_are_quoted_so_they_stay_one_argument() {
        let d = definition("linux", Path::new("/opt/my apps/portos"), Path::new("/home/ada/50% \"$HOME\"\\x"), &dirs()).unwrap();
        assert!(d.contents.contains(r#"ExecStart="/opt/my apps/portos" daemon --home "/home/ada/50%% \"$$HOME\"\\x""#), "{}", d.contents);
        let d = definition("macos", Path::new("/Applications/Port OS/portos"), Path::new("/Users/ada/<a&b>"), &dirs()).unwrap();
        assert!(d.contents.contains("<string>/Applications/Port OS/portos</string>"));
        assert!(d.contents.contains("<string>/Users/ada/&lt;a&amp;b&gt;</string>"), "{}", d.contents);
    }

    #[test]
    fn the_launch_agent_loads_in_the_users_gui_domain() {
        let d =
            definition("macos", Path::new("/usr/local/bin/portos"), Path::new("/Users/ada/Library/Application Support/portos"), &dirs())
                .unwrap();
        assert_eq!(d.path, Path::new("/home/ada/Library/LaunchAgents/com.portoperatingsystem.portos.plist"));
        assert!(d.contents.contains("<key>Label</key>\n  <string>com.portoperatingsystem.portos</string>"));
        assert!(d.contents.contains("<string>daemon</string>\n    <string>--home</string>"));
        assert_eq!(d.load[0][..3], ["launchctl", "bootstrap", "gui/501"]);
        assert_eq!(d.unload, [["launchctl", "bootout", "gui/501/com.portoperatingsystem.portos"]]);
        let log = "<string>/Users/ada/Library/Application Support/portos/logs/daemon.log</string>";
        assert!(d.contents.contains(&format!("<key>StandardErrorPath</key>\n  {log}")), "{}", d.contents);
    }

    #[test]
    fn unsupported_platforms_and_unsafe_paths_are_refused() {
        assert!(definition("windows", Path::new("C:\\portos.exe"), Path::new("C:\\h"), &dirs()).unwrap_err().contains("installer"));
        assert!(definition("freebsd", Path::new("/p"), Path::new("/h"), &dirs()).is_err());
        assert!(definition("linux", Path::new("portos"), Path::new("/h"), &dirs()).unwrap_err().contains("absolute"));
        assert!(definition("linux", Path::new("/p"), Path::new("/h\nExecStartPre=/bin/evil"), &dirs()).unwrap_err().contains("control"));
        assert!(definition("macos", Path::new("/p"), Path::new("/h"), &UserDirs { uid: None, ..dirs() }).is_err());
    }
}
