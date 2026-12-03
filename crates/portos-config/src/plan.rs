//! The pure reconcile planner (architecture plan §6, step 2).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::load::DesiredState;
use crate::model::LifecycleMode;

/// What the runtime currently has for one instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedInstance {
    /// Revision the running (or last attempted) generation was started with.
    pub revision: String,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Action {
    /// Start a new generation.
    Start { instance: String },
    /// Stop the running generation, then start one with the new revision.
    Replace { instance: String },
    /// Stop and do not restart (disabled, manual, or removed from config).
    Stop { instance: String, reason: String },
    /// Already converged.
    Keep { instance: String },
}

impl Action {
    #[must_use]
    pub fn instance(&self) -> &str {
        match self {
            Action::Start { instance } | Action::Replace { instance } | Action::Stop { instance, .. } | Action::Keep { instance } => {
                instance
            }
        }
    }

    #[must_use]
    pub fn is_change(&self) -> bool {
        !matches!(self, Action::Keep { .. })
    }
}

/// An ordered, deterministic list of actions. Stops come first so a
/// replacement never overlaps with a conflicting old generation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Plan {
    pub actions: Vec<Action>,
}

impl Plan {
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.actions.iter().any(Action::is_change)
    }
}

/// Computes the actions that converge `observed` onto `desired`.
///
/// `only`, when given, limits starts to those instances (used by one-shot
/// ephemeral runs); stops for removed instances are still planned. Without
/// it, an `on-demand` instance is never started here: the runtime starts it
/// for a command.
#[must_use]
pub fn plan(desired: &DesiredState, observed: &BTreeMap<String, ObservedInstance>, only: Option<&BTreeSet<String>>) -> Plan {
    let mut stops = Vec::new();
    let mut others = Vec::new();
    for (id, obs) in observed {
        if obs.running && !desired.instances.contains_key(id) {
            stops.push(Action::Stop { instance: id.clone(), reason: "removed from configuration".into() });
        }
    }
    for (id, inst) in &desired.instances {
        let obs = observed.get(id).filter(|o| o.running);
        let wanted = only.is_none_or(|set| set.contains(id));
        let should_run = inst.spec.instance.enabled && inst.spec.lifecycle.mode != LifecycleMode::Manual;
        match (obs, should_run) {
            (Some(_), false) => {
                let reason = if inst.spec.instance.enabled { "lifecycle mode is manual" } else { "disabled" };
                stops.push(Action::Stop { instance: id.clone(), reason: reason.into() });
            }
            (Some(o), true) if o.revision != inst.revision => {
                others.push(Action::Replace { instance: id.clone() });
            }
            (Some(_), true) => others.push(Action::Keep { instance: id.clone() }),
            (None, true) if wanted && (only.is_some() || inst.spec.lifecycle.mode != LifecycleMode::OnDemand) => {
                others.push(Action::Start { instance: id.clone() });
            }
            (None, _) => {}
        }
    }
    stops.extend(others);
    Plan { actions: stops }
}
