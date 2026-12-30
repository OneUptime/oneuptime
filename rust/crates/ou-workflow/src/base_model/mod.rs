//! The database record steps and triggers, as Node's
//! `Server/Types/Workflow/Components/BaseModel` runs them: Find, Create,
//! Update and Delete One or Many, and On Create, On Update, On Delete and
//! On Create or Update.
//!
//! The steps read and check their arguments, name their outputs and word
//! their failures as Node's do. A failure Node's step reports with
//! `options.onError` (an argument missing, or not an object) takes the
//! Error output there and then stops the run; here it is the step's error,
//! which stops the run. Anything else that fails (text that is not JSON, a
//! Skip or Limit below zero, the store refusing) takes the Error output
//! with no values and the reason, as Node's does, and the run goes on.
//!
//! A trigger passes on the record its event carried, or, given fields to
//! pass on, reads them again from the store. A private record, or one that
//! belongs to one, stops the run.
//!
//! A [`BaseModelStore`] stands for the database. Where Node leaves a thing
//! to the database, this does what the database does with it: a query
//! reads `"id"` as the `"_id"` column, a step reads and writes the run's
//! project only, a select returns the fields it names (each but those set
//! to `false`) and `_id`, Limit `0` acts on no record, and a Limit or Skip
//! that is given and is not a number takes the Error output. A model holds only
//! the table's columns, as Node's `toJSON` writes it: an ID, a date, a name
//! and the other values Node has a type for with that type
//! (`{"_type": "DateTime", "value": "2026-12-23T13:52:44.018Z"}`), so that
//! `{{...model.createdAt.value}}` and a script's `model.createdAt.value`
//! read what they read there, in milliseconds and UTC. A query and a record
//! to write take such a value as what it holds. The store decides which record
//! comes first, and so which one a One step acts on and what Skip skips:
//! Node's database reads the newest first. A log that names keys names them
//! in `serde_json`'s order, sorted, not in the order they were written.
//!
//! What the database refuses is told with what the step was held to: what the
//! workflow runs as, or the project's plan ([`refusals`]). Text that cannot be
//! read as JSON fails with `serde_json`'s message.

mod affected_resources;
mod records;
mod refusals;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;

use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::rows_kept::rows_kept;
use ou_db_pg::unwrap_typed_wire_scalar;
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use ou_wire::{length_of_held_bytes, AsSent};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::builder::passed_on_fields::SELECT_FIELDS_NAME;
use crate::components::{
    pascal_case_to_dashes, workflow_private_record_refusal, BaseModelStore, ComponentCategory,
    ComponentDescriptor, ComponentRunOutcome, PRIVATE_RECORD_TABLES,
};
use crate::js;
use crate::json_tolerant::parse_tolerant_json;
use crate::principal::RunPrincipal;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

pub(crate) use affected_resources::link_affected_resources_setting;
use records::{create_many, create_one, delete, find, update};
use refusals::{describe, tip, title_of};
pub(crate) use refusals::{describe as describe_refusal, why_it_failed};

/// The most records a step reads or writes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: f64 = 10_000.0;

/// How many records a step reads or writes when Limit is not a number.
const DEFAULT_LIMIT: f64 = 10.0;

/// What Node's `logComponentError` writes before the reason.
pub(crate) const ERROR_RUNNING_COMPONENT: &str = "Error running component";

/// What JavaScript says when a step reads the keys of a JSON `null`.
const NULL_DOCUMENT: &str = "Cannot read properties of null (reading '_id')";

/// The return value of On Create or Update that says which it was.
const WHAT_HAPPENED_ID: &str = "what-happened";

/// The most bytes of files that a step hands on, with a number for each.
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// How many characters of a value a message quotes (`QUOTED_VALUE_MAX_LENGTH`).
const QUOTED_VALUE_MAX_LENGTH: usize = 40;

/// What a step's failure does, as Node's database steps fail.
#[derive(Debug)]
enum StepError {
    /// `throw options.onError(...)` inside the step: Node logs it, takes the
    /// Error output and stops the run.
    Refused(String),
    /// Anything else thrown inside the step: it takes the Error output with
    /// the reason and no values.
    Failed(String),
    /// The store refused what the step asked for, or failed: the same, with
    /// what the step was held to.
    Stored(WorkflowError),
}

/// A store's failure, as the step's.
fn store_failed(err: WorkflowError) -> StepError {
    StepError::Stored(err)
}

/// A database step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    FindOne,
    FindMany,
    CreateOne,
    CreateMany,
    UpdateOne,
    UpdateMany,
    DeleteOne,
    DeleteMany,
}

/// A component of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Step(Step),
    /// On Create, On Update or On Delete.
    Trigger,
    /// On Create or Update, which also says which of the two it was.
    CreateOrUpdateTrigger,
}

