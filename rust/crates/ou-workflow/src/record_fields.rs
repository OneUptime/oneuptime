//! What a `{{...}}` that found nothing reads of a record that an earlier step returned (Node's
//! `Types/Workflow/EmptyValues`), which says what becomes of it:
//!
//! - A field that the step does not pass on is empty, and a mistake: a warning says where to add
//!   it.
//! - A key that a JSON field of the record does not hold, such as a custom field, is empty, and
//!   nothing is wrong.
//! - A field that no such record has is mistyped. It stays as it is written, for somebody to see.
//!
//! Of anything else nothing can be said: a step that did not run, a value that is no record.

use crate::builder::catalog::{self, Component};
use crate::builder::passed_on_fields::{
    field_path_in_record, field_path_segments, is_field_passed_on, names_fields_under,
    passes_on_only_the_id, selected_column_ids, SELECT_FIELDS_NAME,
};
use crate::builder::template_syntax::{parse_reference_path, path_past_return_value};
use crate::js::js_trim;
use crate::template::ANY_ITEM;
use crate::types::WorkflowGraph;
use ou_config::each_once;
use ou_config::js_json::JsValue;
use ou_db_pg::{find_column, find_relation, find_table, target_table_of};
use ou_schema_ir::PgTableDescriptor;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Why a reference to a field of a record found nothing (`RecordFieldReadingKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// The step does not pass the field on.
    NotPassedOn,
    /// The step's trigger has the ID and nothing else: the record is gone.
    RecordGone,
    /// A JSON field holds no such key.
    NotInJsonField,
    /// Records of that kind have no such field.
    NoSuchField,
}

/// A field of a record that a reference reads and that is not there (`RecordFieldReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordField {
    reading: Reading,
    /// What the Builder calls the step.
    step: &'static str,
    /// The field: "monitor.name".
    path: String,
}

impl RecordField {
    /// Whether the reference comes through empty (`isEmptyRecordField`).
    fn is_empty(&self) -> bool {
        self.reading != Reading::NoSuchField
    }

    /// Whether that is a mistake in the workflow.
    fn is_left_out(&self) -> bool {
        matches!(self.reading, Reading::NotPassedOn | Reading::RecordGone)
    }

    /// What a warning says to do about it (`whatToDoAboutRecordField`).
    fn what_to_do(&self) -> String {
        let Self {
            reading,
            step,
            path,
        } = self;
        match reading {
            Reading::NotPassedOn => format!(
                "\"{step}\" does not pass on {path}. Add it to that step's {SELECT_FIELDS_NAME}."
            ),
            Reading::RecordGone => {
                format!("\"{step}\" passes on only the ID: the record is already gone.")
            }
            Reading::NotInJsonField => format!("The record \"{step}\" returned holds no {path}."),
            Reading::NoSuchField => {
                format!("\"{step}\" returns no field called {path}. Check its spelling.")
            }
        }
    }
}

/// A step that returns records, and what it passes on of them.
struct RecordStep {
    component: &'static Component,
    table: &'static PgTableDescriptor,
    is_record_gone: bool,
    /// None when that cannot be told.
    passed_on: Option<BTreeSet<String>>,
}

impl RecordStep {
    /// The step `id` of `graph`, if it is one.
    fn of(graph: &WorkflowGraph, id: &str) -> Option<Self> {
        let node = graph.find_node(id)?;
        let component = catalog::component(&node.component_id)?;
        Some(Self {
            component,
            table: find_table(component.table_name.as_deref()?)?,
            is_record_gone: passes_on_only_the_id(&component.id),
            passed_on: selected_column_ids(&component.id, component, &node.arguments),
        })
    }

    /// Why the field at `path` of its record is not there, as far as that can be told.
    fn reading(&self, path: &str) -> Option<Reading> {
        let names: Vec<&str> = field_path_segments(path).collect();
        let field = names.first().copied().unwrap_or_default();
        let related_field = names.get(1).copied().unwrap_or_default();
        let relation = find_relation(self.table, field);
        let mut column = find_column(self.table, field);
        if column.is_none() && relation.is_none() {
            return Some(Reading::NoSuchField);
        }
        let related = relation.and_then(target_table_of);
        let related = related.filter(|_| !related_field.is_empty());
        if let Some(related) = related {
            column = find_column(related, related_field);
            if column.is_none() && find_relation(related, related_field).is_none() {
                return Some(Reading::NoSuchField);
            }
        }
        let is_json = column.is_some_and(|column| column.column_type == Some("JSON"));
        let is_key = is_json && names.len() > 1 + usize::from(related.is_some());
        // A related record that is asked for without naming a field comes with its ID alone.
        let reads_related_field = related.is_some() && (names.len() == 2 || is_key);
        let is_left_out = |ids: &BTreeSet<String>| {
            !is_field_passed_on(ids, path)
                || (reads_related_field && ids.contains(field) && !names_fields_under(ids, field))
        };
        if self.passed_on.as_ref().is_some_and(is_left_out) {
            return Some(match self.is_record_gone {
                true => Reading::RecordGone,
                false => Reading::NotPassedOn,
            });
        }
        is_key.then_some(Reading::NotInJsonField)
    }
}

/// The fields of earlier steps' records that the references of one setting read.
pub(crate) struct RecordFields<'a> {
    graph: &'a WorkflowGraph,
    /// What each step returned, by its id.
    returned: &'a BTreeMap<String, JsValue>,
    steps: RefCell<HashMap<String, Option<RecordStep>>>,
    /// Whether what a path reads is empty, by the path.
    answers: RefCell<HashMap<String, bool>>,
    /// The fields that are not there, by the reference as it is written: one in a loop may read
    /// more than one record.
    fields: RefCell<HashMap<String, Vec<RecordField>>>,
}

