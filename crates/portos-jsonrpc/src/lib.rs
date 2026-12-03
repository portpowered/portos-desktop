//! Bounded, newline-delimited JSON-RPC 2.0 peer.
//!
//! One peer owns one byte stream pair (a worker's stdin/stdout, a local IPC
//! connection, or the app-server's stdio). Each peer has:
//!
//! - a single reader task that never awaits a request handler, so a reverse
//!   request (for example a worker's `secret/get`) cannot deadlock an
//!   outstanding host request;
//! - a single serialized writer task;
//! - a pending map that correlates responses by ID, not order;
//! - direction-prefixed IDs (`host:1`, `worker:1`);
//! - bounded frames, bounded incoming concurrency and bounded queues.
//!
//! Batches are not supported in v1 and get a documented error.
//!
//! This crate is written to move unchanged into the shared `portos-rs`
//! repository (see `docs/plan-validation.md` §9).

mod frame;
mod message;
mod peer;

pub use frame::{FrameError, read_frame};
pub use message::{ErrorCode, Id, Incoming, RpcError, error_codes};
pub use peer::{BoxFuture, CallError, Handler, Limits, NoopHandler, Peer, PeerHandle, current_request_id};
