//! Headless Chrome or Edge for tests, driven over the `DevTools` protocol.
//!
//! [`find`] looks for a browser the way the droid's tests need one on a
//! developer's computer and on GitHub's Ubuntu, Windows and macOS runners.
//! [`Browser::launch`] starts it headless with a fake microphone and camera
//! (auto-granted) and a debugging port; [`Browser::page`] attaches to its
//! page as a [`Cdp`] session. Dropping the browser closes it and waits for
//! it to exit.

// A fixture for tests: a browser that cannot start fails the test.
#![allow(clippy::panic)]

use std::ffi::OsString;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::stream::MaybeTlsStream;
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

/// How long the browser has to start and open its debugging port.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one `DevTools` call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a closed browser has to exit before it is killed.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(50);

/// Chrome or Edge: `PORTOS_TEST_BROWSER` (or the older `PORTOS_L3_BROWSER`),
/// else the usual install locations.
#[must_use]
pub fn find() -> Option<PathBuf> {
    for var in ["PORTOS_TEST_BROWSER", "PORTOS_L3_BROWSER"] {
        if let Some(p) = std::env::var_os(var).filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p));
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(dir) = std::env::var_os(var) {
                let dir = PathBuf::from(dir);
                candidates.push(dir.join(r"Google\Chrome\Application\chrome.exe"));
                candidates.push(dir.join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        candidates.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        candidates.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
    } else {
        for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge"] {
            candidates.push(Path::new("/usr/bin").join(name));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// The browser for a test that needs one. With none: in CI (`CI` set) the
/// test fails; elsewhere it is skipped with a note, and this returns `None`.
///
/// # Panics
///
/// In CI, when no browser is found.
#[must_use]
pub fn find_or_skip(test: &str) -> Option<PathBuf> {
    let found = find();
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "{test}: no Chrome or Edge found in CI; set PORTOS_TEST_BROWSER");
        eprintln!("skipped {test}: no Chrome or Edge found; install one or set PORTOS_TEST_BROWSER");
    }
    found
}

/// A headless browser; dropping it closes it.
pub struct Browser {
    child: Option<Child>,
    port: u16,
}