impl<'a> RecordFields<'a> {
    pub(crate) fn new(graph: &'a WorkflowGraph, returned: &'a BTreeMap<String, JsValue>) -> Self {
        Self {
            graph,
            returned,
            steps: RefCell::default(),
            answers: RefCell::default(),
            fields: RefCell::default(),
        }
    }

    /// Whether the reference `written`, which found nothing at `path`, comes through empty. `path`
    /// starts at the run's values, with [`ANY_ITEM`] for an item of a list that a loop goes over.
    pub(crate) fn is_empty(&self, written: &str, path: &str) -> bool {
        if let Some(is_empty) = self.answers.borrow().get(path) {
            return *is_empty;
        }
        let field = self.read(path);
        let is_empty = field.as_ref().is_some_and(RecordField::is_empty);
        self.answers.borrow_mut().insert(path.to_string(), is_empty);
        if let Some(field) = field {
            let mut fields = self.fields.borrow_mut();
            fields.entry(written.to_string()).or_default().push(field);
        }
        is_empty
    }

    /// What to do about the reference `written`, which came through empty, when its step does not
    /// pass the field on.
    pub(crate) fn what_to_add(&self, written: &str) -> Option<String> {
        let fields = self.fields.borrow();
        let left_out = fields.get(written)?.iter().filter(|of| of.is_left_out());
        let sentences = each_once(left_out.map(RecordField::what_to_do));
        (!sentences.is_empty()).then(|| sentences.join(" "))
    }

    /// What to do about references that were left as they are written, each with its braces.
    pub(crate) fn what_to_check(&self, references: &[String]) -> String {
        let fields = self.fields.borrow();
        let about = |reference: &String| {
            let written = js_trim(reference.strip_prefix("{{")?.strip_suffix("}}")?);
            let known = fields.get(written).and_then(|of| of.first()).cloned();
            let field = known.or_else(|| self.read(written))?;
            Some(field.what_to_do())
        };
        let sentences = each_once(references.iter().filter_map(about));
        if sentences.is_empty() {
            return "Check the step id and the return value name.".to_string();
        }
        sentences.join(" ")
    }

