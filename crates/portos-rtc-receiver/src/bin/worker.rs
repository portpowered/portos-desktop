//! The RTC receiver plugin worker. It runs in the daemon's session: the
//! video window needs the user's desktop, so the instance should use the
//! `user-session` lifecycle when the daemon may run as a service.

use std::process::ExitCode;

use portos_rtc_receiver::RtcReceiverPlugin;

/// Serves the plugin on stdin and stdout until the host closes them.
fn serve() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("rtc-receiver: cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(portos_plugin_sdk::run_stdio(RtcReceiverPlugin::new(), env!("CARGO_PKG_VERSION")));
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    serve()
}

/// macOS draws windows on the main thread only, so the plugin is served on
/// another and the main thread runs the video windows until it is done.
#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    let plugin = match std::thread::Builder::new().name("rtc-plugin".into()).spawn(serve) {
        Ok(plugin) => plugin,
        Err(e) => {
            eprintln!("rtc-receiver: cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    portos_rtc_receiver::run_windows(|| plugin.is_finished());
    plugin.join().unwrap_or(ExitCode::FAILURE)
}
