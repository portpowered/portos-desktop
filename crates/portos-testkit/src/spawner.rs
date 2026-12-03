use std::sync::atomic::{AtomicUsize, Ordering};

use portos_plugin_host::{Spawner, WorkerIo, WorkerSpec};

use crate::MockLight;

/// Runs every worker as an in-process [`MockLight`] over duplex pipes, so
/// runtime tests exercise the real host, protocol and runtime without
/// subprocesses. Counts spawns for restart assertions.
#[derive(Default)]
pub struct InMemorySpawner {
    spawns: AtomicUsize,
}

impl InMemorySpawner {
    #[must_use]
    pub fn spawns(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }
}

impl Spawner for InMemorySpawner {
    fn spawn(&self, _spec: &WorkerSpec) -> std::io::Result<WorkerIo> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Ok(WorkerIo::in_memory(|r, w| portos_plugin_sdk::serve(MockLight::in_process(), "0.1.0", r, w)))
    }
}
