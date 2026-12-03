//! Configuration change detection (architecture plan §6, step 5).
//!
//! A periodic full scan of the config and plugin directories, debounced by
//! one interval: the watcher is a trigger, not the source of truth, and a
//! lost filesystem event cannot leave the runtime stale.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::runtime::Runtime;

type Fingerprint = Vec<(String, u64, Option<SystemTime>)>;

fn scan(dir: &Path, depth: usize, out: &mut Fingerprint) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.filter_map(Result::ok) {
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_dir() {
            if depth > 0 {
                scan(&path, depth - 1, out);
            }
        } else {
            out.push((path.display().to_string(), meta.len(), meta.modified().ok()));
        }
    }
}

fn fingerprint(rt: &Runtime) -> Fingerprint {
    let mut fp = Vec::new();
    scan(&rt.home().config_dir(), 2, &mut fp);
    // plugins/<id>/<version>/plugin.toml
    scan(&rt.home().plugins_dir(), 2, &mut fp);
    fp.sort();
    fp
}

/// Reconciles whenever configuration files change and then stay unchanged
/// for one `interval`. Invalid configuration is logged and keeps the last
/// accepted state.
pub fn watch_config(rt: Arc<Runtime>, interval: Duration, stop: CancellationToken) -> JoinHandle<()> {
    // Taken before returning, so changes made right after are noticed.
    let mut applied = fingerprint(&rt);
    tokio::spawn(async move {
        let mut pending: Option<Fingerprint> = None;
        loop {
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = stop.cancelled() => break,
            }
            let now = fingerprint(&rt);
            if now == applied {
                pending = None;
                continue;
            }
            if pending.as_ref() != Some(&now) {
                pending = Some(now);
                continue;
            }
            match rt.reconcile(None).await {
                Ok(report) => {
                    let changed = report.results.iter().filter(|r| r.action.is_change()).count();
                    tracing::info!(changed, "configuration change applied");
                }
                Err(issues) => tracing::warn!("configuration change rejected; keeping last accepted state:\n{issues}"),
            }
            applied = now;
            pending = None;
        }
    })
}
