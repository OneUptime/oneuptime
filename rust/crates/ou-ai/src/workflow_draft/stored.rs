//! The steps and connections of a saved graph.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ou_config::js_json::{self, JsObject, JsValue};
use ou_workflow::builder::{catalog, WorkflowDraft, WorkflowDraftConnection, WorkflowDraftStep};
use serde_json::{Map, Value};

use super::{title_of_step, StepFingerprints};

/// What a saved secret reads as; written back, it stays as saved (`HIDDEN_SECRET_VALUE`).
pub(crate) const HIDDEN_SECRET_VALUE: &str = "[hidden]";
/// How deep the JSON in a setting's text is read: deeper text is compared as it is written.
const MAX_SETTING_LEVELS: usize = 128;

/// JavaScript's order of two texts, by their UTF-16 units.
pub(super) fn js_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// A step of a saved graph, its settings as they are saved, secrets too (`StoredStep`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct StoredStep<'a> {
    /// The id it goes by.
    pub(super) id: &'a str,
    /// The component it is; "" when the graph names none.
    pub(super) component_id: &'a str,
    /// Its settings.
    pub(super) arguments: Option<&'a Map<String, Value>>,
}

/// A connection of a saved graph, by the steps it joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct StoredConnection<'a> {
    /// The step it leaves.
    pub(super) from: &'a str,
    /// The output it leaves by; "" when the graph names none.
    pub(super) output: &'a str,
    /// The step it leads to.
    pub(super) to: &'a str,
}

impl StoredConnection<'_> {
    /// The connection as text (`getConnectionKey`).
    pub(super) fn key(&self) -> String {
        texts_as_json([self.from, self.output, self.to])
    }
}

/// An object with these fields, in this order.
pub(super) fn object_of<'k>(fields: impl IntoIterator<Item = (&'k str, JsValue)>) -> JsValue {
    let mut object = JsObject::new();
    for (key, value) in fields {
        object.insert(key.to_string(), value);
    }
    JsValue::Object(object)
}

/// `JSON.stringify` of a list of texts.
fn texts_as_json<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let texts = texts
        .into_iter()
        .map(|text| JsValue::String(text.to_string()));
    js_json::stringify(&JsValue::Array(texts.collect()))
}

/// The steps and connections of a saved graph (`readStoredSteps`): the slot where a trigger goes
/// is no step, and a connection to no step is none.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct StoredSteps<'a> {
    pub(super) steps: Vec<StoredStep<'a>>,
    pub(super) connections: Vec<StoredConnection<'a>>,
}

impl<'a> StoredSteps<'a> {
    pub(super) fn read(graph: Option<&'a Value>) -> Self {
        let list = |key: &str| {
            graph
                .and_then(|graph| graph.get(key))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
        };
        let text = |value: &'a Value, path: &str| value.pointer(path).and_then(Value::as_str);
        let mut steps = Vec::new();
        let mut step_ids_by_node_id: HashMap<&str, &str> = HashMap::new();
        for node in list("nodes") {
            let Some(id) = text(node, "/data/id").filter(|id| !id.is_empty()) else {
                continue;
            };
            if text(node, "/data/nodeType") == Some("PlaceholderNode") {
                continue;
            }
            steps.push(StoredStep {
                id,
                component_id: text(node, "/data/metadataId").unwrap_or_default(),
                arguments: node.pointer("/data/arguments").and_then(Value::as_object),
            });
            if let Some(node_id) = text(node, "/id") {
                step_ids_by_node_id.insert(node_id, id);
            }
        }
        let connections = list("edges")
            .iter()
            .filter_map(|edge| {
                let step_at = |end: &str| step_ids_by_node_id.get(text(edge, end)?).copied();
                Some(StoredConnection {
                    from: step_at("/source")?,
                    output: text(edge, "/sourceHandle").unwrap_or_default(),
                    to: step_at("/target")?,
                })
            })
            .collect();
        Self { steps, connections }
    }

    /// The steps of each id, in the graph's order: one of each, in a graph that is right.
    pub(super) fn by_id(&self) -> Vec<(&'a str, Vec<StoredStep<'a>>)> {
        let mut groups: Vec<(&'a str, Vec<StoredStep<'a>>)> = Vec::new();
        let mut places: HashMap<&str, usize> = HashMap::new();
        for step in &self.steps {
            match places.get(step.id).and_then(|at| groups.get_mut(*at)) {
                Some((_, group)) => group.push(*step),
                None => {
                    places.insert(step.id, groups.len());
                    groups.push((step.id, vec![*step]));
                }
            }
        }
        groups
    }

