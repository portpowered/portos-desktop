//! OS access control for the local IPC endpoints (architecture plan §9:
//! "authenticated named pipes", "restrictive ACLs").
//!
//! This is the only crate in the workspace that may use `unsafe`, and only
//! in its `windows` module, for the Win32 calls that a named pipe's access
//! list and peer need and that neither the standard library nor tokio
//! expose. On other systems it is empty: a Unix socket's file mode and
//! `SO_PEERCRED` are reachable through safe APIs.
//!
//! On Windows:
//! - [`create_user_only`] creates a pipe instance whose owner is the current
//!   user and whose access list grants only that user. Windows checks the
//!   client's token against it when the client opens the pipe, so a process
//!   of another user (administrators and `SYSTEM` included) cannot connect,
//!   not even to read. The default access list it replaces also grants
//!   administrators and `SYSTEM` full access and everyone read access.
//! - [`client_process_id`] names the connected client's process.
//! - [`is_owned_by_current_user`] lets a client check, before it sends
//!   anything, that the pipe it opened was created by its own user and not
//!   by another user who took the name first.
//! - [`disinherit_std_handles`] keeps this process's standard handles from
//!   its children, so a daemon it starts does not hold its caller's pipe.

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

#[cfg(windows)]
pub use windows::{client_process_id, create_user_only, current_user_sid, disinherit_std_handles, is_owned_by_current_user};
