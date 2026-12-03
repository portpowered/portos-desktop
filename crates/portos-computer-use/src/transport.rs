//! Dialling the daemon's local endpoints: a named pipe on Windows, a Unix
//! domain socket elsewhere (architecture plan §9).
//!
//! This lives here rather than in `portos-runtime` because the computer-use
//! worker and helper binaries dial the broker endpoint and must not depend
//! on the runtime; `portos_runtime::ipc` re-exports it for its own clients.

use std::io;
#[cfg(windows)]
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

/// An accepted or dialled local connection.
pub trait IpcStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> IpcStream for T {}

pub type BoxStream = Box<dyn IpcStream>;

/// Dials an endpoint (pipe name or socket path). `Ok(None)` means nothing
/// is listening there.
pub async fn dial(name: &str) -> io::Result<Option<BoxStream>> {
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        // ERROR_PIPE_BUSY: all instances busy; retry briefly.
        const PIPE_BUSY: i32 = 231;
        for _ in 0..50 {
            match ClientOptions::new().open(name) {
                Ok(client) => return Ok(Some(Box::new(client))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("the pipe stayed busy"))
    }
    #[cfg(unix)]
    {
        match tokio::net::UnixStream::connect(name).await {
            Ok(stream) => Ok(Some(Box::new(stream))),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