    /// The fingerprint of what a step is, what leads into it and where it leads, never where its
    /// card sits (`describeStep`); none for a step the graph does not have.
    pub(super) fn fingerprint_of(
        &self,
        step_id: &str,
        fingerprints: &StepFingerprints,
    ) -> Option<String> {
        let steps: Vec<StoredStep<'_>> = self
            .steps
            .iter()
            .filter(|step| step.id == step_id)
            .copied()
            .collect();
        if steps.is_empty() {
            return None;
        }
        let keys_where = |is_meant: &dyn Fn(&StoredConnection<'_>) -> bool| {
            let mut keys: Vec<String> = self
                .connections
                .iter()
                .filter(|connection| is_meant(connection))
                .map(StoredConnection::key)
                .collect();
            keys.sort_by(|a, b| js_order(a, b));
            JsValue::Array(keys.into_iter().map(JsValue::String).collect())
        };
        // In the order `stableStringify` writes the names.
        let described = object_of([
            (
                "leadsTo",
                keys_where(&|connection| connection.from == step_id),
            ),
            (
                "ledInto",
                keys_where(&|connection| connection.to == step_id),
            ),
            ("step", JsValue::String(content_key(&steps))),
        ]);
        Some(fingerprints.of(&js_json::stringify(&described)))
    }
}

/// Whether a setting has no value, as one that is left out (`getSettingsKey`).
fn is_unset(value: &Value) -> bool {
    value.is_null() || value.as_str() == Some("")
}

/// A setting's value as text that is the same for two that say the same thing, whichever order
/// they are written in, and whether the JSON of an editor is kept as its text or as the value
/// (`getDraftValueKey`).
fn write_value_key(out: &mut String, value: &JsValue, levels: usize) {
    match value {
        JsValue::String(text) => match js_json::parse_levels(text, levels) {
            Some(parsed) => write_value_key(out, &parsed, levels),
            None => js_json::write_string(out, text),
        },
        JsValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value_key(out, item, levels.saturating_sub(1));
            }
            out.push(']');
        }
        JsValue::Object(fields) => {
            let mut keys = fields.keys();
            keys.sort_by(|a, b| js_order(a, b));
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                js_json::write_string(out, key);
                out.push(':');
                let field = fields.get(key).unwrap_or(&JsValue::Null);
                write_value_key(out, field, levels.saturating_sub(1));
            }
            out.push('}');
        }
        other => out.push_str(&js_json::stringify(other)),
    }
}

/// Whether two values of a setting say the same thing.
pub(super) fn is_same_value(one: &Value, other: &Value) -> bool {
    let key_of = |value: &Value| {
        let mut key = String::new();
        write_value_key(&mut key, &JsValue::from(value), MAX_SETTING_LEVELS);
        key
    };
    key_of(one) == key_of(other)
}

/// A step's settings as text, one that has no value as one left out (`getSettingsKey`).
fn settings_key(settings: Option<&Map<String, Value>>) -> String {
    let set = settings
        .into_iter()
        .flatten()
        .filter(|(_, value)| !is_unset(value))
        .map(|(setting_id, value)| (setting_id.as_str(), JsValue::from(value)));
    let mut key = String::new();
    write_value_key(&mut key, &object_of(set), MAX_SETTING_LEVELS);
    key
}