impl Action {
    /// The action of `component_id` on `table`, as `{model-id}-{action}`.
    fn of(component_id: &str, table: Table) -> Option<Self> {
        let model_id = pascal_case_to_dashes(table.descriptor.table_name);
        let action = component_id.strip_prefix(&model_id)?.strip_prefix('-')?;
        Some(match action {
            "find-one" => Self::Step(Step::FindOne),
            "find-many" => Self::Step(Step::FindMany),
            "create-one" => Self::Step(Step::CreateOne),
            "create-many" => Self::Step(Step::CreateMany),
            "update-one" => Self::Step(Step::UpdateOne),
            "update-many" => Self::Step(Step::UpdateMany),
            "delete-one" => Self::Step(Step::DeleteOne),
            "delete-many" => Self::Step(Step::DeleteMany),
            "on-create" | "on-update" | "on-delete" => Self::Trigger,
            "on-create-or-update" => Self::CreateOrUpdateTrigger,
            _ => return None,
        })
    }
}

/// A table and what Node's model knows of it.
#[derive(Debug, Clone, Copy)]
struct Table {
    descriptor: &'static PgTableDescriptor,
}

impl Table {
    /// The table named `table_name` in the schema.
    fn find(table_name: &str) -> Option<Self> {
        pg_tables()
            .iter()
            .find(|descriptor| descriptor.table_name == table_name)
            .map(|descriptor| Self { descriptor })
    }

    fn name(self) -> &'static str {
        self.descriptor.table_name
    }

    /// `model.singularName || fallback`.
    fn singular_or(self, fallback: &'static str) -> &'static str {
        Some(self.descriptor.singular_name)
            .filter(|name| !name.is_empty())
            .unwrap_or(fallback)
    }

    /// What a run is told of the `count` records its delete left, if it left any.
    fn kept_on_delete(self, count: u64) -> Option<String> {
        let kept = rows_kept(self.name()).filter(|_| count > 0)?;
        let one = self.singular_or(self.name());
        let many = Some(self.descriptor.plural_name).filter(|name| !name.is_empty());
        Some(kept.describe(count, one, many.unwrap_or(one)))
    }

    /// Whether the model has a field `key`: a column, or a related record.
    fn is_column(self, key: &str) -> bool {
        self.descriptor
            .columns()
            .iter()
            .any(|column| column.name == key)
            || self
                .descriptor
                .relations()
                .iter()
                .any(|relation| relation.property_name == key)
    }

    /// The table of the records the field `key` relates to, and whether
    /// the field holds a list of them (Node's `EntityArray`) or one
    /// (`Entity`).
    fn relation(self, key: &str) -> Option<(Self, bool)> {
        let relation = self
            .descriptor
            .relations()
            .iter()
            .find(|relation| relation.property_name == key)?;
        let related = Self::find(relation.target_table)?;
        Some((related, relation.relation_type == "many-to-many"))
    }

    /// Whether `key` writes the record's project: the tenant column, or the
    /// related record that is kept in it (`withoutTenantColumn`).
    fn writes_tenant_column(self, key: &str) -> bool {
        self.descriptor.tenant_column.is_some_and(|tenant| {
            key == tenant
                || self.descriptor.relations().iter().any(|relation| {
                    relation.property_name == key && relation.join_column == Some(tenant)
                })
        })
    }

    /// `describeModelColumns`: every field, in the order JavaScript's
    /// `localeCompare` puts them.
    fn describe_columns(self) -> String {
        let mut names: Vec<&str> = self
            .descriptor
            .columns()
            .iter()
            .map(|column| column.name)
            .chain(
                self.descriptor
                    .relations()
                    .iter()
                    .map(|relation| relation.property_name),
            )
            .collect();
        names.sort_by(|a, b| locale_order(a, b));
        names.join(", ")
    }

    /// `query[tenantColumn] = projectId`: a step reads and writes its run's
    /// project only.
    fn in_project(self, mut fields: Map<String, Value>, project_id: &str) -> Map<String, Value> {
        fields.extend(
            self.descriptor
                .tenant_column
                .map(|tenant| (tenant.to_string(), json!(project_id))),
        );
        fields
    }

    /// The record as Node's `toJSON` writes a model: its columns only, and
    /// each of a list of related records as a model of its own, each value
    /// Node has a type for with that type. With a select, the fields it
    /// names and `_id`, as the database returns them.
    fn model(self, record: Value, select: Option<&Map<String, Value>>) -> Value {
        Value::Object(encode_row_for_wire(
            self.descriptor,
            self.selected(record, select),
        ))
    }

    /// The fields of [`Table::model`], with the values the store holds.
    fn selected(self, record: Value, select: Option<&Map<String, Value>>) -> Map<String, Value> {
        entries_of(record)
            .into_iter()
            .filter(|(key, _)| self.is_column(key))
            .filter(|(key, _)| {
                select.is_none_or(|select| key == "_id" || select.get(key).is_some_and(is_selected))
            })
            .map(|(key, value)| {
                let nested_select = select.and_then(|s| s.get(&key)).and_then(Value::as_object);
                let value = match (self.relation(&key), value) {
                    (Some((related, true)), Value::Array(items)) if !items.is_empty() => items
                        .into_iter()
                        .map(|item| Value::Object(related.selected(item, nested_select)))
                        .collect(),
                    (Some((related, false)), Value::Object(obj)) if nested_select.is_some() => {
                        Value::Object(related.selected(Value::Object(obj), nested_select))
                    }
                    (_, value) => value,
                };
                (key, value)
            })
            .collect()
    }
}

