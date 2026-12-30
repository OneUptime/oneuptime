//! A workflow's steps as the model is shown them, and what it writes back of them (Node's
//! `describeWorkflowSteps` and `isReadBackHidden`).
//!
//! A saved secret reads `[hidden]`, what looks like one, or like somebody's address, reads
//! `[redacted...]`, and data embedded in a setting is left out with a note in its place. A
//! setting written back so stays as it is saved, whole: what the model could not read it cannot
//! write.

use std::borrow::Cow;

use ou_config::js_json::{self, JsValue};
use ou_workflow::builder::{catalog, read_workflow_draft, WorkflowDraft, WorkflowDraftStep};
use serde_json::Value;

use super::stored::{draft_from_graph, is_same_value, object_of, HIDDEN_SECRET_VALUE};
use super::title_of_step;
use crate::prompt_text::find_note;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// What a value reads as once a secret was taken out of it (`REDACTED_VALUE_MARK`).
const REDACTED_VALUE_MARK: &str = "[redacted";

/// The steps and connections of a workflow as `update_workflow` takes them: the draft of the
/// whole workflow as JSON, its secrets out.
pub(crate) fn steps_as_shown(graph: Option<&Value>) -> String {
    let draft = draft_from_graph(graph);
    let steps = draft.steps.into_iter().map(|step| {
        let arguments = Value::Object(step.arguments.unwrap_or_default());
        object_of([
            ("id", JsValue::String(step.id)),
            ("componentId", JsValue::String(step.component_id)),
            ("arguments", JsValue::from(&arguments)),
        ])
    });
    let connections = draft.connections.into_iter().map(|connection| {
        let ends = [("from", Some(connection.from)), ("to", Some(connection.to))];
        let output = [("fromOutput", connection.from_output)];
        let written = ends.into_iter().chain(output);
        object_of(written.filter_map(|(key, value)| Some((key, JsValue::String(value?)))))
    });
    let whole = js_json::stringify(&object_of([
        ("steps", JsValue::Array(steps.collect())),
        ("connections", JsValue::Array(connections.collect())),
    ]));
    ToolResultSerializer::redact_and_omit_embedded_data(&whole, RedactionOptions::default()).text
}

/// A setting's value as the text it is searched in.
fn text_of(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

/// Whether a part of the value was hidden from the model that wrote it.
fn has_hidden_part(value: &Value) -> bool {
    let text = text_of(value);
    text == HIDDEN_SECRET_VALUE || text.contains(REDACTED_VALUE_MARK) || find_note(&text).is_some()
}

/// The draft with each setting that has a note of left out data in it reading as hidden, as the
/// builder knows one, so that what is saved stays.
pub(crate) fn with_left_out_data_hidden(mut draft: WorkflowDraft) -> WorkflowDraft {
    for step in &mut draft.steps {
        for (_, value) in step.arguments.iter_mut().flatten() {
            if find_note(&text_of(value)).is_some() {
                *value = Value::from(HIDDEN_SECRET_VALUE);
            }
        }
    }
    draft
}

/// The settings a draft gives a new value with a part in it that was hidden from the model, by
/// step and by the Builder's name for them: none of these is saved. One written back as it is
/// shown is no change.
pub(crate) fn settings_not_written(draft: &WorkflowDraft, graph: Option<&Value>) -> Vec<String> {
    let shown = serde_json::from_str::<Value>(&steps_as_shown(graph));
    // Text the redaction left as no JSON tells nothing of what was shown.
    let Some(shown) = shown
        .ok()
        .as_ref()
        .and_then(Value::as_object)
        .map(read_workflow_draft)
    else {
        return Vec::new();
    };
    let is_as_shown = |step: &WorkflowDraftStep, setting_id: &str, value: &Value| {
        shown
            .steps
            .iter()
            .find(|other| other.id == step.id && other.component_id == step.component_id)
            .and_then(|other| other.arguments.as_ref()?.get(setting_id))
            .is_some_and(|as_shown| is_same_value(as_shown, value))
    };
    let mut named = Vec::new();
    for step in &draft.steps {
        for (setting_id, value) in step.arguments.iter().flatten() {
            if has_hidden_part(value) && !is_as_shown(step, setting_id, value) {
                let setting = catalog()
                    .component(&step.component_id)
                    .and_then(|component| component.argument(setting_id))
                    .map_or(setting_id.as_str(), |argument| argument.name.as_str());
                named.push(format!(
                    "\"{setting}\" of \"{}\" ({})",
                    title_of_step(&step.component_id),
                    step.id
                ));
            }
        }
    }
    named
}