    /// What `path` reads of a record that a step returned, when it reads one and that field is
    /// not there (`readRecordField`).
    fn read(&self, path: &str) -> Option<RecordField> {
        let parsed = parse_reference_path(path);
        let (step_id, value_id) = (parsed.component_id?, parsed.return_value_id?);
        self.returned.get(&step_id)?.get(&value_id)?;
        let mut steps = self.steps.borrow_mut();
        let step = steps
            .entry(step_id)
            .or_insert_with_key(|id| RecordStep::of(self.graph, id))
            .as_ref()?;
        let mut values = step.component.return_values.iter();
        let value = values.find(|value| value.id == value_id);
        let field = field_path_in_record(value, &path_past_return_value(path))?;
        Some(RecordField {
            reading: step.reading(&field).filter(|_| !field.is_empty())?,
            step: &step.component.title,
            path: field.replace(ANY_ITEM, ""),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::WorkflowNode;
    use serde_json::{json, Value};

    /// A workflow with one step, `step-1`.
    fn workflow(component: &str, select: &Value) -> WorkflowGraph {
        let step = WorkflowNode {
            id: "step-1".to_string(),
            component_id: component.to_string(),
            is_trigger: false,
            arguments: [("select".to_string(), select.clone())]
                .into_iter()
                .collect(),
            title: None,
        };
        WorkflowGraph {
            nodes: vec![step],
            edges: Vec::new(),
        }
    }

    fn returned(values: Value) -> BTreeMap<String, JsValue> {
        BTreeMap::from([("step-1".to_string(), values.into())])
    }

    fn passes_on() -> Value {
        json!({
            "title": true, "customFields": true,
            "monitor": { "name": true }, "labels": { "name": true }
        })
    }

    /// What `path`, past the step's values, reads of a record that is not there.
    fn read(component: &str, select: &Value, path: &str) -> Option<(Reading, String)> {
        let values = json!({ "model": {}, "models": [{}], "items-deleted": 3, "error": "x" });
        let values = returned(values);
        let path = format!("local.components.step-1.returnValues.{path}");
        RecordFields::new(&workflow(component, select), &values)
            .read(&path)
            .map(|field| (field.reading, field.path))
    }

    #[test]
    fn a_reference_that_found_nothing_reads_a_field_of_a_steps_record() {
        use Reading::{NoSuchField, NotInJsonField, NotPassedOn, RecordGone};
        let of_alerts = [
            ("model.description", NotPassedOn, "description"),
            (
                "model.currentAlertState.name",
                NotPassedOn,
                "currentAlertState.name",
            ),
            (
                "model.monitor.description",
                NotPassedOn,
                "monitor.description",
            ),
            (
                "model.customFields.Impact",
                NotInJsonField,
                "customFields.Impact",
            ),
            // Somebody's own name for a custom field, in any language.
            (
                "model.customFields.影響",
                NotInJsonField,
                "customFields.影響",
            ),
            (
                "model.customFields.Release 1.2",
                NotInJsonField,
                "customFields.Release 1.2",
            ),
            ("model.monitorr.name", NoSuchField, "monitorr.name"),
            ("model.monitor.nmae", NoSuchField, "monitor.nmae"),
        ];
        for (path, reading, field) in of_alerts {
            assert_eq!(
                read("alert-on-create", &passes_on(), path),
                Some((reading, field.to_string())),
                "{path}"
            );
        }

        let others = [
            (
                "alert-find-many",
                json!({ "title": true }),
                "models[0].description",
                NotPassedOn,
                "description",
            ),
            (
                "alert-on-delete",
                Value::Null,
                "model.title",
                RecordGone,
                "title",
            ),
            (
                "incident-on-create",
                json!("{\"title\": true}"),
                "model.currentIncidentState.name",
                NotPassedOn,
                "currentIncidentState.name",
            ),
            // A related record that is asked for as a whole comes with its ID alone.
            (
                "alert-on-create",
                json!({ "alertSeverity": true }),
                "model.alertSeverity.name",
                NotPassedOn,
                "alertSeverity.name",
            ),
            (
                "alert-on-create",
                json!({ "labels": true }),
                "model.labels[0].name",
                NotPassedOn,
                "labels[0].name",
            ),
            // The custom fields of a related record.
            (
                "alert-on-create",
                json!({ "monitor": true }),
                "model.monitor.customFields.Region",
                NotPassedOn,
                "monitor.customFields.Region",
            ),
            (
                "alert-on-create",
                json!({ "monitor": { "customFields": true } }),
                "model.monitor.customFields.Region",
                NotInJsonField,
                "monitor.customFields.Region",
            ),
            // An item that a loop is at.
            (
                "alert-find-many",
                json!({ "labels": true }),
                "models[].labels[].name",
                NotPassedOn,
                "labels.name",
            ),
            (
                "alert-find-many",
                json!({ "customFields": true }),
                "models[].customFields.Impact",
                NotInJsonField,
                "customFields.Impact",
            ),
        ];
        for (component, select, path, reading, field) in others {
            assert_eq!(
                read(component, &select, path),
                Some((reading, field.to_string())),
                "{component} {select} {path}"
            );
        }
    }

    #[test]
    fn nothing_is_said_of_a_field_that_was_passed_on_or_of_anything_that_is_no_record() {
        let of_alerts = [
            "model",
            "model._id",
            "model.title",
            "model.monitor.name",
            "model.monitor.name.first",
            "model.customFields",
            "models.length",
            "gone.title",
        ];
        for path in of_alerts {
            assert_eq!(read("alert-on-create", &passes_on(), path), None, "{path}");
        }
        for (component, select, path) in [
            // What is passed on cannot be read.
            ("alert-on-create", json!("{broken"), "model.description"),
            ("alert-on-create", json!("{broken"), "model.monitor.name"),
            (
                "alert-delete-many",
                Value::Null,
                "items-deleted.description",
            ),
            (
                "slack-send-message-to-channel",
                Value::Null,
                "error.description",
            ),
            ("a-step-of-tomorrow", Value::Null, "model.description"),
        ] {
            assert_eq!(read(component, &select, path), None, "{component} {path}");
        }

        let graph = workflow("alert-on-create", &passes_on());
        let values = returned(json!({ "model": null }));
        let fields = RecordFields::new(&graph, &values);
        for path in [
            "",
            "local.variables.x",
            "global.variables.x",
            "local.componets.step-1.returnValues.model.description",
            "local.components.step-2.returnValues.model.description",
        ] {
            assert_eq!(fields.read(path), None, "{path}");
        }
        // A step that found no record returned that; one that did not run returned nothing.
        let description = "local.components.step-1.returnValues.model.description";
        assert!(fields.read(description).is_some());
        for nothing in [BTreeMap::new(), returned(json!({}))] {
            assert_eq!(RecordFields::new(&graph, &nothing).read(description), None);
        }
    }

    #[test]
    fn a_warning_says_what_to_do_about_a_field() {
        let about = |component: &str, path: &str| {
            let values = returned(json!({ "model": {}, "models": [] }));
            let graph = workflow(component, &passes_on());
            let fields = RecordFields::new(&graph, &values);
            let path = format!("local.components.step-1.returnValues.{path}");
            let is_empty = fields.is_empty(&path, &path);
            let left = fields.what_to_check(&[format!("{{{{{path}}}}}")]);
            (is_empty, fields.what_to_add(&path), left)
        };
        let description = "\"On Create Alert\" does not pass on description. Add it to that step's Fields to pass on.";
        let gone = "\"On Delete Alert\" passes on only the ID: the record is already gone.";
        let impact = "The record \"On Create Alert\" returned holds no customFields.Impact.";
        let typo = "\"On Create Alert\" returns no field called titel. Check its spelling.";
        let unknown = "Check the step id and the return value name.";
        for (component, path, is_empty, to_add, to_check) in [
            (
                "alert-on-create",
                "model.description",
                true,
                Some(description),
                description,
            ),
            ("alert-on-delete", "model.title", true, Some(gone), gone),
            (
                "alert-on-create",
                "model.customFields.Impact",
                true,
                None,
                impact,
            ),
            ("alert-on-create", "model.titel", false, None, typo),
            ("alert-on-create", "modle.title", false, None, unknown),
        ] {
            assert_eq!(
                about(component, path),
                (is_empty, to_add.map(str::to_string), to_check.to_string()),
                "{path}"
            );
        }

        // One name in two loops, each over another step's records; and one that no item has.
        let values = returned(json!({ "models": [] }));
        let graph = workflow("alert-find-many", &json!({ "labels": { "color": true } }));
        let fields = RecordFields::new(&graph, &values);
        let models = "local.components.step-1.returnValues.models[]";
        assert!(fields.is_empty("name", &format!("{models}.labels[].name")));
        assert!(!fields.is_empty("name", &format!("{models}.name")));
        assert!(!fields.is_empty("name", "name"));
        assert_eq!(
            fields.what_to_add("name").as_deref(),
            Some("\"Find Many Alerts\" does not pass on labels.name. Add it to that step's Fields to pass on.")
        );
        assert!(!fields.is_empty("titel", &format!("{models}.titel")));
        assert_eq!(
            fields.what_to_check(&["{{titel}}".to_string(), "{{ x }}".to_string()]),
            "\"Find Many Alerts\" returns no field called titel. Check its spelling."
        );
    }
}
