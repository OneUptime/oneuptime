//! A change approved after somebody saved the workflow again (Node's `WorkflowDraftRebase`).
//!
//! A proposal keeps the workflow's graph revision and a fingerprint of each step the change
//! touches: one it adds, takes out or changes, the steps at both ends of a connection it makes
//! or takes out, and the steps that a step it writes reads from. Approved at that revision, the
//! draft is saved as it is. Approved after another save, it is made on top of that save, when
//! every step it touches is still as it was: then every other step and connection is the
//! workflow's as it is now. Otherwise the two changes meet, and nothing is saved.

use std::collections::{BTreeSet, HashMap, HashSet};

use ou_workflow::builder::template_syntax::{
    parse_reference_path, parse_template_expressions, ReferenceRootType, TemplateExpressionKind,
};
use ou_workflow::builder::{
    build_graph_over, check_workflow_draft_over, WorkflowDraft, WorkflowDraftConnection,
    WorkflowDraftStep,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::stored::{content_key, js_order, StoredConnection, StoredStep, StoredSteps};
use super::StepFingerprints;

/// The argument a change carries what it was proposed on in: OneUptime writes it, and the
/// approval card does not show it (`WORKFLOW_DRAFT_PROPOSED_ON_KEY`).
pub(crate) const WORKFLOW_DRAFT_PROPOSED_ON_KEY: &str = "proposedOn";

/// More than any draft can touch: a draft has 100 steps at most, and so has what it replaces
/// (`MAX_PROPOSED_STEPS`).
const MAX_PROPOSED_STEPS: usize = 1_000;
/// `MAX_FINGERPRINT_LENGTH`.
const MAX_FINGERPRINT_LENGTH: usize = 128;
/// The largest whole number JavaScript counts one by one.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A step a change touches, and its fingerprint when the change was proposed: none, when the
/// workflow had no such step (`WorkflowDraftProposedStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProposedStep {
    pub(crate) id: String,
    pub(crate) fingerprint: Option<String>,
}

/// What a change was proposed on (`WorkflowDraftProposedOn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProposedOn {
    /// The workflow's graph revision then.
    pub(crate) graph_revision: i64,
    /// Every step the change touches.
    pub(crate) steps: Vec<ProposedStep>,
}

impl ProposedOn {
    /// What a change's arguments carry, or none when they carry nothing well formed: they are
    /// stored and come back, so they are read as untrusted (`readWorkflowDraftProposedOn`).
    pub(crate) fn read(value: Option<&Value>) -> Option<Self> {
        let value = value?.as_object()?;
        let graph_revision = value.get("graphRevision")?.as_i64()?;
        let steps = value.get("steps")?.as_array()?;
        if !(0..=MAX_SAFE_INTEGER).contains(&graph_revision) || steps.len() > MAX_PROPOSED_STEPS {
            return None;
        }
        let mut ids: HashSet<&str> = HashSet::new();
        let steps = steps
            .iter()
            .map(|step| {
                let id = step.get("id")?.as_str()?;
                let fingerprint = match step.get("fingerprint")? {
                    Value::Null => None,
                    Value::String(text)
                        if !text.is_empty() && text.len() <= MAX_FINGERPRINT_LENGTH =>
                    {
                        Some(text.clone())
                    }
                    _ => return None,
                };
                (!id.is_empty() && ids.insert(id)).then(|| ProposedStep {
                    id: id.to_string(),
                    fingerprint,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            graph_revision,
            steps,
        })
    }

    /// As a change's arguments carry it.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "graphRevision": self.graph_revision,
            "steps": self
                .steps
                .iter()
                .map(|step| json!({ "id": step.id, "fingerprint": step.fingerprint }))
                .collect::<Vec<_>>(),
        })
    }
}

/// The graph a draft saves over `graph`, what is new in it with ids of its own.
pub(crate) fn build_over(draft: &WorkflowDraft, graph: Option<&Value>) -> Value {
    build_graph_over(draft, graph, &mut || Uuid::new_v4().to_string())
}

/// Every text in a setting, however deep in its JSON (`collectStrings`).
fn collect_texts<'a>(value: &'a Value, texts: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => texts.push(text),
        Value::Array(items) => items.iter().for_each(|item| collect_texts(item, texts)),
        Value::Object(fields) => fields
            .values()
            .for_each(|field| collect_texts(field, texts)),
        _ => {}
    }
}

/// The steps settings read the results of, by id: every
/// `{{local.components.<id>.returnValues...}}`, and every loop over one
/// (`getStepsReadBySettings`).
fn steps_read_by_settings(settings: &Map<String, Value>) -> BTreeSet<String> {
    let mut texts = Vec::new();
    for value in settings.values() {
        collect_texts(value, &mut texts);
    }
    texts
        .into_iter()
        .flat_map(parse_template_expressions)
        .filter_map(|expression| {
            let path = match expression.kind {
                TemplateExpressionKind::Reference => expression.inner.as_str(),
                TemplateExpressionKind::EachOpen => expression.inner.strip_prefix("#each")?.trim(),
                _ => return None,
            };
            let parsed = parse_reference_path(path);
            (parsed.root_type == ReferenceRootType::ComponentReturnValue)
                .then_some(parsed.component_id)?
        })
        .collect()
}

