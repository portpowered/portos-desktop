//! Events waiting for the gateway (architecture plan §8): persisted,
//! bounded by count and bytes, and coalescing. A newer value of an
//! attribute replaces the pending one, and a newer route declaration the
//! pending declaration. When the outbox is full, the oldest attribute
//! values go first, because the gateway gets every route's current state
//! again on connect; important events and declarations are never dropped
//! to make room, so pushing one into a full outbox is an error.

use std::path::PathBuf;

use portos_config::Home;
use portos_jsonrpc::{RpcError, error_codes};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{fail, files};

/// One event for the cloud.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    /// The latest value of one attribute of one route. `name` is
    /// `interface/attribute` (`speaker/volume`); `sampled_at` is when the
    /// value was read (RFC 3339), when known.
    Attribute {
        route: String,
        name: String,
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampled_at: Option<String>,
    },
    /// An event that is delivered or reported as undeliverable, never
    /// coalesced.
    Important { route: String, name: String, body: Value },
    /// The routes this computer declares to Port OS Cloud, for `device`
    /// (the paired device ID): the `routes` of a route-discovery report.
    /// A newer declaration replaces a pending one.
    Routes { device: String, routes: Vec<Value> },
}

/// How much the outbox holds, and for how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutboxLimits {
    pub max_events: usize,
    pub max_bytes: usize,
    pub ttl_secs: u64,
}

impl Default for OutboxLimits {
    fn default() -> Self {
        Self { max_events: 1024, max_bytes: 1 << 20, ttl_secs: 24 * 3600 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    seq: u64,
    event: Event,
    expires_at: u64,
    bytes: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    next_seq: u64,
    entries: Vec<Entry>,
}

/// The outbox. Every change is written before `push` or `ack` returns.
#[derive(Debug)]
pub struct Outbox {
    path: Option<PathBuf>,
    limits: OutboxLimits,
    stored: Stored,
}

impl Outbox {
    /// `private/cloud/outbox.json` in the home.
    pub fn open(home: &Home, limits: OutboxLimits) -> Result<Self, RpcError> {
        let path = path(home);
        let stored = files::load(&path)?.unwrap_or_default();
        Ok(Self { path: Some(path), limits, stored })
    }

    #[must_use]
    pub fn in_memory(limits: OutboxLimits) -> Self {
        Self { path: None, limits, stored: Stored::default() }
    }

    pub fn push(&mut self, event: Event, now: u64) -> Result<(), RpcError> {
        self.expire(now);
        let bytes = serde_json::to_vec(&event).map_err(|e| RpcError::internal(e.to_string()))?.len();
        if bytes > self.limits.max_bytes {
            return Err(full("the event is larger than the outbox"));
        }
        match &event {
            Event::Attribute { route, name, .. } => {
                self.stored.entries.retain(|e| !matches!(&e.event, Event::Attribute { route: r, name: n, .. } if r == route && n == name));
            }
            Event::Routes { .. } => self.stored.entries.retain(|e| !matches!(e.event, Event::Routes { .. })),
            Event::Important { .. } => {}
        }
        while self.stored.entries.len() + 1 > self.limits.max_events || self.bytes() + bytes > self.limits.max_bytes {
            let Some(oldest) = self.stored.entries.iter().position(|e| matches!(e.event, Event::Attribute { .. })) else {
                return Err(full("the outbox is full of events that are not delivered yet"));
            };
            self.stored.entries.remove(oldest);
        }
        self.stored.next_seq += 1;
        let entry = Entry { seq: self.stored.next_seq, event, expires_at: now + self.limits.ttl_secs, bytes };
        self.stored.entries.push(entry);
        self.persist()
    }

    /// Events to send, oldest first, with the sequence number to [`ack`](Self::ack).
    pub fn pending(&mut self, now: u64) -> Vec<(u64, Event)> {
        self.expire(now);
        self.stored.entries.iter().map(|e| (e.seq, e.event.clone())).collect()
    }

    /// Removes a sent event.
    pub fn ack(&mut self, seq: u64) -> Result<(), RpcError> {
        self.stored.entries.retain(|e| e.seq != seq);
        self.persist()
    }

    /// Drops every waiting event (the link they were for is gone).
    pub fn clear(&mut self) -> Result<(), RpcError> {
        self.stored.entries.clear();
        self.persist()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.stored.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stored.entries.is_empty()
    }

    fn bytes(&self) -> usize {
        self.stored.entries.iter().map(|e| e.bytes).sum()
    }

    fn expire(&mut self, now: u64) {
        let before = self.stored.entries.len();
        self.stored.entries.retain(|e| e.expires_at > now);
        let dropped = before - self.stored.entries.len();
        if dropped > 0 {
            tracing::warn!(dropped, "outbox events expired before they could be sent");
        }
    }

    fn persist(&self) -> Result<(), RpcError> {
        self.path.as_ref().map_or(Ok(()), |p| files::save(p, &self.stored))
    }
}

pub(crate) fn path(home: &Home) -> PathBuf {
    home.private_dir().join("cloud").join("outbox.json")
}

fn full(message: &str) -> RpcError {
    fail(error_codes::OVERLOADED, "OUTBOX_FULL", format!("{message}; this event was not queued"))
}