/// The fields `select` names of a record of the table `table_name`, as a step hands them on
/// ([`Table::model`]).
pub(crate) fn model_of(table_name: &str, record: Value, select: &Map<String, Value>) -> Value {
    match Table::find(table_name) {
        Some(table) => table.model(record, Some(select)),
        None => record,
    }
}

/// Whether a select's value asks for its field: any but `false`, as the
/// database reads a select.
fn is_selected(value: &Value) -> bool {
    value != &Value::Bool(false)
}

/// `values` with the bytes of their files as the API answers them, a number for each.
///
/// # Errors
/// When they are more than a step hands on.
fn with_file_bytes(values: Value) -> Result<Value, String> {
    match length_of_held_bytes(&values) {
        0 => Ok(values),
        1..=MAX_FILE_BYTES => {
            serde_json::to_value(AsSent(&values)).map_err(|error| error.to_string())
        }
        _ => Err(format!(
            "The files in the selected records are larger than {} MB together, which is the most a step can hand on. Leave \"file\" out of Select, or read fewer records.",
            MAX_FILE_BYTES / 1024 / 1024
        )),
    }
}

/// `a.localeCompare(b)` for field names, as ICU orders them: punctuation
/// (`_`) before digits before letters, case aside; where that ties, a lower
/// case letter before an upper case one.
fn locale_order(a: &str, b: &str) -> Ordering {
    fn primary(c: char) -> (u8, char) {
        if c.is_ascii_alphabetic() {
            (2, c.to_ascii_lowercase())
        } else if c.is_ascii_digit() {
            (1, c)
        } else {
            (0, c)
        }
    }
    let case = |text: &str| {
        text.chars()
            .map(|c| c.is_ascii_uppercase())
            .collect::<Vec<_>>()
    };
    a.chars()
        .map(primary)
        .cmp(b.chars().map(primary))
        .then(case(a).cmp(&case(b)))
}

/// `{ ...value }` and `Object.keys(value)` read as JavaScript reads them: an
/// object's fields, a list's items under their indexes, text's characters
/// under theirs (Node counts UTF-16 units, so an emoji is two there), and
/// nothing for anything else.
fn entries_of(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        Value::String(text) => text
            .chars()
            .enumerate()
            .map(|(index, c)| (index.to_string(), Value::String(c.to_string())))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => Map::new(),
    }
}

/// Text read as JSON (with JSON5 fallback for trailing commas, comments, single quotes, and
/// unquoted keys), as Node's `JSONFunctions.parse` reads it.
fn parse_json(text: &str, name: &str) -> Result<Value, String> {
    parse_tolerant_json(text).map_err(|err| format!("{name} could not be read as JSON: {err}"))
}

/// Checks whether `text` contains an unresolved `{{...}}` template reference.
fn find_unresolved_template_ref(text: &str) -> Option<&str> {
    let start = text.find("{{")?;
    let rest = &text[start..];
    let end = rest.find("}}")?;
    Some(&rest[..end + 2])
}

/// Returns `true` when `key` is an ObjectID column on `table`.
fn is_object_id_column(table: Table, key: &str) -> bool {
    if key == "_id" || key == "id" {
        return true;
    }
    table.descriptor.columns().iter().any(|col| {
        col.name == key
            && (col.column_type.is_some_and(|t| {
                t.eq_ignore_ascii_case("Object ID") || t.eq_ignore_ascii_case("ObjectID")
            }) || col.sql_type.eq_ignore_ascii_case("uuid"))
    })
}