/// The steps a draft touches, saved over `graph`, by id (`getStepsTouchedByDraft`). Compared as
/// they would be saved, so a setting written back hidden is no change, and a card that only
/// keeps its place is not touched.
fn steps_touched(draft: &WorkflowDraft, graph: Option<&Value>) -> Vec<String> {
    let changed = build_over(draft, graph);
    let before = StoredSteps::read(graph);
    let after = StoredSteps::read(Some(&changed));
    let contents = |steps: &StoredSteps<'_>| -> HashMap<String, String> {
        steps
            .by_id()
            .into_iter()
            .map(|(id, group)| (id.to_string(), content_key(&group)))
            .collect()
    };
    let (contents_before, contents_after) = (contents(&before), contents(&after));
    // The steps whose own settings the draft writes: the ones it adds or changes.
    let written: HashSet<&str> = contents_after
        .iter()
        .filter(|(id, content)| contents_before.get(*id) != Some(*content))
        .map(|(id, _)| id.as_str())
        .collect();
    let mut touched: HashSet<String> = written.iter().map(ToString::to_string).collect();
    touched.extend(
        contents_before
            .into_keys()
            .filter(|id| !contents_after.contains_key(id)),
    );
    let connections = |steps: &StoredSteps<'_>| -> HashSet<(String, String, String)> {
        steps
            .connections
            .iter()
            .map(|connection| {
                (
                    connection.from.to_string(),
                    connection.output.to_string(),
                    connection.to.to_string(),
                )
            })
            .collect()
    };
    for (from, _, to) in connections(&before).symmetric_difference(&connections(&after)) {
        touched.insert(from.clone());
        touched.insert(to.clone());
    }
    for step in &after.steps {
        if let Some(settings) = step.arguments.filter(|_| written.contains(step.id)) {
            touched.extend(steps_read_by_settings(settings));
        }
    }
    let mut touched: Vec<String> = touched.into_iter().collect();
    touched.sort_by(|a, b| js_order(a, b));
    touched
}

/// What a draft that has nothing wrong in it is proposed on: the revision of `graph`, the
/// workflow as it is then, and the fingerprint there of every step the draft touches
/// (`proposeWorkflowDraft`).
pub(crate) fn propose(
    draft: &WorkflowDraft,
    graph: Option<&Value>,
    graph_revision: i64,
    fingerprints: &StepFingerprints,
) -> ProposedOn {
    let current = StoredSteps::read(graph);
    ProposedOn {
        graph_revision,
        steps: steps_touched(draft, graph)
            .into_iter()
            .map(|id| ProposedStep {
                fingerprint: current.fingerprint_of(&id, fingerprints),
                id,
            })
            .collect(),
    }
}

/// What came of making a change on top of what was saved since it was proposed
/// (`WorkflowDraftRebase`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Rebase {
    /// The graph with both changes.
    Made(Value),
    /// The steps the change touches that were changed since, by id: nothing can be saved.
    StepsChanged(Vec<String>),
    /// What stops the two holding together as one workflow, two triggers say: nothing can be
    /// saved.
    NotTogether(Vec<String>),
}

/// A draft proposed on an earlier graph, made on top of `graph`, the workflow as it is now
/// (`rebaseWorkflowDraft`).
pub(crate) fn rebase(
    draft: &WorkflowDraft,
    proposed_on: &ProposedOn,
    graph: Option<&Value>,
    fingerprints: &StepFingerprints,
) -> Rebase {
    let current = StoredSteps::read(graph);
    let changed_since: Vec<String> = proposed_on
        .steps
        .iter()
        .filter(|step| current.fingerprint_of(&step.id, fingerprints) != step.fingerprint)
        .map(|step| step.id.clone())
        .collect();
    if !changed_since.is_empty() {
        return Rebase::StepsChanged(changed_since);
    }
    let is_touched = |id: &str| proposed_on.steps.iter().any(|step| step.id == id);
    let mut steps: Vec<WorkflowDraftStep> = Vec::new();
    for step in &current.steps {
        if is_touched(step.id) {
            // The draft's, where it keeps the step; it takes out one it does not have.
            steps.extend(draft.steps.iter().find(|new| new.id == step.id).cloned());
        } else {
            steps.push(step_as_it_is(step));
        }
    }
    // What the draft adds. A step it only kept, and that the workflow no longer has, was taken
    // out since: it stays out.
    let is_there = |id: &str| current.steps.iter().any(|step| step.id == id);
    steps.extend(
        draft
            .steps
            .iter()
            .filter(|step| is_touched(&step.id) && !is_there(&step.id))
            .cloned(),
    );
    let connections = current
        .connections
        .iter()
        .filter(|connection| !is_touched(connection.from) && !is_touched(connection.to))
        .map(connection_as_it_is)
        .chain(
            draft
                .connections
                .iter()
                .filter(|connection| is_touched(&connection.from) || is_touched(&connection.to))
                .cloned(),
        )
        .collect();
    let both = WorkflowDraft { steps, connections };
    let problems = check_workflow_draft_over(&both, graph);
    if problems.is_empty() {
        Rebase::Made(build_over(&both, graph))
    } else {
        Rebase::NotTogether(problems)
    }
}

/// A step the change does not touch: with no settings given, it keeps the ones it has.
fn step_as_it_is(step: &StoredStep<'_>) -> WorkflowDraftStep {
    WorkflowDraftStep {
        id: step.id.to_string(),
        component_id: step.component_id.to_string(),
        arguments: None,
    }
}

/// A connection the change does not touch.
fn connection_as_it_is(connection: &StoredConnection<'_>) -> WorkflowDraftConnection {
    WorkflowDraftConnection {
        from: connection.from.to_string(),
        to: connection.to.to_string(),
        from_output: (!connection.output.is_empty()).then(|| connection.output.to_string()),
    }
}
