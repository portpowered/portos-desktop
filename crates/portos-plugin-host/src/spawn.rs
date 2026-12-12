use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use portos_jsonrpc::{Limits, Peer};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::process::{Child, Command};

/// Everything needed to start one worker generation.
#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub instance_id: String,
    pub plugin_id: String,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Extra environment for this worker (no secrets).
    pub env: Vec<(String, String)>,
    /// The instance's private, writable data directory (also the cwd).
    pub data_dir: PathBuf,
    pub limits: Limits,
    pub startup_timeout: Duration,
    pub shutdown_timeout: Duration,
    /// Secret names the manifest declares; `secret/get` for others is denied.
    pub allowed_secrets: Vec<String>,
}

/// The running process behind a worker.
#[allow(clippy::large_enum_variant)] // one per worker
pub enum WorkerProcess {
    Child(Child),
    /// An in-process worker (tests). Closing the peer ends it.
    InMemory(Peer),
}

impl WorkerProcess {
    /// Waits up to `timeout` for exit; kills on timeout. Returns the exit
    /// code when known.
    pub async fn wait_or_kill(&mut self, timeout: Duration) -> Option<i32> {
        match self {
            WorkerProcess::Child(child) => match tokio::time::timeout(timeout, child.wait()).await {
                Ok(Ok(status)) => status.code(),
                Ok(Err(_)) => None,
                Err(_) => {
                    tracing::warn!(pid = child.id(), "worker did not exit in time; killing");
                    let _ = child.kill().await;
                    None
                }
            },
            WorkerProcess::InMemory(peer) => {
                let _ = tokio::time::timeout(timeout, peer.closed()).await;
                peer.close().await;
                Some(0)
            }
        }
    }

    pub async fn kill(&mut self) {
        match self {
            WorkerProcess::Child(child) => {
                let _ = child.kill().await;
            }
            WorkerProcess::InMemory(peer) => peer.close().await,
        }
    }
}

/// The streams and process for a freshly spawned worker.
pub struct WorkerIo {
    pub reader: Box<dyn AsyncRead + Unpin + Send>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send>,
    pub process: WorkerProcess,
}

impl WorkerIo {
    /// Builds an in-memory worker: `serve` receives the worker's ends of a
    /// duplex pipe and must return the worker-side peer.
    pub fn in_memory<F>(serve: F) -> Self
    where
        F: FnOnce(Box<dyn AsyncRead + Unpin + Send>, Box<dyn AsyncWrite + Unpin + Send>) -> Peer,
    {
        let (host_end, worker_end) = tokio::io::duplex(256 * 1024);
        let (hr, hw) = tokio::io::split(host_end);
        let (wr, ww) = tokio::io::split(worker_end);
        let worker_peer = serve(Box::new(wr), Box::new(ww));
        WorkerIo { reader: Box::new(hr), writer: Box::new(hw), process: WorkerProcess::InMemory(worker_peer) }
    }
}

/// Side-effect boundary for starting workers.
pub trait Spawner: Send + Sync + 'static {
    fn spawn(&self, spec: &WorkerSpec) -> io::Result<WorkerIo>;
}

/// Starts real subprocesses with private stdio pipes.
///
/// The environment is cleared except for a minimal allow-list; secrets are
/// never passed in arguments or environment (use `secret/get`). Workers are
/// killed when their handle is dropped.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessSpawner;

const ENV_ALLOW: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "SystemRoot",
    // Windows' own tools need it: without it `taskkill` (WMI) takes about
    // 6 seconds instead of a fraction of one, so the droid's kill of a
    // Codex that did not start gave up before its children were gone.
    "SystemDrive",
    "WINDIR",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "LANG",
    "LC_ALL",
    "RUST_LOG",
    "RUST_BACKTRACE",
];

impl Spawner for ProcessSpawner {
    fn spawn(&self, spec: &WorkerSpec) -> io::Result<WorkerIo> {
        std::fs::create_dir_all(&spec.data_dir)?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear()
            .env("PORTOS_PLUGIN_PROTOCOL", "1")
            .env("PORTOS_INSTANCE_ID", &spec.instance_id);
        for key in ENV_ALLOW {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("worker stdin unavailable"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("worker stdout unavailable"))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(forward_stderr(spec.instance_id.clone(), stderr));
        }
        Ok(WorkerIo { reader: Box::new(stdout), writer: Box::new(stdin), process: WorkerProcess::Child(child) })
    }
}

/// Forwards worker stderr to tracing, one bounded line at a time.
async fn forward_stderr(instance: String, stderr: tokio::process::ChildStderr) {
    const MAX_LINE: usize = 8 * 1024;
    let mut reader = BufReader::new(stderr);
    loop {
        match portos_jsonrpc::read_frame(&mut reader, MAX_LINE).await {
            Ok(Some(line)) => tracing::info!(target: "portos::worker", instance = %instance, "{line}"),
            Ok(None) | Err(portos_jsonrpc::FrameError::Io(_)) => break,
            Err(e) => tracing::info!(target: "portos::worker", instance = %instance, "(stderr line dropped: {e})"),
        }
    }
}