/// Refuses unresolved `{{...}}` template references inside ObjectID fields (`UnresolvedIdReference.ts`)
/// so a missing upstream value produces a clear message instead of a raw PostgreSQL UUID error.
fn assert_ids_are_resolved(fields: &Map<String, Value>, table: Table) -> Result<(), StepError> {
    let record_name = table.singular_or(table.name());
    for (key, value) in fields {
        if is_object_id_column(table, key) {
            if let Some(s) = value.as_str() {
                if let Some(expr) = find_unresolved_template_ref(s) {
                    return Err(StepError::Failed(format!(
                        "Field \"{key}\" on {record_name} still holds the unresolved reference {expr}: nothing filled it in when this step ran. Check that the upstream step ran before this one and returned a valid ID."
                    )));
                }
            }
        } else if let Some((related, _)) = table.relation(key) {
            match value {
                Value::Object(obj) => assert_ids_are_resolved(obj, related)?,
                Value::Array(items) => {
                    for item in items {
                        match item {
                            Value::Object(obj) => assert_ids_are_resolved(obj, related)?,
                            Value::String(s) => {
                                if let Some(expr) = find_unresolved_template_ref(s) {
                                    return Err(StepError::Failed(format!(
                                        "Field \"{key}\" on {record_name} still holds the unresolved reference {expr}: nothing filled it in when this step ran."
                                    )));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Value::String(s) => {
                    if let Some(expr) = find_unresolved_template_ref(s) {
                        return Err(StepError::Failed(format!(
                            "Field \"{key}\" on {record_name} still holds the unresolved reference {expr}: nothing filled it in when this step ran."
                        )));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// An object argument (Query, Fields to pass on, JSON Object, Data) as
/// Node's database steps read it: nothing, or anything JavaScript counts as
/// false, is `missing`; text is read as JSON; what JavaScript does not call
/// an object is `not_object`. A list and null are objects to JavaScript.
fn read_document(
    value: Option<&Value>,
    name: &str,
    missing: String,
    not_object: String,
) -> Result<Value, StepError> {
    let Some(value) = value.filter(js::is_truthy) else {
        return Err(StepError::Refused(missing));
    };
    let value = match value {
        Value::String(text) => parse_json(text, name).map_err(StepError::Failed)?,
        other => other.clone(),
    };
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) => Ok(value),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => Err(StepError::Refused(not_object)),
    }
}

/// The keys of a document read by [`read_document`]: JavaScript cannot
/// read the keys of null, and says so in its own words.
fn keys_of(document: Value) -> Result<Map<String, Value>, StepError> {
    match document {
        Value::Null => Err(StepError::Failed(NULL_DOCUMENT.to_string())),
        other => Ok(entries_of(other)),
    }
}

/// `fields` with the values an earlier step's model holds with their type
/// (`{"_type": "ObjectID", "value": ...}`) as what they hold, in related
/// records too (`JSONFunctions.deserialize`).
fn plain_values(fields: Map<String, Value>, table: Table) -> Map<String, Value> {
    let plain = |value: Value| unwrap_typed_wire_scalar(&value).unwrap_or(value);
    fields
        .into_iter()
        .map(|(key, value)| {
            let related = table.relation(&key).map(|(related, _)| related);
            let read = |value: Value| match (plain(value), related) {
                (Value::Object(fields), Some(related)) if !fields.contains_key("_type") => {
                    Value::Object(plain_values(fields, related))
                }
                (value, _) => value,
            };
            let value = match value {
                Value::Array(items) if related.is_some() => items.into_iter().map(read).collect(),
                value => read(value),
            };
            (key, value)
        })
        .collect()
}

/// `normalizeModelKeys`: `"id"` is the `"_id"` column, unless `"_id"` is
/// given too, and so it is inside a related record.
fn normalize_keys(fields: Map<String, Value>, table: Table) -> Map<String, Value> {
    let has_primary_key = fields.contains_key("_id");
    fields
        .into_iter()
        .filter(|(key, _)| !(key == "id" && has_primary_key))
        .map(|(key, value)| {
            let column = if key == "id" { "_id".to_string() } else { key };
            let value = match (value, table.relation(&column)) {
                (Value::Object(fields), Some((related, _))) if !fields.contains_key("_type") => {
                    Value::Object(normalize_keys(fields, related))
                }
                (value, _) => value,
            };
            (column, value)
        })
        .collect()
}

/// `withoutTenantColumn`: what a step writes never moves a record to
/// another project.
fn without_tenant_column(fields: Map<String, Value>, table: Table) -> Map<String, Value> {
    fields
        .into_iter()
        .filter(|(key, _)| !table.writes_tenant_column(key))
        .collect()
}

/// The Query argument of a step, ready for the store.
fn read_query(
    args: &Map<String, Value>,
    table: Table,
    project_id: &str,
) -> Result<Map<String, Value>, StepError> {
    let query = read_document(
        args.get("query"),
        "Query",
        "Query is undefined.".to_string(),
        "Query is should be of type object.".to_string(),
    )?;
    let normalized = normalize_keys(plain_values(keys_of(query)?, table), table);
    assert_ids_are_resolved(&normalized, table)?;
    Ok(table.in_project(normalized, project_id))
}

/// The Fields to pass on (select) argument of a Find step, before its keys
/// are read.
fn read_select(args: &Map<String, Value>) -> Result<Value, StepError> {
    read_document(
        args.get("select"),
        SELECT_FIELDS_NAME,
        format!("{SELECT_FIELDS_NAME} is empty. Choose the fields the next steps need."),
        format!("{SELECT_FIELDS_NAME} could not be read. Choose the fields again."),
    )
}

/// The JSON Object (`json`) or Data (`data`) argument of a Create or Update
/// step.
fn read_record(
    args: &Map<String, Value>,
    key: &str,
    name: &str,
    table: Table,
) -> Result<Map<String, Value>, StepError> {
    let record = read_document(
        args.get(key),
        name,
        "JSON is undefined.".to_string(),
        "JSON is should be of type object.".to_string(),
    )?;
    Ok(plain_values(keys_of(record)?, table))
}

/// JavaScript's `parseInt(text)`: leading space, a sign, `0x` for hex, then
/// as many digits as there are; NaN when there are none.
fn parse_int(text: &str) -> f64 {
    let text = text.trim_start_matches(js::is_js_whitespace);
    let (sign, text) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let (radix, text) = match text.get(..2) {
        Some("0x" | "0X") => (16, &text[2..]),
        _ => (10, text),
    };
    let digits: String = text.chars().take_while(|c| c.is_digit(radix)).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    let value = if radix == 10 {
        digits.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        digits
            .chars()
            .filter_map(|c| c.to_digit(radix))
            .fold(0.0, |value, digit| value * 16.0 + f64::from(digit))
    };
    sign * value
}

/// Skip and Limit of a Many step: empty/null uses the default; text is parsed
/// with `parseInt`; any other non-numeric value yields `NaN` so `page()` fails
/// on the Error output instead of acting on every record.
fn page_number(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => Some(parse_int(text)),
        Some(Value::Number(number)) => number.as_f64().or(Some(f64::NAN)),
        Some(_) => Some(f64::NAN),
    }
}

/// Which of the records a Many step matches it acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Page {
    skip: usize,
    limit: usize,
}

impl Page {
    /// What a One step acts on: the first record its query matches.
    const FIRST: Self = Self { skip: 0, limit: 1 };

    /// How many records to read to reach the last one acted on.
    fn end(self) -> usize {
        self.skip.saturating_add(self.limit)
    }
}

/// Skip and Limit as a Many step reads them, before it reads its query.
#[derive(Debug, Clone, Copy)]
struct PageNumbers {
    skip: f64,
    limit: f64,
}

impl PageNumbers {
    /// Skip and Limit, as Find Many, Update Many and Delete Many read them:
    /// Skip 0 and Limit 10 when omitted or empty, non-numeric values left as
    /// `NaN` for `page()` to reject, and Limit no more than 10,000 (said in the
    /// log).
    fn read(args: &Map<String, Value>, logs: &mut StepLog) -> Self {
        let skip = page_number(args.get("skip")).unwrap_or(0.0);
        let mut limit = page_number(args.get("limit")).unwrap_or(DEFAULT_LIMIT);
        if limit > LIMIT_PER_PROJECT {
            logs.push(format!("Limit cannot be {}", js::number_to_string(limit)));
            logs.push(format!(
                "Setting the limit to {}",
                js::number_to_string(LIMIT_PER_PROJECT)
            ));
            limit = LIMIT_PER_PROJECT;
        }
        Self { skip, limit }
    }

    /// The records the step acts on (`PositiveNumber`: neither number below
    /// zero, and both must be finite numbers when provided). Limit 0 acts on
    /// no record.
    fn page(self) -> Result<Page, StepError> {
        if !self.limit.is_finite() {
            return Err(StepError::Failed("Limit must be a number.".to_string()));
        }
        if !self.skip.is_finite() {
            return Err(StepError::Failed("Skip must be a number.".to_string()));
        }
        if self.limit < 0.0 || self.skip < 0.0 {
            return Err(StepError::Failed(
                "positiveNumber cannot be less than 0".to_string(),
            ));
        }
        Ok(Page {
            skip: self.skip as usize,
            limit: self.limit as usize,
        })
    }
}

/// `logUnknownColumns`: a key that is not a field of the model is left out
/// of the record created, and the log says so.
fn log_unknown_columns(
    fields: &Map<String, Value>,
    table: Table,
    prefix: &str,
    logs: &mut StepLog,
) {
    let unknown: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| *key != "id" && !table.is_column(key))
        .collect();
    if unknown.is_empty() {
        return;
    }
    logs.push(format!(
        "{prefix}Ignored {}: not columns on {}. Columns you can use: {}.",
        unknown.join(", "),
        table.singular_or(table.name()),
        table.describe_columns()
    ));
}

/// `BaseModel.fromJSON`, as a Create step reads a record: `"id"` is
/// `"_id"` (and wins over it), a key that is not a field is left out, and a
/// related record is read the same way: the first of a list where the field
/// holds one, and each of them (a lone one as a list of one) where it holds
/// many.
fn from_json(mut fields: Map<String, Value>, table: Table) -> Map<String, Value> {
    if let Some(id) = fields.remove("id") {
        fields.insert("_id".to_string(), id);
    }
    fields
        .into_iter()
        .filter(|(key, _)| table.is_column(key))
        .map(|(key, value)| {
            let value = match table.relation(&key) {
                Some((related, many)) if js::is_truthy(&value) => {
                    let read = |item: Value| Value::Object(from_json(entries_of(item), related));
                    match (value, many) {
                        (Value::Array(items), true) => items.into_iter().map(read).collect(),
                        (value, true) => Value::Array(vec![read(value)]),
                        (Value::Array(items), false) => {
                            items.into_iter().next().map_or(json!([]), read)
                        }
                        (value, false) => read(value),
                    }
                }
                _ => value,
            };
            (key, value)
        })
        .collect()
}

/// The record a Create step hands the store: stamped with the run's project
/// (`applyTenantColumn`), then read as a model ([`from_json`]). An entry of a list of records that
/// names none by its ID links nothing, and never stops the record from being made: it is left out,
/// and the log says so after `prefix`.
fn record_to_create(
    fields: Map<String, Value>,
    table: Table,
    project_id: &str,
    prefix: &str,
    logs: &mut StepLog,
) -> Map<String, Value> {
    let fields = table.in_project(without_tenant_column(fields, table), project_id);
    let mut record = from_json(fields, table);
    for (list, value) in &mut record {
        let (Some((_, true)), Value::Array(entries)) = (table.relation(list), value) else {
            continue;
        };
        let all = entries.len();
        entries.retain(|entry| entry.get("_id").is_some_and(|id| !id.is_null()));
        let left_out = match all - entries.len() {
            0 => continue,
            1 => "1 entry names no record by its ID and was".to_string(),
            several => format!("{several} entries name no record by their ID and were"),
        };
        logs.push(format!(
            "{prefix}{list}: {left_out} left out. Name each record as {{\"_id\": \"...\"}}."
        ));
    }
    record
}

/// A query for one record.
fn by_id(id: Value) -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), id)])
}

async fn run_step(
    step: Step,
    component_id: &str,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let result = match step {
        Step::FindOne => find(false, table, args, store, principal, logs).await,
        Step::FindMany => find(true, table, args, store, principal, logs).await,
        Step::CreateOne => create_one(table, args, store, principal, logs).await,
        Step::CreateMany => create_many(table, args, store, principal, logs).await,
        Step::UpdateOne => update(false, table, args, store, principal, logs).await,
        Step::UpdateMany => update(true, table, args, store, principal, logs).await,
        Step::DeleteOne => delete(false, table, args, store, principal, logs).await,
        Step::DeleteMany => delete(true, table, args, store, principal, logs).await,
    };
    let said = match result {
        Ok(values) => return Ok(ComponentRunOutcome::ok("success", values)),
        Err(StepError::Refused(message)) => {
            logs.extend([
                message.clone(),
                ERROR_RUNNING_COMPONENT.to_string(),
                message.clone(),
            ]);
            return Err(WorkflowError::BadData(message));
        }
        Err(StepError::Failed(message)) => vec![message],
        Err(StepError::Stored(error)) => {
            let title = title_of(component_id, table);
            let mut said = vec![why_it_failed(&title, principal, &error)];
            said.extend(tip(step, table, args, &error));
            said
        }
    };
    let reason = said.join(" ");
    logs.push(ERROR_RUNNING_COMPONENT);
    logs.extend(said);
    Ok(ComponentRunOutcome {
        execute_port_reason: Some(reason),
        ..ComponentRunOutcome::ok("error", json!({}))
    })
}

/// Whether `id` is a UUID (`ObjectID.isValidUUID`).
fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `quote` of Node's create-or-update messages: the value as text, its
/// spaces run together, cut to 40 characters.
fn quote(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => js::json_stringify(other),
    };
    let start: String = text
        .chars()
        .scan(0, |units, c| {
            *units += c.len_utf16();
            Some((*units, c))
        })
        .take_while(|(units, _)| *units <= QUOTED_VALUE_MAX_LENGTH * 4)
        .map(|(_, c)| c)
        .collect();
    let mut spaced = String::with_capacity(start.len());
    for c in start.chars() {
        if !js::is_js_whitespace(c) {
            spaced.push(c);
        } else if !spaced.ends_with(' ') {
            spaced.push(' ');
        }
    }
    let characters: Vec<char> = js::js_trim(&spaced).chars().collect();
    if characters.len() > QUOTED_VALUE_MAX_LENGTH {
        let cut: String = characters[..QUOTED_VALUE_MAX_LENGTH - 1].iter().collect();
        format!("{cut}…")
    } else {
        characters.into_iter().collect()
    }
}

