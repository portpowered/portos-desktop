//! Shared test fixtures (test plan §3). Nothing here is shipped.
//!
//! - [`MockLight`]: a deterministic light plugin implementing power on/off.
//!   It runs in-process or as the `portos-mock-light-worker` subprocess.
//! - [`TestHome`]: a temporary installation home with the mock plugin
//!   installed and instances written.
//! - [`workspace_bin`]: locates workspace binaries built by `cargo build`.

mod home;
mod mock_light;

pub use home::{TestHome, workspace_bin};
pub use mock_light::MockLight;
