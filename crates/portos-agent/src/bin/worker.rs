//! The agent plugin worker (`portos-agent-worker`): the droid. See the
//! `portos_agent` crate docs.

use std::process::ExitCode;

use portos_agent::plugin::AgentPlugin;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("agent: cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(portos_plugin_sdk::run_stdio(AgentPlugin::new(), env!("CARGO_PKG_VERSION")));
    ExitCode::SUCCESS
}