/// `getWhatHappenedForRun`: nothing (or blank) is "created"; otherwise
/// "created" or "updated", whatever their case and spaces.
fn read_what_happened(value: Option<&Value>) -> Result<&'static str, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok("created");
    };
    let text = value.as_str().map(|text| js::js_trim(text).to_lowercase());
    match text.as_deref() {
        Some("" | "created") => Ok("created"),
        Some("updated") => Ok("updated"),
        _ => Err(format!(
            "What Happened must be \"created\" or \"updated\", not \"{}\".",
            quote(value)
        )),
    }
}

/// A trigger's failure: logged, and the run stops (Node throws).
fn stop(message: String, logs: &mut StepLog, err: fn(String) -> WorkflowError) -> WorkflowError {
    logs.push(message.clone());
    err(message)
}

/// Converts string `"true"` / `"false"` values inside a workflow `select` object into
/// booleans recursively so nested relation sub-selects work identically to top-level keys.
fn normalize_select_booleans(select: Map<String, Value>) -> Map<String, Value> {
    select
        .into_iter()
        .map(|(key, value)| {
            let normalized = match value {
                Value::String(ref s) if s == "true" => Value::Bool(true),
                Value::String(ref s) if s == "false" => Value::Bool(false),
                Value::Object(nested) => Value::Object(normalize_select_booleans(nested)),
                other => other,
            };
            (key, normalized)
        })
        .collect()
}

