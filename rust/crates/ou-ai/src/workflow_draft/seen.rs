//! What a change would undo that the model never saw (Node's `WorkflowDraftSeen`).
//!
//! The model writes a change as a whole draft, from the steps it last read. What was saved after
//! that, a step a teammate added say, the draft knows nothing of: laid over the workflow as it
//! is, it takes the step out again. So what the model is shown of a workflow is kept as its
//! parts, each step by what it is and each connection. A part saved since is undone when the
//! change makes it something else again. A moved card is no part.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::stored::{content_key, StoredConnection, StoredSteps};
use super::StepFingerprints;
use crate::ask_ai::records_seen::{RecordPartSeen, RecordSeen, RecordSeenType};

/// What a connection's part holds: that it is there (`CONNECTED`).
const CONNECTED: &str = "connected";

/// A part of a graph: a step, or a connection by the two steps it joins (`PartOfGraph`).
struct Part {
    id: String,
    fingerprint: String,
    step_ids: Vec<String>,
    is_step: bool,
}

/// The id a step's part goes by (`getWorkflowStepPartId`).
fn step_part_id(step_id: &str) -> String {
    format!("step:{step_id}")
}

/// Every step and connection of a graph, each once, in its order (`partsOf`).
fn parts_of(graph: Option<&Value>, fingerprints: &StepFingerprints) -> Vec<Part> {
    let stored = StoredSteps::read(graph);
    let steps = stored.by_id().into_iter().map(|(id, group)| Part {
        id: step_part_id(id),
        fingerprint: fingerprints.of(&content_key(&group)),
        step_ids: vec![id.to_string()],
        is_step: true,
    });
    let mut listed: HashSet<&StoredConnection<'_>> = HashSet::new();
    let connections = stored
        .connections
        .iter()
        .filter(|connection| listed.insert(connection))
        .map(|connection| Part {
            id: format!("connection:{}", connection.key()),
            fingerprint: CONNECTED.to_string(),
            step_ids: vec![connection.from.to_string(), connection.to.to_string()],
            is_step: false,
        });
    steps.chain(connections).collect()
}

/// What the model is shown of a graph (`seeWorkflowParts`).
pub(super) fn see_workflow_parts(
    graph: Option<&Value>,
    fingerprints: &StepFingerprints,
) -> Vec<RecordPartSeen> {
    parts_of(graph, fingerprints)
        .into_iter()
        .map(|part| RecordPartSeen {
            id: part.id,
            fingerprint: Some(part.fingerprint),
        })
        .collect()
}

/// What a result showed the model of a workflow, every step and connection of it, at the graph
/// revision it was read or made at (`getWorkflowSeen`).
pub(crate) fn see_workflow(
    workflow_id: &str,
    graph: Option<&Value>,
    graph_revision: i64,
    fingerprints: &StepFingerprints,
) -> RecordSeen {
    record_seen(
        workflow_id,
        graph_revision,
        see_workflow_parts(graph, fingerprints),
        None,
    )
}

/// What the model saw of a change it saved itself, which took the workflow to `graph_revision`:
/// the steps the change touches, `saved` over the graph `replaced`.
pub(crate) fn see_saved_change(
    workflow_id: &str,
    step_ids: &[&str],
    replaced: Option<&Value>,
    saved: &Value,
    graph_revision: i64,
    fingerprints: &StepFingerprints,
) -> RecordSeen {
    record_seen(
        workflow_id,
        graph_revision,
        see_workflow_parts_saved(step_ids, replaced, Some(saved), fingerprints),
        Some(true),
    )
}

fn record_seen(
    workflow_id: &str,
    revision: i64,
    parts: Vec<RecordPartSeen>,
    is_partial: Option<bool>,
) -> RecordSeen {
    RecordSeen {
        record_type: RecordSeenType::Workflow,
        record_id: workflow_id.to_string(),
        revision,
        parts,
        is_partial,
        lines_shown: None,
        from_earlier_answer: None,
        from_left_out_result: None,
    }
}

/// What the model sees of a change it saved itself (`seeWorkflowPartsSaved`): the steps it
/// touches as they are `saved`, none for one it took out, and every connection to or from them,
/// there or gone. Every other part it saw as it saw it before.
pub(super) fn see_workflow_parts_saved(
    step_ids: &[&str],
    replaced: Option<&Value>,
    saved: Option<&Value>,
    fingerprints: &StepFingerprints,
) -> Vec<RecordPartSeen> {
    let saved = parts_of(saved, fingerprints);
    let replaced = parts_of(replaced, fingerprints);
    let fingerprint_of = |part_id: &str| {
        saved
            .iter()
            .find(|part| part.id == part_id)
            .map(|part| part.fingerprint.clone())
    };
    let mut parts: Vec<RecordPartSeen> = step_ids
        .iter()
        .map(|step_id| step_part_id(step_id))
        .map(|id| RecordPartSeen {
            fingerprint: fingerprint_of(&id),
            id,
        })
        .collect();
    let mut listed: HashSet<&str> = HashSet::new();
    for part in saved.iter().chain(&replaced) {
        let is_of_a_step_touched = part
            .step_ids
            .iter()
            .any(|step_id| step_ids.contains(&step_id.as_str()));
        if !part.is_step && is_of_a_step_touched && listed.insert(&part.id) {
            parts.push(RecordPartSeen {
                id: part.id.clone(),
                fingerprint: fingerprint_of(&part.id),
            });
        }
    }
    parts
}

/// What a change would undo that was saved after the model saw it
/// (`findWorkflowStepsUndoneUnseen`), as the steps to name for it: the ones the change adds
/// back, takes out or makes something else; when it undoes only connections, the steps those
/// join. None, when it undoes nothing of the kind. `seen` is each part as the model last saw it;
/// without it the model never saw the steps, and every part the change takes out or makes
/// something else counts.
pub(crate) fn steps_undone_unseen(
    seen: Option<&HashMap<String, String>>,
    graph: Option<&Value>,
    changed: Option<&Value>,
    fingerprints: &StepFingerprints,
) -> Vec<String> {
    let now = parts_of(graph, fingerprints);
    let after = parts_of(changed, fingerprints);
    let by_id = |parts: &[Part]| -> HashMap<String, String> {
        parts
            .iter()
            .map(|part| (part.id.clone(), part.fingerprint.clone()))
            .collect()
    };
    let (now_by_id, after_by_id) = (by_id(&now), by_id(&after));
    let only_after = after
        .iter()
        .filter(|part| !now_by_id.contains_key(&part.id));
    let undone: Vec<&Part> = now
        .iter()
        .chain(only_after)
        .filter(|part| {
            let is_now = now_by_id.get(&part.id);
            if after_by_id.get(&part.id) == is_now {
                return false;
            }
            match seen {
                None => is_now.is_some(),
                Some(seen) => seen.get(&part.id) != is_now,
            }
        })
        .collect();
    let has_steps = undone.iter().any(|part| part.is_step);
    let mut named = HashSet::new();
    undone
        .into_iter()
        .filter(|part| part.is_step || !has_steps)
        .flat_map(|part| part.step_ids.iter().cloned())
        .filter(|step_id| named.insert(step_id.clone()))
        .collect()
}