impl Browser {
    /// Starts `exe` headless on `about:blank`, with its profile in `profile`
    /// and its log in `log`, a fake microphone and camera granted without
    /// asking, and `extra` arguments (such as
    /// `--use-file-for-fake-audio-capture=<wav>`).
    ///
    /// # Panics
    ///
    /// When the browser does not start or open its debugging port in time.
    #[must_use]
    pub fn launch(exe: &Path, profile: &Path, log: &Path, extra: &[OsString]) -> Browser {
        std::fs::create_dir_all(profile).unwrap_or_else(|e| panic!("{}: {e}", profile.display()));
        let mut command = Command::new(exe);
        command
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--use-fake-ui-for-media-stream",
                "--use-fake-device-for-media-stream",
                "--autoplay-policy=no-user-gesture-required",
                // WebRTC to a peer on loopback (the fake realtime peer).
                "--allow-loopback-in-peer-connection",
                "--remote-debugging-port=0",
                "--enable-logging=stderr",
                "--v=0",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .args(extra);
        if cfg!(target_os = "linux") {
            // CI containers and Ubuntu 24.04's AppArmor rules leave no user
            // namespaces for Chrome's sandbox.
            command.arg("--no-sandbox");
        }
        let log = std::fs::File::create(log).unwrap_or_else(|e| panic!("{}: {e}", log.display()));
        let child = command
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap_or_else(|e| panic!("cannot start {}: {e}", exe.display()));
        let mut browser = Browser { child: Some(child), port: 0 };
        let active = profile.join("DevToolsActivePort");
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(port) = std::fs::read_to_string(&active).ok().and_then(|t| t.lines().next()?.trim().parse().ok()) {
                browser.port = port;
                break;
            }
            if let Some(child) = browser.child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                panic!("the browser exited at start ({status}); see its log");
            }
            assert!(Instant::now() < deadline, "the browser did not open its debugging port in time");
            std::thread::sleep(POLL);
        }
        browser
    }

    /// A `DevTools` session on the browser itself.
    fn root(&self) -> Result<Cdp, String> {
        let version = http_get(self.port, "/json/version")?;
        let url = version.get("webSocketDebuggerUrl").and_then(Value::as_str).ok_or("no browser debugger URL")?;
        Cdp::connect(url)
    }

    /// A `DevTools` session on the browser's page.
    ///
    /// # Panics
    ///
    /// When the browser has no page or refuses the connection.
    #[must_use]
    pub fn page(&self) -> Cdp {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            let found = http_get(self.port, "/json/list").ok().and_then(|list| {
                list.as_array()?.iter().find(|t| t["type"] == "page").and_then(|t| t["webSocketDebuggerUrl"].as_str().map(str::to_owned))
            });
            if let Some(url) = found {
                return Cdp::connect(&url).unwrap_or_else(|e| panic!("cannot attach to the page: {e}"));
            }
            assert!(Instant::now() < deadline, "the browser has no page");
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        if let Ok(mut root) = self.root() {
            let _ = root.call("Browser.close", json!({}));
        }
        let deadline = Instant::now() + EXIT_TIMEOUT;
        while Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(POLL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// A plain HTTP GET of a `DevTools` JSON endpoint on loopback.
fn http_get(port: u16, path: &str) -> Result<Value, String> {
    use std::io::{Read, Write};
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(CALL_TIMEOUT)).map_err(|e| e.to_string())?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    // Chrome keeps the connection open: read up to the body's length.
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&bytes);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length: Option<usize> = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse().ok());
            if length.is_some_and(|n| body.len() >= n) {
                return serde_json::from_str(body).map_err(|e| format!("{path}: {e}"));
            }
        }
        let n = stream.read(&mut chunk).map_err(|e| format!("{path}: {e}"))?;
        if n == 0 {
            let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            return serde_json::from_str(body).map_err(|e| format!("{path}: {e}"));
        }
        drop(text);
        bytes.extend_from_slice(&chunk[..n]);
    }
}

/// One `DevTools` protocol session (a browser or a page).
pub struct Cdp {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    next: u64,
}

impl Cdp {
    fn connect(url: &str) -> Result<Cdp, String> {
        let (ws, _) = tungstenite::connect(url).map_err(|e| format!("{url}: {e}"))?;
        if let MaybeTlsStream::Plain(stream) = ws.get_ref() {
            stream.set_read_timeout(Some(CALL_TIMEOUT)).map_err(|e| e.to_string())?;
        }
        Ok(Cdp { ws, next: 0 })
    }

    /// Calls `method` and returns its result; events that arrive meanwhile
    /// are skipped.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let request = json!({"id": id, "method": method, "params": params}).to_string();
        self.ws.send(Message::text(request)).map_err(|e| format!("{method}: {e}"))?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        while Instant::now() < deadline {
            let message = self.ws.read().map_err(|e| format!("{method}: {e}"))?;
            let Message::Text(text) = message else { continue };
            let Ok(reply) = serde_json::from_str::<Value>(text.as_str()) else { continue };
            if reply["id"] != id {
                continue;
            }
            if let Some(error) = reply.get("error") {
                return Err(format!("{method}: {error}"));
            }
            return Ok(reply["result"].clone());
        }
        Err(format!("{method}: no reply in time"))
    }

    /// Evaluates `expression` in the page (awaiting a promise) and returns
    /// its value as JSON.
    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "awaitPromise": true}))?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(format!("{expression}: {exception}"));
        }
        Ok(result["result"]["value"].clone())
    }

    /// Runs `script` in every document the page loads from now on, before
    /// the document's own scripts, then loads `url`.
    pub fn open_with(&mut self, script: &str, url: &str) -> Result<(), String> {
        self.call("Page.enable", json!({}))?;
        self.call("Page.addScriptToEvaluateOnNewDocument", json!({"source": script}))?;
        self.call("Page.navigate", json!({"url": url}))?;
        Ok(())
    }
}
