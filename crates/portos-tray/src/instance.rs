//! One tray per user and home. The first tray listens on the home's tray
//! endpoint (a named pipe on Windows, a Unix socket in the home's `state`
//! directory elsewhere; only this user can open either, see
//! `portos_runtime::ipc`). A second launch sends it one line, such as
//! `show`, reads `ok` and exits.
//!
//! The first tray holds `state/tray.lock` for as long as it runs, and only
//! the holder listens. Two trays started at once cannot both listen: on
//! macOS binding the socket replaces an existing socket file, so without
//! the lock the second would take over the first's endpoint.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use portos_config::Home;
use portos_runtime::ipc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

/// What a second launch asks of the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Open the droid's face (a plain second launch, or the Start-menu
    /// shortcut while the tray runs).
    Show,
    /// Open the setup page (`--setup`).
    Setup,
    /// Open Choose agent, the setup page's agents (`--choose-agent`).
    Choose,
    /// Open the Droid settings window (`--settings`).
    Settings,
    /// Start at sign-in changed (`--start-at-sign-in on|off`): show it in
    /// the menu.
    SignIn,
    /// Nothing: whether a tray runs (`--status`).
    Ping,
    /// Quit, as the menu's Quit does (`--quit`; the installer's, before it
    /// changes files).
    Quit,
}

impl Request {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Setup => "setup",
            Self::Choose => "choose",
            Self::Settings => "settings",
            Self::SignIn => "sign-in",
            Self::Ping => "ping",
            Self::Quit => "quit",
        }
    }

    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        match line.trim() {
            "show" => Some(Self::Show),
            "setup" => Some(Self::Setup),
            "choose" => Some(Self::Choose),
            "settings" => Some(Self::Settings),
            "sign-in" => Some(Self::SignIn),
            "ping" => Some(Self::Ping),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

/// How long either side waits on the other.
const TIMEOUT: Duration = Duration::from_secs(5);
/// A request line is short; anything longer is refused.
const MAX_LINE: u64 = 64;

/// Hands `request` to the tray already running for `home`. `Ok(false)`
/// when none is running.
pub async fn send(home: &Home, request: Request) -> io::Result<bool> {
    // The endpoint's name comes from the home's canonical path (Windows),
    // which needs the home to exist; the listener creates it too.
    std::fs::create_dir_all(home.state_dir())?;
    let Some(stream) = ipc::dial(&ipc::tray_endpoint(home)).await? else { return Ok(false) };
    let (r, mut w) = tokio::io::split(stream);
    let exchange = async {
        w.write_all(format!("{}\n", request.as_str()).as_bytes()).await?;
        w.flush().await?;
        let mut answer = String::new();
        BufReader::new(r.take(MAX_LINE)).read_line(&mut answer).await?;
        Ok::<_, io::Error>(answer)
    };
    match tokio::time::timeout(TIMEOUT, exchange).await {
        Ok(Ok(answer)) if answer.trim() == "ok" => Ok(true),
        Ok(Ok(answer)) => Err(io::Error::other(format!("the running tray answered {:?}", answer.trim()))),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "the running tray did not answer")),
    }
}

/// Hands `request` to the tray that holds the lock for `home` (one started
/// at the same moment may not listen yet), trying until `within` is up.
/// `Ok(false)` when no tray took it.
pub async fn hand_over(home: &Home, request: Request, within: Duration) -> io::Result<bool> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if send(home, request).await? {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Asks the tray running for `home`, if any, to quit, and waits up to
/// `within` until it has gone. `Ok(false)` when none was running.
pub async fn quit(home: &Home, within: Duration) -> io::Result<bool> {
    if !send(home, Request::Quit).await? {
        return Ok(false);
    }
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if ipc::dial(&ipc::tray_endpoint(home)).await?.is_none() {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "the running tray did not quit"))
}

/// Being the tray for a home: the lock, held until this is dropped.
#[derive(Debug)]
pub struct Owner {
    _lock: File,
}

