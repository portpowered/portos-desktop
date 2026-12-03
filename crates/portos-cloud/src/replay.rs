//! Remote commands with an identity are applied at most once (test plan
//! F16). A command is recorded as started, on disk, before it is
//! dispatched. A duplicate of a finished command gets the recorded result;
//! a duplicate of one that was running when the daemon stopped gets
//! `OUTCOME_UNKNOWN`, because it may have acted. Commands without an
//! identity cannot be deduplicated and run as sent.

use std::collections::HashSet;
use std::path::PathBuf;

use portos_config::Home;
use portos_jsonrpc::{RpcError, error_codes};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{fail, files};

const MAX_ENTRIES: usize = 1024;
const TTL_SECS: u64 = 24 * 3600;
/// Larger results are not kept; a duplicate learns only that it ran.
const MAX_RESULT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum Record {
    Started,
    Finished { result: Option<Result<Value, RpcError>> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    id: String,
    record: Record,
    expires_at: u64,
}

/// What to do with a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Begin {
    /// First time: dispatch it, then [`ReplayGuard::finish`].
    New,
    /// Already ran: reply with this, do not dispatch.
    Done(Result<Value, RpcError>),
}

#[derive(Debug)]
pub struct ReplayGuard {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    running: HashSet<String>,
}

impl ReplayGuard {
    /// `private/cloud/replay.json` in the home.
    pub fn open(home: &Home) -> Result<Self, RpcError> {
        let path = home.private_dir().join("cloud").join("replay.json");
        let entries = files::load(&path)?.unwrap_or_default();
        Ok(Self { path: Some(path), entries, running: HashSet::new() })
    }

    #[must_use]
    pub fn in_memory() -> Self {
        Self { path: None, entries: Vec::new(), running: HashSet::new() }
    }

    /// Records `id` as started, unless it was seen before.
    pub fn begin(&mut self, id: &str, now: u64) -> Result<Begin, RpcError> {
        self.entries.retain(|e| e.expires_at > now);
        if let Some(entry) = self.entries.iter().find(|e| e.id == id) {
            return Ok(Begin::Done(match &entry.record {
                Record::Finished { result: Some(r) } => r.clone(),
                Record::Finished { result: None } => {
                    Err(fail(error_codes::CONFLICT, "DUPLICATE_COMMAND", "this command already ran; its result was too large to keep"))
                }
                Record::Started if self.running.contains(id) => {
                    Err(fail(error_codes::CONFLICT, "DUPLICATE_COMMAND", "this command is already running; its reply follows"))
                }
                Record::Started => Err(fail(
                    error_codes::OUTCOME_UNKNOWN,
                    "INTERRUPTED",
                    "the computer stopped while running this command; check the device before sending it again",
                )),
            }));
        }
        while self.entries.len() >= MAX_ENTRIES {
            let oldest = self.entries.iter().position(|e| matches!(e.record, Record::Finished { .. })).unwrap_or(0);
            self.entries.remove(oldest);
        }
        self.entries.push(Entry { id: id.to_owned(), record: Record::Started, expires_at: now + TTL_SECS });
        self.persist()?;
        self.running.insert(id.to_owned());
        Ok(Begin::New)
    }

    /// Records the result of a command [`begin`](Self::begin) returned `New` for.
    pub fn finish(&mut self, id: &str, result: &Result<Value, RpcError>) -> Result<(), RpcError> {
        self.running.remove(id);
        let kept = serde_json::to_vec(result).is_ok_and(|b| b.len() <= MAX_RESULT_BYTES).then(|| result.clone());
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.record = Record::Finished { result: kept };
        }
        self.persist()
    }

    fn persist(&self) -> Result<(), RpcError> {
        self.path.as_ref().map_or(Ok(()), |p| files::save(p, &self.entries))
    }
}
