//! `portos-fake-window <url> [--data <dir>] [--camera]`: a stand-in for the
//! agent's `portos-avatar` window, for the plugin's tests. It writes where
//! the real window's webview would keep its data, and exits:
//!
//! - its arguments, as a JSON array, to `args.json` in the `--data` folder;
//! - without `--data`, to `<exe>.WebView2/args.json` beside its own
//!   executable, where `WebView2` creates its user data folder by default.
//!
//! So a test can check both that the window was given a data folder and that
//! nothing was written beside the window executable.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = args.iter().position(|a| a == "--data").and_then(|i| args.get(i + 1)).map(PathBuf::from).or_else(|| {
        let exe = std::env::current_exe().ok()?;
        let mut name = exe.file_name()?.to_os_string();
        name.push(".WebView2");
        Some(exe.with_file_name(name))
    });
    let Some(data) = data else {
        eprintln!("portos-fake-window: no data folder");
        return ExitCode::FAILURE;
    };
    let written = std::fs::create_dir_all(&data).and_then(|()| {
        let json = serde_json::to_string(&args).map_err(std::io::Error::other)?;
        std::fs::write(data.join("args.json"), json)
    });
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("portos-fake-window: {}: {e}", data.display());
            ExitCode::FAILURE
        }
    }
}
