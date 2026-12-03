//! Filesystem-driven configuration (architecture plan §6).
//!
//! - [`Home`]: the installation home layout and `portos init`.
//! - [`model`]: `portos.toml`, `instances.d/*.toml` and `plugin.toml` shapes.
//! - [`load_snapshot`]: loads one coherent snapshot and validates it without
//!   network access or worker side effects.
//! - [`plan`]: the pure reconcile planner (desired vs observed → actions).
//! - [`atomic_write`]: temp-write, fsync, rename.
//! - [`set_instance_publish`]: edits an instance file, keeping its comments.

mod edit;
mod home;
mod load;
pub mod model;
mod plan;
mod schema;
pub mod signing;
mod write;

pub use edit::set_instance_publish;
pub use home::{DEFAULT_DIR_NAME, HOME_ENV, Home, LAYOUT_FILE, LayoutError};
pub use load::{
    ConfigIssue, ConfigIssues, DesiredInstance, DesiredState, InstalledPlugin, Launch, Trust, artifact_digest, find_system_python,
    load_config, load_snapshot, read_plugin,
};
pub use plan::{Action, ObservedInstance, Plan, plan};
pub use schema::validate_against_schema;
pub use signing::SignatureStatus;
pub use write::atomic_write;
