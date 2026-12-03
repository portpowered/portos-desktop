//! The computer-use plugin worker. This build carries the fake backend
//! only (instance config `backend = "fake"`); native backends land in M2.

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let plugin = portos_computer_use::ComputerUsePlugin::new(portos_computer_use::FakeBackend::default());
    portos_plugin_sdk::run_stdio(plugin, env!("CARGO_PKG_VERSION")).await;
}
