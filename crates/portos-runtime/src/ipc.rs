//! Local IPC transport for the daemon (architecture plan §9): a named pipe
//! on Windows and a Unix domain socket elsewhere, one per home and purpose.
//! The local API endpoint serves the [`LocalApi`]; the computer-use broker
//! endpoint ([`crate::broker`]) serves the user-session broker.
//!
//! Interim security: the Unix socket is created `0600` in the private state
//! directory; the Windows pipe rejects remote clients and uses the default
//! DACL (owner, SYSTEM and administrators get write access). Each accepted
//! connection carries what the transport knows about the peer
//! ([`PeerInfo`]); peer identity and role checks built on it land with the
//! installed service (M4).

#[cfg(windows)]
use std::fmt::Write as _;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portos_config::Home;
use portos_jsonrpc::{Limits, NoopHandler, Peer};
use sha2::{Digest, Sha256};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::api::LocalApi;

pub use portos_computer_use::transport::{BoxStream, IpcStream, dial};

/// What the transport knows about the connecting process. Unix sockets
/// report the peer's uid and pid (`SO_PEERCRED`/`getpeereid`); the Windows
/// pipe reports nothing yet, because the client identity needs Win32 calls
/// this workspace does not make (no `unsafe`, no Windows API crate).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerInfo {
    pub uid: Option<u32>,
    pub pid: Option<u32>,
}

/// Called for each accepted connection.
pub type OnConnection = Arc<dyn Fn(BoxStream, PeerInfo) + Send + Sync>;

fn pipe_name(home: &Home, suffix: &str) -> String {
    #[cfg(windows)]
    {
        let root = home.root().canonicalize().unwrap_or_else(|_| home.root().to_path_buf());
        let key = root.display().to_string().to_lowercase();
        let digest = Sha256::digest(key.as_bytes());
        let hex = digest.iter().take(8).fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        format!(r"\\.\pipe\portos-{hex}{suffix}")
    }
    #[cfg(not(windows))]
    {
        let _ = Sha256::digest(b"");
        let file = if suffix.is_empty() { "portos.sock".to_owned() } else { format!("portos{suffix}.sock") };
        home.state_dir().join(file).display().to_string()
    }
}

/// The local API endpoint for a home: a pipe name or a socket path.
#[must_use]
pub fn endpoint(home: &Home) -> String {
    pipe_name(home, "")
}

/// The computer-use broker endpoint for a home.
#[must_use]
pub fn broker_endpoint(home: &Home) -> String {
    pipe_name(home, "-broker")
}

/// Binds `name` and hands every accepted connection to `on_connection` until
/// `stop` is cancelled. Binding happens before returning, so a failure is
/// reported immediately.
pub fn listen(name: &str, on_connection: OnConnection, stop: CancellationToken) -> io::Result<JoinHandle<()>> {
    let name = name.to_owned();
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let mut server = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&name)?;
        Ok(tokio::spawn(async move {
            loop {
                tokio::select! {
                    r = server.connect() => {
                        if let Err(e) = r {
                            tracing::warn!(error = %e, "ipc accept failed");
                            continue;
                        }
                        let next = match ServerOptions::new().reject_remote_clients(true).create(&name) {
                            Ok(s) => s,
                            Err(e) => {
                                tracing::error!(error = %e, "cannot create next pipe instance; ipc stopped");
                                break;
                            }
                        };
                        let connected = std::mem::replace(&mut server, next);
                        on_connection(Box::new(connected), PeerInfo::default());
                    }
                    () = stop.cancelled() => break,
                }
            }
        }))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = std::path::PathBuf::from(&name);
        // We hold the home lock, so an existing socket file is stale.
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(tokio::spawn(async move {
            loop {
                tokio::select! {
                    r = listener.accept() => match r {
                        Ok((stream, _)) => {
                            let info = stream
                                .peer_cred()
                                .map(|c| PeerInfo { uid: Some(c.uid()), pid: c.pid().and_then(|p| u32::try_from(p).ok()) })
                                .unwrap_or_default();
                            on_connection(Box::new(stream), info);
                        }
                        Err(e) => tracing::warn!(error = %e, "ipc accept failed"),
                    },
                    () = stop.cancelled() => break,
                }
            }
            let _ = std::fs::remove_file(&path);
        }))
    }
}

/// How long a connection may stay open after `stop` so a reply in flight
/// still goes out. A client hangs up once it has its reply, so this only
/// bounds idle clients.
const STOP_GRACE: Duration = Duration::from_millis(500);

/// Serves the local API until `stop` is cancelled. The returned task ends
/// once every connection has closed and flushed its replies, so the reply
/// to `daemon/stop` reaches the client before the daemon exits.
pub fn serve(home: &Home, api: LocalApi, stop: CancellationToken) -> io::Result<JoinHandle<()>> {
    serve_at(&endpoint(home), api, stop)
}

/// [`serve`] on another endpoint: a pipe name or a socket path, such as the
/// one `portos app-server --listen` names.
pub fn serve_at(name: &str, api: LocalApi, stop: CancellationToken) -> io::Result<JoinHandle<()>> {
    let conn_stop = stop.clone();
    let connections: Arc<Mutex<JoinSet<()>>> = Arc::default();
    let tracked = connections.clone();
    let on_connection: OnConnection = Arc::new(move |stream, _info| {
        let (r, w) = tokio::io::split(stream);
        let peer = Peer::spawn(r, w, "daemon", Arc::new(api.clone()), Limits::default());
        let stop = conn_stop.clone();
        let mut set = lock(&tracked);
        while set.try_join_next().is_some() {}
        set.spawn(async move {
            tokio::select! {
                () = peer.closed() => {}
                // `daemon/stop` cancels `stop` before its reply is queued.
                () = stop.cancelled() => drop(tokio::time::timeout(STOP_GRACE, peer.closed()).await),
            }
            peer.close().await;
        });
    });
    let listener = listen(name, on_connection, stop)?;
    Ok(tokio::spawn(async move {
        let _ = listener.await;
        let mut set = std::mem::take(&mut *lock(&connections));
        while set.join_next().await.is_some() {}
    }))
}

fn lock(set: &Mutex<JoinSet<()>>) -> std::sync::MutexGuard<'_, JoinSet<()>> {
    match set.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// Connects to the daemon for a home. `Ok(None)` means no daemon is running.
pub async fn connect(home: &Home) -> io::Result<Option<Peer>> {
    connect_with(home, Arc::new(NoopHandler)).await
}

/// [`connect`], with `handler` for what the daemon sends unasked, such as
/// `events/event` notifications.
pub async fn connect_with(home: &Home, handler: Arc<dyn portos_jsonrpc::Handler>) -> io::Result<Option<Peer>> {
    Ok(dial(&endpoint(home)).await?.map(|stream| {
        let (r, w) = tokio::io::split(stream);
        Peer::spawn(r, w, "client", handler, Limits::default())
    }))
}