/// `OnTriggerBaseModel.run`: the record the event carried, or, when the
/// trigger names fields to pass on, those fields read again from the
/// store. A private record (or one that is part of one) stops the run.
async fn run_trigger(
    create_or_update: bool,
    component_id: &str,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let what_happened = if create_or_update {
        let what_happened = read_what_happened(args.get(WHAT_HAPPENED_ID))
            .map_err(|message| stop(message, logs, WorkflowError::BadData))?;
        Some(what_happened)
    } else {
        None
    };

    // The event's record is an object; anything else carries nothing.
    let mut data = match args.get("data") {
        Some(Value::Object(data)) => data.clone(),
        _ => Map::new(),
    };
    if let Some(id) = args.get("_id").filter(js::is_truthy) {
        data.insert("_id".to_string(), id.clone());
    }
    let id = data
        .get("_id")
        .filter(js::is_truthy)
        .map(js::value_to_string);
    if let Some(id) = id.as_deref().filter(|id| is_uuid(id)) {
        if store.is_private_record(table.name(), id).await {
            return Err(stop(
                workflow_private_record_refusal(table.singular_or("record")),
                logs,
                WorkflowError::PrivateRecordRefused,
            ));
        }
    }

    let mut values = Map::new();
    let select = args
        .get("select")
        .filter(|select| js::is_truthy(select) && !entries_of((*select).clone()).is_empty());
    match (id, select) {
        (Some(id), Some(select)) => {
            // Node throws this without saying it in the log first.
            let select = match select {
                Value::String(text) => {
                    parse_json(text, SELECT_FIELDS_NAME).map_err(WorkflowError::BadData)?
                }
                other => other.clone(),
            };
            // "true" and "false" written as text are read as true and false (including nested).
            let select = normalize_select_booleans(entries_of(select));
            let select = normalize_keys(select, table);
            let found = store
                .find_many(table.name(), principal, &by_id(json!(id)), Some(&select), 1)
                .await
                .map_err(|error| {
                    let title = title_of(component_id, table);
                    describe(&title, principal, &error).map_or(error, WorkflowError::BadData)
                })?;
            let Some(record) = found.into_iter().next() else {
                let not_found = if PRIVATE_RECORD_TABLES.contains(&table.name()) {
                    workflow_private_record_refusal(table.singular_or("record"))
                } else {
                    format!("Model not found with id {id}")
                };
                return Err(stop(not_found, logs, WorkflowError::BadData));
            };
            let model = with_file_bytes(table.model(record, Some(&select)))
                .map_err(|refusal| stop(refusal, logs, WorkflowError::BadData))?;
            values.insert("model".to_string(), model);
        }
        _ => {
            let misc = data.get("miscData").cloned().unwrap_or(Value::Null);
            values.insert("model".to_string(), table.model(Value::Object(data), None));
            values.extend(entries_of(misc));
        }
    }
    values.extend(
        what_happened.map(|what_happened| (WHAT_HAPPENED_ID.to_string(), json!(what_happened))),
    );
    Ok(ComponentRunOutcome::ok("success", Value::Object(values)))
}

