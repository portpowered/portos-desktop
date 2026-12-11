//! Configuration change detection (architecture plan §6, step 5).
//!
//! A periodic full scan of the config and plugin directories, debounced by
//! one interval: the watcher is a trigger, not the source of truth, and a
//! lost filesystem event cannot leave the runtime stale.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use portos_config::Home;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::runtime::{Runtime, off_thread};

/// Path, size, modification time and, for configuration files, a hash of
/// the content.
type Fingerprint = Vec<(String, u64, Option<SystemTime>, Option<u64>)>;

fn scan(dir: &Path, depth: usize, hash_content: bool, out: &mut Fingerprint) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.filter_map(Result::ok) {
        let path = e.path();
        // Not `DirEntry::metadata`: on Windows that comes from the directory
        // listing, which NTFS updates lazily, so a file being rewritten can
        // look unchanged for over a second (test plan F06).
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if meta.is_dir() {
            if depth > 0 {
                scan(&path, depth - 1, hash_content, out);
            }
        } else {
            // Config files are small; hashing them also catches two writes of
            // the same size within one timestamp tick.
            let content = hash_content.then(|| std::fs::read(&path).ok()).flatten().map(|bytes| {
                let mut h = DefaultHasher::new();
                bytes.hash(&mut h);
                h.finish()
            });
            out.push((path.display().to_string(), meta.len(), meta.modified().ok(), content));
        }
    }
}

fn fingerprint(home: &Home) -> Fingerprint {
    let mut fp = Vec::new();
    scan(&home.config_dir(), 2, true, &mut fp);
    // plugins/<id>/<version>/plugin.toml; plugin binaries can be large, so
    // only their size and time are compared.
    scan(&home.plugins_dir(), 2, false, &mut fp);
    fp.sort();
    fp
}

/// Reconciles whenever configuration files change and then stay unchanged
/// for one `interval`. Invalid configuration is logged and keeps the last
/// accepted state.
pub fn watch_config(rt: Arc<Runtime>, interval: Duration, stop: CancellationToken) -> JoinHandle<()> {
    // Taken before returning, so changes made right after are noticed.
    let home = rt.home().clone();
    let mut applied = fingerprint(&home);
    tokio::spawn(async move {
        let mut pending: Option<Fingerprint> = None;
        loop {
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = stop.cancelled() => break,
            }
            let now = {
                let home = home.clone();
                off_thread(move || fingerprint(&home)).await
            };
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
