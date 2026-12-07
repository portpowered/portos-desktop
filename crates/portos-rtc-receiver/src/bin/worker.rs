//! The RTC receiver plugin worker. It runs in the daemon's session: the
//! video window needs the user's desktop, so the instance should use the
//! `user-session` lifecycle when the daemon may run as a service.

use std::process::ExitCode;

use portos_rtc_receiver::RtcReceiverPlugin;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    portos_plugin_sdk::run_stdio(RtcReceiverPlugin::new(), env!("CARGO_PKG_VERSION")).await;
    ExitCode::SUCCESS
}
