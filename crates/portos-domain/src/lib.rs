//! Domain shapes shared by the runtime, the plugin host and plugins
//! (architecture plan §4 and §5).
//!
//! These are local shapes. Cloud wire types come from the shared
//! `portos-types` crate once the device client lands (M3).

pub mod catalog;
pub mod message;
pub mod names;
pub mod protocol;
pub mod route;

pub use message::{CAPABILITY_PREFIX, Message, MessageHeader, MessageRef, MessageRefError};
pub use names::{NameError, local_route_id, validate_name};
pub use route::{Availability, InterfaceRef, Route, WorkerRoute, normalize_mac};