/// Becomes the tray for `home`: takes its lock, then every request a later
/// launch sends goes to `on_request` until `stop` is cancelled. Fails with
/// `AddrInUse` when another tray holds the lock, or when the endpoint cannot
/// be created. Keep the [`Owner`] for as long as the tray runs.
pub fn listen(home: &Home, on_request: impl Fn(Request) + Send + Sync + 'static, stop: CancellationToken) -> io::Result<Owner> {
    std::fs::create_dir_all(home.state_dir())?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(home.state_dir().join("tray.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(io::Error::new(io::ErrorKind::AddrInUse, "another tray runs for this home")),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let on_request = Arc::new(on_request);
    let on_connection: ipc::OnConnection = Arc::new(move |stream, peer| {
        if !peer.is_owner_or_root() {
            return;
        }
        let on_request = Arc::clone(&on_request);
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(stream);
            let mut line = String::new();
            let mut reader = BufReader::new(r.take(MAX_LINE));
            let read = reader.read_line(&mut line);
            if !matches!(tokio::time::timeout(TIMEOUT, read).await, Ok(Ok(_))) {
                return;
            }
            let answer = match Request::parse(&line) {
                Some(request) => {
                    on_request(request);
                    "ok\n"
                }
                None => "unknown\n",
            };
            let _ = w.write_all(answer.as_bytes()).await;
            let _ = w.flush().await;
        });
    });
    ipc::listen(&ipc::tray_endpoint(home), on_connection, stop)?;
    Ok(Owner { _lock: lock })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn requests_are_one_word_lines() {
        for r in [Request::Show, Request::Setup, Request::Choose, Request::Settings, Request::SignIn, Request::Ping, Request::Quit] {
            assert_eq!(Request::parse(&format!("{}\n", r.as_str())), Some(r));
        }
        assert_eq!(Request::parse("exit"), None);
        assert_eq!(Request::parse(""), None);
    }

    #[tokio::test]
    async fn a_second_launch_hands_its_request_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        // No tray yet: nothing takes the request.
        assert!(!send(&home, Request::Show).await.unwrap());

        let got = Arc::new(Mutex::new(Vec::new()));
        let stop = CancellationToken::new();
        let seen = Arc::clone(&got);
        let _owner = listen(&home, move |r| seen.lock().unwrap().push(r), stop.clone()).unwrap();
        assert!(send(&home, Request::Show).await.unwrap());
        assert!(send(&home, Request::Setup).await.unwrap());
        assert!(send(&home, Request::Choose).await.unwrap());
        assert_eq!(*got.lock().unwrap(), [Request::Show, Request::Setup, Request::Choose]);
        // Nothing to quit in another home; here the tray gets `quit` (and,
        // as this one does not stop listening, quitting times out).
        assert!(!quit(&Home::new(dir.path().join("none")), Duration::from_secs(1)).await.unwrap());
        assert!(quit(&home, Duration::from_millis(300)).await.is_err());
        assert_eq!(got.lock().unwrap().last(), Some(&Request::Quit));

        // Another home has its own tray.
        let other = Home::new(dir.path().join("other"));
        assert!(!send(&other, Request::Show).await.unwrap());
        stop.cancel();
    }

    #[tokio::test]
    async fn only_one_tray_listens_per_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        let stop = CancellationToken::new();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&got);
        let first = listen(&home, move |r| seen.lock().unwrap().push(r), stop.clone()).unwrap();
        // A second tray, as if started at the same moment, is refused and
        // leaves the first's endpoint alone (on macOS binding would replace
        // the socket file).
        let second = listen(&home, |_| panic!("the second tray got a request"), stop.clone());
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::AddrInUse);
        assert!(hand_over(&home, Request::Show, Duration::from_secs(5)).await.unwrap());
        assert_eq!(*got.lock().unwrap(), [Request::Show]);

        // Once the first has gone, the next tray takes over.
        stop.cancel();
        drop(first);
        let stop = CancellationToken::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let _next = loop {
            match listen(&home, |_| {}, stop.clone()) {
                Ok(owner) => break owner,
                // The first's pipe instance (Windows) closes as its task ends.
                Err(e) if std::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = e;
                }
                Err(e) => panic!("the next tray could not listen: {e}"),
            }
        };
        stop.cancel();
    }
}