/// Runs the database step or trigger `component_id` of `table_name` in the
/// project `project_id`.
pub(crate) async fn run_base_model_component(
    component_id: &str,
    table_name: &str,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let table = Table::find(table_name);
    match table.and_then(|table| Action::of(component_id, table).map(|action| (table, action))) {
        Some((table, Action::Step(step))) => {
            run_step(step, component_id, table, args, store, principal, logs).await
        }
        Some((table, Action::Trigger)) => {
            run_trigger(false, component_id, table, args, store, principal, logs).await
        }
        Some((table, Action::CreateOrUpdateTrigger)) => {
            run_trigger(true, component_id, table, args, store, principal, logs).await
        }
        None => Err(WorkflowError::BadData(format!(
            "Unsupported BaseModel component action: {component_id}"
        ))),
    }
}

/// Tables Node offers no Create, Update or Delete step for, as OneUptime
/// alone writes them (`EnableWorkflowOn.writeSteps: false`): the schema IR
/// does not carry that setting.
const TABLES_WITHOUT_WRITE_STEPS: &[&str] = &["IncomingCallLog"];

/// The steps and triggers Node's `BaseModelComponent.getComponents` offers
/// for a table: the Find steps where workflows read it, the Create, Update
/// and Delete steps and triggers where they write it, and On Create or
/// Update where they both create and update it. A Many step is titled with
/// the plural name ("Find Many Labels"). The arguments listed as JSON are
/// those Node types JSON, Query or Select, which a run fills in as JSON.
pub fn base_model_descriptors_for_table(table: &PgTableDescriptor) -> Vec<ComponentDescriptor> {
    if !(table.workflow_create
        || table.workflow_read
        || table.workflow_update
        || table.workflow_delete)
    {
        return Vec::new();
    }

    let model_id = pascal_case_to_dashes(table.table_name);
    let writes = !TABLES_WITHOUT_WRITE_STEPS.contains(&table.table_name);
    let mut out = Vec::new();

    let mut mk = |suffix: &str,
                  title_prefix: &str,
                  category: ComponentCategory,
                  is_trigger: bool,
                  dry_run: bool,
                  json_args: &[&str]| {
        let name = if suffix.ends_with("-many") {
            table.plural_name
        } else {
            table.singular_name
        };
        out.push(ComponentDescriptor {
            id: format!("{model_id}-{suffix}"),
            title: format!("{title_prefix} {name}"),
            category,
            is_trigger,
            is_dry_run_executable: dry_run,
            out_ports: if is_trigger {
                vec!["success".to_string()]
            } else {
                vec!["success".to_string(), "error".to_string()]
            },
            json_argument_ids: json_args.iter().map(|s| (*s).to_string()).collect(),
            sensitive_argument_ids: Vec::new(),
            sensitive_return_value_ids: Vec::new(),
            empty_value_argument_ids: Vec::new(),
            table_name: Some(table.table_name.to_string()),
        });
    };

    if table.workflow_create {
        mk(
            "on-create",
            "On Create",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select"],
        );
    }
    if table.workflow_create && writes {
        mk(
            "create-one",
            "Create One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["json"],
        );
        // Its JSON Array is a list of JSON, which the step reads itself.
        mk(
            "create-many",
            "Create Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &[],
        );
    }
    if table.workflow_read {
        mk(
            "find-one",
            "Find One",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
        mk(
            "find-many",
            "Find Many",
            ComponentCategory::BaseModelAction,
            false,
            true,
            &["query", "select"],
        );
    }
    if table.workflow_update {
        mk(
            "on-update",
            "On Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
    }
    if table.workflow_update && writes {
        mk(
            "update-one",
            "Update One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
        mk(
            "update-many",
            "Update Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query", "data"],
        );
    }
    if table.workflow_create && table.workflow_update {
        mk(
            "on-create-or-update",
            "On Create or Update",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &["select", "listen-on"],
        );
    }
    if table.workflow_delete {
        // On Delete has no settings in Node.
        mk(
            "on-delete",
            "On Delete",
            ComponentCategory::BaseModelTrigger,
            true,
            true,
            &[],
        );
    }
    if table.workflow_delete && writes {
        mk(
            "delete-one",
            "Delete One",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
        mk(
            "delete-many",
            "Delete Many",
            ComponentCategory::BaseModelAction,
            false,
            false,
            &["query"],
        );
    }
    out
}
