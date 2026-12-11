//! "Start at sign-in": the tray starts when the user signs in.
//!
//! - Windows: the `PortOS` value under
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, the same value
//!   the MSI writes, so the menu's checkbox and the installer agree.
//! - macOS: a launch agent, `~/Library/LaunchAgents/com.portoperatingsystem.portos-tray.plist`.
//!
//! Both are per-user: nothing needs administrator rights. The registry and
//! the file system are behind traits so tests use fakes and never touch the
//! real Run key or `LaunchAgents` folder.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The Run key and the value name (the MSI writes the same).
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "PortOS";
/// The launch agent's label and file name.
pub const LAUNCH_AGENT_LABEL: &str = "com.portoperatingsystem.portos-tray";

/// The per-user registry, as far as the tray uses it.
pub trait Registry {
    fn get(&self, key: &str, name: &str) -> io::Result<Option<String>>;
    fn set(&self, key: &str, name: &str, data: &str) -> io::Result<()>;
    fn delete(&self, key: &str, name: &str) -> io::Result<()>;
}

/// The registry through `reg.exe`, which every Windows has (the workspace
/// forbids `unsafe`, and the registry API is only reachable through it).
#[derive(Debug, Default)]
pub struct RegExe;

fn reg(args: &[&str]) -> io::Result<std::process::Output> {
    let mut c = Command::new("reg");
    c.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.output()
}

/// The data of `name` in `reg query` output: `    PortOS    REG_SZ    "C:\..."`.
fn parse_query(stdout: &str, name: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix(name)?;
        let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
        let (_, data) = rest.split_once(char::is_whitespace)?;
        Some(data.trim().to_owned())
    })
}

impl Registry for RegExe {
    fn get(&self, key: &str, name: &str) -> io::Result<Option<String>> {
        let o = reg(&["query", key, "/v", name])?;
        // `reg query` exits 1 when the value does not exist.
        Ok(if o.status.success() { parse_query(&String::from_utf8_lossy(&o.stdout), name) } else { None })
    }

    fn set(&self, key: &str, name: &str, data: &str) -> io::Result<()> {
        let o = reg(&["add", key, "/v", name, "/t", "REG_SZ", "/d", data, "/f"])?;
        if o.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&o.stderr).trim().to_owned())) }
    }

    fn delete(&self, key: &str, name: &str) -> io::Result<()> {
        if self.get(key, name)?.is_none() {
            return Ok(());
        }
        let o = reg(&["delete", key, "/v", name, "/f"])?;
        if o.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&o.stderr).trim().to_owned())) }
    }
}

/// Files, as far as the launch agent needs them.
pub trait Files {
    fn exists(&self, path: &Path) -> bool;
    fn write(&self, path: &Path, contents: &str) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
}

#[derive(Debug, Default)]
pub struct RealFiles;

impl Files for RealFiles {
    fn exists(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn write(&self, path: &Path, contents: &str) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, contents)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

/// Where the tray starts from at sign-in, and how.
pub enum Autostart {
    RunKey { registry: Box<dyn Registry>, command: String },
    LaunchAgent { files: Box<dyn Files>, path: PathBuf, plist: String },
}

impl Autostart {
    /// Whether the tray starts at sign-in now. Any `PortOS` Run value
    /// counts, whoever wrote it.
    #[must_use]
    pub fn enabled(&self) -> bool {
        match self {
            Self::RunKey { registry, .. } => registry.get(RUN_KEY, RUN_VALUE).ok().flatten().is_some_and(|d| !d.is_empty()),
            Self::LaunchAgent { files, path, .. } => files.exists(path),
        }
    }