/// What steps of one id are, as text: their components and their settings
/// (`getStepContentKey`).
pub(super) fn content_key(steps: &[StoredStep<'_>]) -> String {
    js_json::stringify(&JsValue::Array(
        steps
            .iter()
            .map(|step| {
                JsValue::Array(vec![
                    JsValue::String(step.component_id.to_string()),
                    JsValue::String(settings_key(step.arguments)),
                ])
            })
            .collect(),
    ))
}

/// A saved graph as a draft: what is read to change it, with no saved secret in it
/// (`getDraftFromGraph`).
pub(crate) fn draft_from_graph(graph: Option<&Value>) -> WorkflowDraft {
    let stored = StoredSteps::read(graph);
    WorkflowDraft {
        steps: stored
            .steps
            .iter()
            .map(|step| WorkflowDraftStep {
                id: step.id.to_string(),
                component_id: step.component_id.to_string(),
                arguments: Some(settings_as_shown(step)),
            })
            .collect(),
        connections: stored
            .connections
            .iter()
            .map(|connection| WorkflowDraftConnection {
                from: connection.from.to_string(),
                to: connection.to.to_string(),
                from_output: (!connection.output.is_empty()).then(|| connection.output.to_string()),
            })
            .collect(),
    }
}

/// A step's settings, each secret among them hidden.
fn settings_as_shown(step: &StoredStep<'_>) -> Map<String, Value> {
    let component = catalog().component(step.component_id);
    let is_secret = |setting_id: &str| {
        component
            .and_then(|component| component.argument(setting_id))
            .is_some_and(|argument| argument.input_type == "Password")
    };
    step.arguments
        .into_iter()
        .flatten()
        .map(|(setting_id, value)| {
            let shown = if is_secret(setting_id) && !is_unset(value) {
                Value::from(HIDDEN_SECRET_VALUE)
            } else {
                value.clone()
            };
            (setting_id.clone(), shown)
        })
        .collect()
}

/// What a change does to the steps of a workflow, by the Builder's titles for them
/// (`WorkflowDraftChanges`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StepChanges {
    /// The steps it adds, one that is made another component among them.
    pub(crate) added: Vec<String>,
    /// The steps it takes out.
    pub(crate) removed: Vec<String>,
    /// The steps whose settings, or what they lead to, it changes.
    pub(crate) changed: Vec<String>,
}

/// What the graph `after` does to the steps of `before` (`describeDraftChanges`), compared as
/// they are saved: a secret that is replaced is a change, though neither is shown.
pub(crate) fn step_changes(before: Option<&Value>, after: Option<&Value>) -> StepChanges {
    let before = StoredSteps::read(before);
    let after = StoredSteps::read(after);
    let same_step = |steps: &StoredSteps<'_>, step: &StoredStep<'_>| {
        steps
            .steps
            .iter()
            .any(|other| other.id == step.id && other.component_id == step.component_id)
    };
    let settings_before = |step: &StoredStep<'_>| {
        before
            .steps
            .iter()
            .rfind(|other| other.id == step.id)
            .map(|other| settings_key(other.arguments))
    };
    let leads_elsewhere = steps_that_lead_elsewhere(&before, &after);
    let mut changes = StepChanges::default();
    for step in &after.steps {
        let title = || title_of_step(step.component_id);
        if !same_step(&before, step) {
            changes.added.push(title());
        } else if settings_before(step) != Some(settings_key(step.arguments))
            || leads_elsewhere.contains(step.id)
        {
            changes.changed.push(title());
        }
    }
    for step in &before.steps {
        if !same_step(&after, step) {
            changes.removed.push(title_of_step(step.component_id));
        }
    }
    changes
}

/// The steps that no longer lead to a step they led to, or lead to one they did not, where both
/// steps stay. A step put in between the two, or taken out from between them, says so itself.
fn steps_that_lead_elsewhere<'a>(
    before: &StoredSteps<'a>,
    after: &StoredSteps<'a>,
) -> HashSet<&'a str> {
    fn ids<'a>(steps: &StoredSteps<'a>) -> HashSet<&'a str> {
        steps.steps.iter().map(|step| step.id).collect()
    }
    fn only_in<'a>(
        these: &StoredSteps<'a>,
        those: &StoredSteps<'a>,
        ids_there: &HashSet<&'a str>,
    ) -> Vec<&'a str> {
        let there: HashSet<StoredConnection<'_>> = those.connections.iter().copied().collect();
        these
            .connections
            .iter()
            .filter(|connection| !there.contains(connection))
            .filter(|connection| {
                ids_there.contains(connection.from) && ids_there.contains(connection.to)
            })
            .map(|connection| (connection.from, connection.output))
            .filter(|(from, output)| {
                // The same output leads to a step only the other graph has.
                let ids_here = ids(these);
                !those.connections.iter().any(|other| {
                    other.from == *from && other.output == *output && !ids_here.contains(other.to)
                })
            })
            .map(|(from, _)| from)
            .collect()
    }
    let (ids_before, ids_after) = (ids(before), ids(after));
    only_in(before, after, &ids_after)
        .into_iter()
        .chain(only_in(after, before, &ids_before))
        .collect()
}
