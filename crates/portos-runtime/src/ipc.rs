//! Local IPC transport for the daemon (architecture plan §9): a named pipe
//! on Windows and a Unix domain socket elsewhere, one per home. Each
//! connection is a JSON-RPC peer serving the [`LocalApi`].
//!
//! Interim security: the Unix socket is created `0600` in the private state
//! directory; the Windows pipe rejects remote clients and uses the default
//! DACL (owner, SYSTEM and administrators get write access). Peer identity
//! and role checks land with the installed service (M4).

#[cfg(windows)]
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use portos_config::Home;
use portos_jsonrpc::{Limits, NoopHandler, Peer};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::api::LocalApi;

/// The IPC endpoint for a home: a pipe name or a socket path.
#[must_use]
pub fn endpoint(home: &Home) -> String {
    #[cfg(windows)]
    {
        let root = home.root().canonicalize().unwrap_or_else(|_| home.root().to_path_buf());
        let key = root.display().to_string().to_lowercase();
        let digest = Sha256::digest(key.as_bytes());
        let hex = digest.iter().take(8).fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        format!(r"\\.\pipe\portos-{hex}")
    }
    #[cfg(not(windows))]
    {
        let _ = Sha256::digest(b"");
        home.state_dir().join("portos.sock").display().to_string()
    }
}

/// Binds the endpoint and serves connections until `stop` is cancelled.
/// Binding happens before returning, so a failure is reported immediately.
pub fn serve(home: &Home, api: LocalApi, stop: CancellationToken) -> io::Result<JoinHandle<()>> {
    let name = endpoint(home);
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
                        let (r, w) = tokio::io::split(connected);
                        spawn_connection(r, w, api.clone(), stop.clone());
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
                            let (r, w) = stream.into_split();
                            spawn_connection(r, w, api.clone(), stop.clone());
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

fn spawn_connection<R, W>(r: R, w: W, api: LocalApi, stop: CancellationToken)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let peer = Peer::spawn(r, w, "daemon", Arc::new(api), Limits::default());
    tokio::spawn(async move {
        tokio::select! {
            () = peer.closed() => {}
            () = stop.cancelled() => {}
        }
        peer.close().await;
    });
}

/// Connects to the daemon for a home. `Ok(None)` means no daemon is running.
pub async fn connect(home: &Home) -> io::Result<Option<Peer>> {
    let name = endpoint(home);
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        // ERROR_PIPE_BUSY: all instances busy; retry briefly.
        const PIPE_BUSY: i32 = 231;
        for _ in 0..50 {
            match ClientOptions::new().open(&name) {
                Ok(client) => {
                    let (r, w) = tokio::io::split(client);
                    return Ok(Some(Peer::spawn(r, w, "client", Arc::new(NoopHandler), Limits::default())));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("daemon pipe stayed busy"))
    }
    #[cfg(unix)]
    {
        let _ = Duration::ZERO;
        match tokio::net::UnixStream::connect(&name).await {
            Ok(stream) => {
                let (r, w) = stream.into_split();
                Ok(Some(Peer::spawn(r, w, "client", Arc::new(NoopHandler), Limits::default())))
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