    /// Turns starting at sign-in on or off. Takes effect at the next
    /// sign-in; the running tray is unaffected.
    pub fn set(&self, on: bool) -> io::Result<()> {
        match (self, on) {
            (Self::RunKey { registry, command }, true) => registry.set(RUN_KEY, RUN_VALUE, command),
            (Self::RunKey { registry, .. }, false) => registry.delete(RUN_KEY, RUN_VALUE),
            (Self::LaunchAgent { files, path, plist }, true) => files.write(path, plist),
            (Self::LaunchAgent { files, path, .. }, false) => files.remove(path),
        }
    }
}

/// The Run value: the quoted exe, and `--home` when the tray was given one.
#[must_use]
pub fn run_command(exe: &Path, home_arg: Option<&Path>) -> String {
    let mut command = format!("\"{}\"", exe.display());
    if let Some(home) = home_arg {
        // A trailing backslash would escape the closing quote.
        let home = home.display().to_string();
        let _ = write!(command, " --home \"{}\"", home.trim_end_matches('\\'));
    }
    command
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// The launch agent: run the tray once at sign-in, in the user's GUI session.
#[must_use]
pub fn launch_agent_plist(exe: &Path, home_arg: Option<&Path>) -> String {
    let mut args = vec![exe.display().to_string()];
    if let Some(home) = home_arg {
        args.extend(["--home".to_owned(), home.display().to_string()]);
    }
    let args = args.iter().fold(String::new(), |mut out, a| {
        out.push_str("\n    <string>");
        out.push_str(&xml(a));
        out.push_str("</string>");
        out
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Written by Port OS's \"Start at sign-in\"; unticking it removes this file. -->\n\
         <plist version=\"1.0\">\n\
         <dict>\n  \
           <key>Label</key>\n  <string>{LAUNCH_AGENT_LABEL}</string>\n  \
           <key>ProgramArguments</key>\n  <array>{args}\n  </array>\n  \
           <key>RunAtLoad</key>\n  <true/>\n  \
           <key>LimitLoadToSessionType</key>\n  <string>Aqua</string>\n  \
           <key>ProcessType</key>\n  <string>Interactive</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// The launch agent's path under a user's home folder.
#[must_use]
pub fn launch_agent_path(user_home: &Path) -> PathBuf {
    user_home.join("Library").join("LaunchAgents").join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

/// This system's autostart for the tray at `exe`, if it has one.
#[must_use]
pub fn for_this_system(exe: &Path, home_arg: Option<&Path>) -> Option<Autostart> {
    if cfg!(windows) {
        Some(Autostart::RunKey { registry: Box::new(RegExe), command: run_command(exe, home_arg) })
    } else if cfg!(target_os = "macos") {
        let user_home = PathBuf::from(std::env::var_os("HOME")?);
        Some(Autostart::LaunchAgent {
            files: Box::new(RealFiles),
            path: launch_agent_path(&user_home),
            plist: launch_agent_plist(exe, home_arg),
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;

    #[derive(Default, Clone)]
    struct FakeRegistry(Rc<RefCell<BTreeMap<(String, String), String>>>);

    impl Registry for FakeRegistry {
        fn get(&self, key: &str, name: &str) -> io::Result<Option<String>> {
            Ok(self.0.borrow().get(&(key.to_owned(), name.to_owned())).cloned())
        }
        fn set(&self, key: &str, name: &str, data: &str) -> io::Result<()> {
            self.0.borrow_mut().insert((key.to_owned(), name.to_owned()), data.to_owned());
            Ok(())
        }
        fn delete(&self, key: &str, name: &str) -> io::Result<()> {
            self.0.borrow_mut().remove(&(key.to_owned(), name.to_owned()));
            Ok(())
        }
    }

    #[derive(Default, Clone)]
    struct FakeFiles(Rc<RefCell<BTreeMap<PathBuf, String>>>);

    impl Files for FakeFiles {
        fn exists(&self, path: &Path) -> bool {
            self.0.borrow().contains_key(path)
        }
        fn write(&self, path: &Path, contents: &str) -> io::Result<()> {
            self.0.borrow_mut().insert(path.to_owned(), contents.to_owned());
            Ok(())
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.0.borrow_mut().remove(path);
            Ok(())
        }
    }

    #[test]
    fn the_run_key_holds_the_quoted_tray() {
        let registry = FakeRegistry::default();
        let exe = Path::new(r"C:\Users\ada\AppData\Local\Programs\PortOS\portos-tray.exe");
        let a = Autostart::RunKey { registry: Box::new(registry.clone()), command: run_command(exe, None) };
        assert!(!a.enabled());
        a.set(true).unwrap();
        assert!(a.enabled());
        let data = registry.get(RUN_KEY, RUN_VALUE).unwrap().unwrap();
        assert_eq!(data, r#""C:\Users\ada\AppData\Local\Programs\PortOS\portos-tray.exe""#);
        a.set(false).unwrap();
        assert!(!a.enabled());
        assert_eq!(registry.get(RUN_KEY, RUN_VALUE).unwrap(), None);
        // Off again is fine.
        a.set(false).unwrap();
    }

    #[test]
    fn a_run_value_the_installer_wrote_counts_as_on() {
        let registry = FakeRegistry::default();
        registry.set(RUN_KEY, RUN_VALUE, r#""D:\elsewhere\portos-tray.exe""#).unwrap();
        let a = Autostart::RunKey { registry: Box::new(registry), command: String::new() };
        assert!(a.enabled());
    }

    #[test]
    fn an_explicit_home_is_passed_on() {
        assert_eq!(
            run_command(Path::new(r"C:\p\portos-tray.exe"), Some(Path::new(r"D:\home\"))),
            r#""C:\p\portos-tray.exe" --home "D:\home""#
        );
        let plist = launch_agent_plist(Path::new("/Applications/Port OS/portos-tray"), Some(Path::new("/tmp/a&b")));
        assert!(plist.contains(
            "<string>/Applications/Port OS/portos-tray</string>\n    <string>--home</string>\n    <string>/tmp/a&amp;b</string>"
        ));
    }

    #[test]
    fn the_launch_agent_is_a_plist_in_the_users_library() {
        let files = FakeFiles::default();
        let path = launch_agent_path(Path::new("/Users/ada"));
        assert_eq!(path, Path::new("/Users/ada/Library/LaunchAgents/com.portoperatingsystem.portos-tray.plist"));
        let a = Autostart::LaunchAgent {
            files: Box::new(files.clone()),
            path: path.clone(),
            plist: launch_agent_plist(Path::new("/usr/local/bin/portos-tray"), None),
        };
        assert!(!a.enabled());
        a.set(true).unwrap();
        assert!(a.enabled());
        let written = files.0.borrow().get(&path).cloned().unwrap();
        assert!(written.contains("<key>Label</key>\n  <string>com.portoperatingsystem.portos-tray</string>"));
        assert!(written.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(written.contains("<array>\n    <string>/usr/local/bin/portos-tray</string>\n  </array>"));
        a.set(false).unwrap();
        assert!(!a.enabled());
    }

    #[test]
    fn reg_query_output_is_parsed() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    PortOS    REG_SZ    \"C:\\x y\\portos-tray.exe\"\r\n\r\n";
        assert_eq!(parse_query(out, "PortOS").as_deref(), Some("\"C:\\x y\\portos-tray.exe\""));
        assert_eq!(parse_query(out, "Port"), None);
        assert_eq!(parse_query("", "PortOS"), None);
    }
}
