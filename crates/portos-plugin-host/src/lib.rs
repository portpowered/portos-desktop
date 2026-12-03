//! Plugin worker host (architecture plan §5 and §6).
//!
//! - [`Spawner`] is the dependency-injected side-effect boundary:
//!   [`ProcessSpawner`] runs real subprocesses; tests can supply in-memory
//!   workers over duplex pipes with [`WorkerIo::in_memory`].
//! - [`Worker`] owns one generation: handshake, `instance/start`, initial
//!   route inventory, dispatch, graceful stop and kill.
//! - Worker-originated calls are checked against the instance binding and
//!   surfaced as [`WorkerEvent`]s.

mod spawn;
mod worker;

pub use spawn::{ProcessSpawner, Spawner, WorkerIo, WorkerProcess, WorkerSpec};
pub use worker::{EventPublisher, HostServices, MediaHost, SecretResolver, Worker, WorkerError, WorkerEvent};
