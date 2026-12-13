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
//! to `false`) and `_id`, and Limit `0` means no limit. A model holds only
//! the table's columns, as Node's `toJSON` writes it, and keeps the values
//! the store holds: Node writes an ID or a date as a typed value
//! (`{"_type": "ObjectID", "value": ...}`). The store decides which record
//! comes first, and so which one a One step acts on and what Skip skips:
//! Node's database reads the newest first. A log that names keys names them
//! in `serde_json`'s order, sorted, not in the order they were written.
//!
//! Not ported:
//! - Create One's settings for a template, affected resources and owners
//!   (on an incident, alert, ...), and the merging of custom fields that
//!   Update One and Update Many do.
//! - The check that an ID column holds no `{{...}}` reference that did not
//!   resolve (`UnresolvedIdReference`).
//! - What the database itself refuses or tells: a column that does not
//!   exist ("Property ... was not found"), a permission or plan refusal and
//!   the hints Node's steps add to them, the rows a delete keeps, values
//!   converted to a column's type, and query operators (`{"_type": ...}`).
//! - JSON5: text that is not JSON fails with serde_json's message.

use std::cmp::Ordering;

use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};

use crate::components::{
    pascal_case_to_dashes, workflow_private_record_refusal, BaseModelStore, ComponentCategory,
    ComponentDescriptor, ComponentRunOutcome, PRIVATE_RECORD_TABLES,
};
use crate::js;
use crate::principal::RunPrincipal;
use crate::types::WorkflowError;

/// The most records a step reads or writes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: f64 = 10_000.0;

/// How many records a step reads or writes when Limit is not a number.
const DEFAULT_LIMIT: f64 = 10.0;

/// The name of the Select argument (`SELECT_FIELDS_NAME`).
const SELECT_FIELDS_NAME: &str = "Fields to pass on";

/// What Node's `logComponentError` writes before the reason.
const ERROR_RUNNING_COMPONENT: &str = "Error running component";

/// What JavaScript says when a step reads the keys of a JSON `null`.
const NULL_DOCUMENT: &str = "Cannot read properties of null (reading '_id')";

/// The return value of On Create or Update that says which it was.
const WHAT_HAPPENED_ID: &str = "what-happened";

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
}

/// A store's failure, as the step's reason.
fn store_failed(err: WorkflowError) -> StepError {
    StepError::Failed(err.to_string())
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
    /// each of a list of related records as a model of its own. With a
    /// select, the fields it names and `_id`, as the database returns them.
    fn model(self, record: Value, select: Option<&Map<String, Value>>) -> Value {
        Value::Object(
            entries_of(record)
                .into_iter()
                .filter(|(key, _)| self.is_column(key))
                .filter(|(key, _)| {
                    select.is_none_or(|select| {
                        key == "_id" || select.get(key).is_some_and(is_selected)
                    })
                })
                .map(|(key, value)| {
                    let value = match (self.relation(&key), value) {
                        (Some((related, true)), Value::Array(items)) if !items.is_empty() => items
                            .into_iter()
                            .map(|item| related.model(item, None))
                            .collect(),
                        (_, value) => value,
                    };
                    (key, value)
                })
                .collect(),
        )
    }
}

/// Whether a select's value asks for its field: any but `false`, as the
/// database reads a select.
fn is_selected(value: &Value) -> bool {
    value != &Value::Bool(false)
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

/// Text read as JSON, as Node's `JSONFunctions.parse` reads it (without its
/// JSON5 fallback).
fn parse_json(text: &str, name: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|err| format!("{name} could not be read as JSON: {err}"))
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
    let Some(value) = value.filter(|value| js::is_truthy(value)) else {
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
    Ok(table.in_project(normalize_keys(keys_of(query)?, table), project_id))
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
) -> Result<Map<String, Value>, StepError> {
    let record = read_document(
        args.get(key),
        name,
        "JSON is undefined.".to_string(),
        "JSON is should be of type object.".to_string(),
    )?;
    keys_of(record)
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

/// Skip and Limit of a Many step, as Node reads them: text through
/// `parseInt`, anything that is then not a number as the default.
fn page_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(parse_int(text)),
        Some(Value::Number(number)) => number.as_f64(),
        _ => None,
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
    /// Skip 0 and Limit 10 when they are not numbers, and Limit no more
    /// than 10,000 (said in the log).
    fn read(args: &Map<String, Value>, logs: &mut Vec<String>) -> Self {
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
    /// zero). As the database reads them, Limit 0 (or not a number) is no
    /// limit, and a Skip that is not a number is 0.
    fn page(self) -> Result<Page, StepError> {
        if self.limit < 0.0 || self.skip < 0.0 {
            return Err(StepError::Failed(
                "positiveNumber cannot be less than 0".to_string(),
            ));
        }
        let limit = if self.limit == 0.0 || self.limit.is_nan() {
            usize::MAX
        } else {
            self.limit as usize
        };
        Ok(Page {
            skip: self.skip as usize,
            limit,
        })
    }
}

/// `logUnknownColumns`: a key that is not a field of the model is left out
/// of the record created, and the log says so.
fn log_unknown_columns(
    fields: &Map<String, Value>,
    table: Table,
    prefix: &str,
    logs: &mut Vec<String>,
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
/// (`applyTenantColumn`), then read as a model ([`from_json`]).
fn record_to_create(
    fields: Map<String, Value>,
    table: Table,
    project_id: &str,
) -> Map<String, Value> {
    from_json(
        table.in_project(without_tenant_column(fields, table), project_id),
        table,
    )
}

/// A query for one record.
fn by_id(id: Value) -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), id)])
}

/// The IDs of the records a Many step acts on.
async fn page_ids(
    store: &dyn BaseModelStore,
    table: Table,
    principal: &RunPrincipal,
    query: &Map<String, Value>,
    page: Page,
) -> Result<Vec<Value>, StepError> {
    let found = store
        .find_many(table.name(), principal, query, page.end())
        .await
        .map_err(store_failed)?;
    Ok(found
        .into_iter()
        .skip(page.skip)
        .map(|record| record.get("_id").cloned().unwrap_or(Value::Null))
        .collect())
}

async fn find(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let query = read_query(args, table, project_id)?;
    let select = read_select(args)?;
    let numbers = many.then(|| PageNumbers::read(args, logs));
    // Node reads the select's keys after Skip and Limit, and checks those
    // numbers last.
    let select = normalize_keys(keys_of(select)?, table);
    let page = match numbers {
        Some(numbers) => numbers.page()?,
        None => Page::FIRST,
    };
    let found = store
        .find_many(table.name(), principal, &query, page.end())
        .await
        .map_err(store_failed)?;
    let mut models = found
        .into_iter()
        .skip(page.skip)
        .map(|record| table.model(record, Some(&select)));
    Ok(if many {
        json!({ "models": models.collect::<Vec<_>>() })
    } else {
        json!({ "model": models.next() })
    })
}

async fn create_one(
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let fields = read_record(args, "json", "JSON Object")?;
    log_unknown_columns(&fields, table, "", logs);
    let created = store
        .create_one(
            table.name(),
            principal,
            record_to_create(fields, table, project_id),
        )
        .await
        .map_err(store_failed)?;
    Ok(json!({ "model": table.model(created, None) }))
}

async fn create_many(
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let Some(list) = args.get("json-array").filter(|list| js::is_truthy(list)) else {
        return Err(StepError::Refused("json-array is undefined.".to_string()));
    };
    let list = match list {
        Value::String(text) => parse_json(text, "JSON Array").map_err(StepError::Failed)?,
        other => other.clone(),
    };
    let Value::Array(items) = list else {
        return Err(StepError::Refused(
            "json-array is should be of type object.".to_string(),
        ));
    };
    let mut models = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        // `item || {}`: what JavaScript counts as false has no keys anyway.
        let fields = entries_of(item);
        log_unknown_columns(&fields, table, &format!("Item {}: ", index + 1), logs);
        let created = store
            .create_one(
                table.name(),
                principal,
                record_to_create(fields, table, project_id),
            )
            .await
            .map_err(store_failed)?;
        models.push(table.model(created, None));
    }
    Ok(json!({ "models": models }))
}

async fn update(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let data = read_record(args, "data", "Data (JSON Object)")?;
    let data = without_tenant_column(normalize_keys(data, table), table);
    let query = read_query(args, table, project_id)?;
    let updated = if many {
        let page = PageNumbers::read(args, logs).page()?;
        let mut updated = 0;
        for id in page_ids(store, table, principal, &query, page).await? {
            updated += store
                .update_many(table.name(), principal, &by_id(id), &data, 1)
                .await
                .map_err(store_failed)?
                .len();
        }
        updated
    } else {
        store
            .update_many(table.name(), principal, &query, &data, 1)
            .await
            .map_err(store_failed)?
            .len()
    };
    logs.push(format!(
        "Updated {updated} {}(s).",
        table.singular_or("record")
    ));
    Ok(json!({ "items-updated": updated }))
}

async fn delete(
    many: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
) -> Result<Value, StepError> {
    let project_id = principal.project_id.as_str();
    let query = read_query(args, table, project_id)?;
    let deleted = if many {
        let page = PageNumbers::read(args, logs).page()?;
        let mut deleted = 0;
        for id in page_ids(store, table, principal, &query, page).await? {
            deleted += store
                .delete_many(table.name(), principal, &by_id(id), 1)
                .await
                .map_err(store_failed)?;
        }
        deleted
    } else {
        store
            .delete_many(table.name(), principal, &query, 1)
            .await
            .map_err(store_failed)?
    };
    logs.push(format!(
        "Deleted {deleted} {}(s).",
        table.singular_or("record")
    ));
    Ok(json!({ "items-deleted": deleted }))
}

async fn run_step(
    step: Step,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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
    match result {
        Ok(values) => Ok(ComponentRunOutcome::ok("success", values)),
        Err(StepError::Refused(message)) => {
            logs.extend([
                message.clone(),
                ERROR_RUNNING_COMPONENT.to_string(),
                message.clone(),
            ]);
            Err(WorkflowError::BadData(message))
        }
        Err(StepError::Failed(message)) => {
            logs.extend([ERROR_RUNNING_COMPONENT.to_string(), message.clone()]);
            Ok(ComponentRunOutcome {
                execute_port_reason: Some(message),
                ..ComponentRunOutcome::ok("error", json!({}))
            })
        }
    }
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
fn stop(
    message: String,
    logs: &mut Vec<String>,
    err: fn(String) -> WorkflowError,
) -> WorkflowError {
    logs.push(message.clone());
    err(message)
}

/// `OnTriggerBaseModel.run`: the record the event carried, or, when the
/// trigger names fields to pass on, those fields read again from the
/// store. A private record (or one that is part of one) stops the run.
async fn run_trigger(
    create_or_update: bool,
    table: Table,
    args: &Map<String, Value>,
    store: &dyn BaseModelStore,
    principal: &RunPrincipal,
    logs: &mut Vec<String>,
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
    if let Some(id) = args.get("_id").filter(|id| js::is_truthy(id)) {
        data.insert("_id".to_string(), id.clone());
    }
    let id = data
        .get("_id")
        .filter(|id| js::is_truthy(id))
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
            // "true" and "false" written as text are read as true and false.
            let select = entries_of(select)
                .into_iter()
                .map(|(key, value)| match value.as_str() {
                    Some("true") => (key, Value::Bool(true)),
                    Some("false") => (key, Value::Bool(false)),
                    _ => (key, value),
                })
                .collect();
            let select = normalize_keys(select, table);
            let found = store
                .find_many(table.name(), principal, &by_id(json!(id)), 1)
                .await?;
            let Some(record) = found.into_iter().next() else {
                let not_found = if PRIVATE_RECORD_TABLES.contains(&table.name()) {
                    workflow_private_record_refusal(table.singular_or("record"))
                } else {
                    format!("Model not found with id {id}")
                };
                return Err(stop(not_found, logs, WorkflowError::BadData));
            };
            values.insert("model".to_string(), table.model(record, Some(&select)));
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
    logs: &mut Vec<String>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let table = Table::find(table_name);
    match table.and_then(|table| Action::of(component_id, table).map(|action| (table, action))) {
        Some((table, Action::Step(step))) => {
            run_step(step, table, args, store, principal, logs).await
        }
        Some((table, Action::Trigger)) => {
            run_trigger(false, table, args, store, principal, logs).await
        }
        Some((table, Action::CreateOrUpdateTrigger)) => {
            run_trigger(true, table, args, store, principal, logs).await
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
        // Its JSON Array is a list of JSON, which Node does not fill in as JSON.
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

#[cfg(test)]
mod tests {
    //! Expected values are what Node's steps and triggers do with the same
    //! arguments, run against a database holding the same records.

    use super::*;
    use crate::components::InMemoryBaseModelStore;
    use async_trait::async_trait;

    const PROJECT: &str = "00000000-0000-0000-0000-0000000000a1";
    const OTHER_PROJECT: &str = "00000000-0000-0000-0000-0000000000b2";

    /// A run of a workflow in `project`, with the default permissions.
    fn principal(project: &str) -> RunPrincipal {
        RunPrincipal {
            project_id: project.to_string(),
            workflow_id: "wf-1".to_string(),
            ..RunPrincipal::default()
        }
    }

    fn uid(n: u32) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// Labels a, b, a and c in the run's project, a in another project and a
    /// private a; label `n` is described as "label n".
    fn labels() -> InMemoryBaseModelStore {
        let store = InMemoryBaseModelStore::default();
        for (n, project, name, private) in [
            (1, PROJECT, "a", false),
            (2, PROJECT, "b", false),
            (3, PROJECT, "a", false),
            (4, OTHER_PROJECT, "a", false),
            (5, PROJECT, "a", true),
            (6, PROJECT, "c", false),
        ] {
            let fields = json!({ "name": name, "description": format!("label {n}") });
            store.seed_record("Label", project, &uid(n), object(fields), private);
        }
        store
    }

    /// A label as the store holds it.
    fn label(n: u32, name: &str) -> Value {
        json!({
            "_id": uid(n),
            "projectId": PROJECT,
            "name": name,
            "description": format!("label {n}")
        })
    }

    /// What a component did: the port it took, its values and the reason,
    /// or how it stopped the run.
    fn summary(result: Result<ComponentRunOutcome, WorkflowError>) -> Value {
        match result {
            Ok(outcome) => json!({
                "port": outcome.execute_port,
                "values": outcome.return_values,
                "reason": outcome.execute_port_reason
            }),
            Err(WorkflowError::PrivateRecordRefused(message)) => json!({ "private": message }),
            Err(err) => json!({ "stopped": err.to_string() }),
        }
    }

    fn success(values: Value) -> Value {
        json!({ "port": "success", "values": values, "reason": null })
    }

    /// The Error output, with no values and the reason.
    fn error_port(reason: &str) -> Value {
        json!({ "port": "error", "values": {}, "reason": reason })
    }

    fn stopped(message: &str) -> Value {
        json!({ "stopped": message })
    }

    /// The log of a failure Node's step reports with `options.onError`.
    fn refused_log(message: &str) -> Vec<String> {
        vec![
            message.to_string(),
            ERROR_RUNNING_COMPONENT.to_string(),
            message.to_string(),
        ]
    }

    fn failed_log(reason: &str) -> Vec<String> {
        vec![ERROR_RUNNING_COMPONENT.to_string(), reason.to_string()]
    }

    /// Runs `{table}-{action}` in the run's project.
    async fn run_on(
        store: &dyn BaseModelStore,
        table: &str,
        action: &str,
        args: Value,
    ) -> (Value, Vec<String>) {
        let mut logs = Vec::new();
        let component_id = format!("{}-{action}", pascal_case_to_dashes(table));
        let result = run_base_model_component(
            &component_id,
            table,
            &object(args),
            store,
            &principal(PROJECT),
            &mut logs,
        )
        .await;
        (summary(result), logs)
    }

    async fn run_label(
        store: &dyn BaseModelStore,
        action: &str,
        args: Value,
    ) -> (Value, Vec<String>) {
        run_on(store, "Label", action, args).await
    }

    /// The labels the store shows in the run's project and in the other.
    async fn rows(store: &dyn BaseModelStore) -> Result<Vec<Value>, WorkflowError> {
        let mut rows = store
            .find_many("Label", &principal(PROJECT), &Map::new(), usize::MAX)
            .await?;
        rows.extend(
            store
                .find_many("Label", &principal(OTHER_PROJECT), &Map::new(), usize::MAX)
                .await?,
        );
        Ok(rows)
    }

    /// A store that fails whatever it is asked to do.
    #[derive(Debug)]
    struct BrokenStore;

    fn broken() -> WorkflowError {
        WorkflowError::Internal("the database is down".to_string())
    }

    #[async_trait]
    impl BaseModelStore for BrokenStore {
        async fn is_private_record(&self, _: &str, _: &str) -> bool {
            false
        }

        async fn create_one(
            &self,
            _: &str,
            _: &RunPrincipal,
            _: Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            Err(broken())
        }

        async fn find_many(
            &self,
            _: &str,
            _: &RunPrincipal,
            _: &Map<String, Value>,
            _: usize,
        ) -> Result<Vec<Value>, WorkflowError> {
            Err(broken())
        }

        async fn update_many(
            &self,
            _: &str,
            _: &RunPrincipal,
            _: &Map<String, Value>,
            _: &Map<String, Value>,
            _: usize,
        ) -> Result<Vec<Value>, WorkflowError> {
            Err(broken())
        }

        async fn delete_many(
            &self,
            _: &str,
            _: &RunPrincipal,
            _: &Map<String, Value>,
            _: usize,
        ) -> Result<usize, WorkflowError> {
            Err(broken())
        }
    }

    // ------------------------------------------------------------------
    // The components a table offers
    // ------------------------------------------------------------------

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        pg_tables()
            .iter()
            .find(|table| table.table_name == name)
            .ok_or(format!("no table {name}"))
    }

    #[test]
    fn a_table_offers_node_s_steps_and_triggers() -> Result<(), String> {
        let offered: Vec<Value> = base_model_descriptors_for_table(table("Label")?)
            .into_iter()
            .map(|desc| {
                json!([
                    desc.id,
                    desc.title,
                    desc.category == ComponentCategory::BaseModelTrigger,
                    desc.is_trigger,
                    desc.is_dry_run_executable,
                    desc.out_ports,
                    desc.json_argument_ids,
                    desc.table_name
                ])
            })
            .collect();
        let step = |id: &str, title: &str, dry_run: bool, json: Value| {
            json!([
                id,
                title,
                false,
                false,
                dry_run,
                ["success", "error"],
                json,
                "Label"
            ])
        };
        let trigger = |id: &str, title: &str, json: Value| {
            json!([id, title, true, true, true, ["success"], json, "Label"])
        };
        assert_eq!(
            offered,
            vec![
                trigger("label-on-create", "On Create Label", json!(["select"])),
                step(
                    "label-create-one",
                    "Create One Label",
                    false,
                    json!(["json"])
                ),
                step("label-create-many", "Create Many Labels", false, json!([])),
                step(
                    "label-find-one",
                    "Find One Label",
                    true,
                    json!(["query", "select"])
                ),
                step(
                    "label-find-many",
                    "Find Many Labels",
                    true,
                    json!(["query", "select"])
                ),
                trigger(
                    "label-on-update",
                    "On Update Label",
                    json!(["select", "listen-on"])
                ),
                step(
                    "label-update-one",
                    "Update One Label",
                    false,
                    json!(["query", "data"])
                ),
                step(
                    "label-update-many",
                    "Update Many Labels",
                    false,
                    json!(["query", "data"])
                ),
                trigger(
                    "label-on-create-or-update",
                    "On Create or Update Label",
                    json!(["select", "listen-on"])
                ),
                trigger("label-on-delete", "On Delete Label", json!([])),
                step(
                    "label-delete-one",
                    "Delete One Label",
                    false,
                    json!(["query"])
                ),
                step(
                    "label-delete-many",
                    "Delete Many Labels",
                    false,
                    json!(["query"])
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_table_offers_only_what_workflows_may_do_with_it() -> Result<(), String> {
        let ids = |name: &str| -> Result<Vec<String>, String> {
            Ok(base_model_descriptors_for_table(table(name)?)
                .into_iter()
                .map(|desc| desc.id)
                .collect())
        };
        // Workflows only read probes.
        assert_eq!(ids("Probe")?, ["probe-find-one", "probe-find-many"]);
        // They create, read and delete data assets, but do not update them.
        assert_eq!(
            ids("DataAsset")?,
            [
                "data-asset-on-create",
                "data-asset-create-one",
                "data-asset-create-many",
                "data-asset-find-one",
                "data-asset-find-many",
                "data-asset-on-delete",
                "data-asset-delete-one",
                "data-asset-delete-many",
            ]
        );
        // OneUptime alone writes incoming call logs: workflows hear of and
        // read them.
        assert_eq!(
            ids("IncomingCallLog")?,
            [
                "incoming-call-log-on-create",
                "incoming-call-log-find-one",
                "incoming-call-log-find-many",
                "incoming-call-log-on-update",
                "incoming-call-log-on-create-or-update",
            ]
        );
        let hidden = pg_tables()
            .iter()
            .find(|table| {
                !(table.workflow_create
                    || table.workflow_read
                    || table.workflow_update
                    || table.workflow_delete)
            })
            .ok_or("every table is offered")?;
        assert!(base_model_descriptors_for_table(hidden).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_component_or_table_stops_the_run() {
        let store = labels();
        for (table, component_id) in [
            ("Label", "label-explode"),
            ("Label", "monitor-find-one"),
            ("Label", "labelfind-one"),
            ("NoSuchTable", "no-such-table-find-one"),
        ] {
            let mut logs = Vec::new();
            let result = run_base_model_component(
                component_id,
                table,
                &Map::new(),
                &store,
                &principal(PROJECT),
                &mut logs,
            )
            .await;
            assert_eq!(
                summary(result),
                stopped(&format!(
                    "Unsupported BaseModel component action: {component_id}"
                ))
            );
            assert!(logs.is_empty());
        }
    }

    // ------------------------------------------------------------------
    // Reading the settings of a step
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn a_step_stops_the_run_when_a_setting_is_missing_or_not_an_object(
    ) -> Result<(), WorkflowError> {
        let query_missing = "Query is undefined.";
        let query_not_object = "Query is should be of type object.";
        let select_missing = "Fields to pass on is empty. Choose the fields the next steps need.";
        let select_not_object = "Fields to pass on could not be read. Choose the fields again.";
        let json_missing = "JSON is undefined.";
        let json_not_object = "JSON is should be of type object.";
        let list_missing = "json-array is undefined.";
        let list_not_list = "json-array is should be of type object.";
        for (action, args, message) in [
            ("find-one", json!({}), query_missing),
            ("find-one", json!({ "query": "" }), query_missing),
            ("find-one", json!({ "query": null }), query_missing),
            ("find-one", json!({ "query": 0 }), query_missing),
            ("find-one", json!({ "query": false }), query_missing),
            ("find-one", json!({ "query": 5 }), query_not_object),
            ("find-one", json!({ "query": true }), query_not_object),
            ("find-one", json!({ "query": "\"text\"" }), query_not_object),
            ("find-one", json!({ "query": {} }), select_missing),
            (
                "find-one",
                json!({ "query": {}, "select": "" }),
                select_missing,
            ),
            (
                "find-one",
                json!({ "query": {}, "select": 5 }),
                select_not_object,
            ),
            (
                "find-one",
                json!({ "query": {}, "select": "\"x\"" }),
                select_not_object,
            ),
            (
                "find-many",
                json!({ "query": { "name": "a" } }),
                select_missing,
            ),
            (
                "find-many",
                json!({ "query": { "name": "a" }, "select": 7 }),
                select_not_object,
            ),
            ("create-one", json!({}), json_missing),
            // The record is the JSON Object setting, not Data.
            (
                "create-one",
                json!({ "data": { "name": "new" } }),
                json_missing,
            ),
            ("create-one", json!({ "json": "" }), json_missing),
            ("create-one", json!({ "json": 5 }), json_not_object),
            ("create-one", json!({ "json": "\"text\"" }), json_not_object),
            ("create-many", json!({}), list_missing),
            (
                "create-many",
                json!({ "data": [{ "name": "new" }] }),
                list_missing,
            ),
            ("create-many", json!({ "json-array": "" }), list_missing),
            ("create-many", json!({ "json-array": {} }), list_not_list),
            ("create-many", json!({ "json-array": "{}" }), list_not_list),
            ("create-many", json!({ "json-array": 5 }), list_not_list),
            (
                "create-many",
                json!({ "json-array": "null" }),
                list_not_list,
            ),
            // Update reads its data before its query.
            ("update-one", json!({}), json_missing),
            ("update-one", json!({ "query": {} }), json_missing),
            ("update-one", json!({ "data": "" }), json_missing),
            ("update-one", json!({ "data": 5 }), json_not_object),
            (
                "update-one",
                json!({ "data": { "name": "z" } }),
                query_missing,
            ),
            (
                "update-one",
                json!({ "data": { "name": "z" }, "query": 5 }),
                query_not_object,
            ),
            ("update-many", json!({ "query": {} }), json_missing),
            (
                "update-many",
                json!({ "data": { "name": "z" } }),
                query_missing,
            ),
            ("delete-one", json!({}), query_missing),
            ("delete-one", json!({ "query": 7 }), query_not_object),
            ("delete-many", json!({ "query": "" }), query_missing),
        ] {
            let store = labels();
            let before = rows(&store).await?;
            let (outcome, logs) = run_label(&store, action, args.clone()).await;
            assert_eq!(outcome, stopped(message), "{action} {args}");
            assert_eq!(logs, refused_log(message), "{action} {args}");
            assert_eq!(rows(&store).await?, before, "{action} {args}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_step_takes_its_error_output_when_it_cannot_read_a_setting(
    ) -> Result<(), WorkflowError> {
        for (action, args, reason) in [
            // JavaScript cannot read the keys of null.
            ("find-one", json!({ "query": "null", "select": { "name": true } }), NULL_DOCUMENT),
            ("find-one", json!({ "query": { "name": "a" }, "select": "null" }), NULL_DOCUMENT),
            ("create-one", json!({ "json": "null" }), NULL_DOCUMENT),
            ("update-one", json!({ "data": "null", "query": { "name": "a" } }), NULL_DOCUMENT),
            ("update-one", json!({ "data": { "name": "z" }, "query": "null" }), NULL_DOCUMENT),
            ("update-many", json!({ "data": "null", "query": 5 }), NULL_DOCUMENT),
            ("delete-one", json!({ "query": "null" }), NULL_DOCUMENT),
            // Text that is not JSON.
            (
                "find-one",
                json!({ "query": "{bad", "select": 5 }),
                "Query could not be read as JSON: key must be a string at line 1 column 2",
            ),
            (
                "find-one",
                json!({ "query": {}, "select": "{\"name\": true" }),
                "Fields to pass on could not be read as JSON: EOF while parsing an object at line 1 column 13",
            ),
            (
                "create-one",
                json!({ "json": "{oops" }),
                "JSON Object could not be read as JSON: key must be a string at line 1 column 2",
            ),
            (
                "create-many",
                json!({ "json-array": "[1" }),
                "JSON Array could not be read as JSON: EOF while parsing a list at line 1 column 2",
            ),
            (
                "update-one",
                json!({ "data": "{", "query": {} }),
                "Data (JSON Object) could not be read as JSON: EOF while parsing an object at line 1 column 1",
            ),
        ] {
            let store = labels();
            let before = rows(&store).await?;
            let (outcome, logs) = run_label(&store, action, args.clone()).await;
            assert_eq!(outcome, error_port(reason), "{action} {args}");
            assert_eq!(logs, failed_log(reason), "{action} {args}");
            assert_eq!(rows(&store).await?, before, "{action} {args}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_step_takes_its_error_output_when_the_store_fails() {
        let reason = "the database is down";
        for (action, args) in [
            (
                "find-one",
                json!({ "query": {}, "select": { "name": true } }),
            ),
            (
                "find-many",
                json!({ "query": {}, "select": { "name": true } }),
            ),
            ("create-one", json!({ "json": { "name": "new" } })),
            ("create-many", json!({ "json-array": [{ "name": "new" }] })),
            (
                "update-one",
                json!({ "data": { "name": "z" }, "query": {} }),
            ),
            (
                "update-many",
                json!({ "data": { "name": "z" }, "query": {} }),
            ),
            ("delete-one", json!({ "query": {} })),
            ("delete-many", json!({ "query": {} })),
        ] {
            let (outcome, logs) = run_label(&BrokenStore, action, args).await;
            assert_eq!(outcome, error_port(reason), "{action}");
            assert_eq!(logs, failed_log(reason), "{action}");
        }
    }

    #[tokio::test]
    async fn create_takes_its_error_output_when_the_store_refuses_a_private_record(
    ) -> Result<(), WorkflowError> {
        let refusal = workflow_private_record_refusal("Incident");
        let store = InMemoryBaseModelStore::default();
        let (outcome, logs) = run_on(
            &store,
            "Incident",
            "create-one",
            json!({ "json": { "title": "secret", "isPrivate": true } }),
        )
        .await;
        assert_eq!(outcome, error_port(&refusal));
        assert_eq!(logs, failed_log(&refusal));

        // Create Many stops at the record refused; those before it stay.
        let (outcome, logs) = run_on(
            &store,
            "Incident",
            "create-many",
            json!({ "json-array": [
                { "_id": uid(1), "title": "open" },
                { "_id": uid(2), "title": "secret", "isPrivate": true },
                { "_id": uid(3), "title": "never" }
            ] }),
        )
        .await;
        assert_eq!(outcome, error_port(&refusal));
        assert_eq!(logs, failed_log(&refusal));
        let incidents = store
            .find_many("Incident", &principal(PROJECT), &Map::new(), 10)
            .await?;
        assert_eq!(
            incidents,
            [json!({ "_id": uid(1), "projectId": PROJECT, "title": "open" })]
        );
        Ok(())
    }

    // ------------------------------------------------------------------
    // Find One and Find Many
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn find_one_reads_the_first_record_its_query_matches_in_the_project() {
        let store = labels();
        let name = json!({ "name": true });
        for (query, model) in [
            (
                json!({ "name": "a" }),
                json!({ "_id": uid(1), "name": "a" }),
            ),
            (
                json!({ "name": "c" }),
                json!({ "_id": uid(6), "name": "c" }),
            ),
            // "id" is the "_id" column, unless "_id" is given too.
            (
                json!({ "id": uid(2) }),
                json!({ "_id": uid(2), "name": "b" }),
            ),
            (
                json!({ "id": uid(2), "_id": uid(3) }),
                json!({ "_id": uid(3), "name": "a" }),
            ),
            // The run's project, whatever the query says.
            (
                json!({ "projectId": OTHER_PROJECT, "name": "b" }),
                json!({ "_id": uid(2), "name": "b" }),
            ),
            (json!({ "_id": uid(4) }), Value::Null),
            // Never a private record.
            (json!({ "_id": uid(5) }), Value::Null),
            (json!({ "name": "zzz" }), Value::Null),
            // A list has no keys of its own to match on.
            (json!([]), json!({ "_id": uid(1), "name": "a" })),
            (
                json!("{\"name\":\"b\"}"),
                json!({ "_id": uid(2), "name": "b" }),
            ),
        ] {
            let args = json!({ "query": query, "select": name });
            let (outcome, logs) = run_label(&store, "find-one", args.clone()).await;
            assert_eq!(outcome, success(json!({ "model": model })), "{args}");
            assert!(logs.is_empty());
        }
    }

    #[tokio::test]
    async fn find_returns_the_fields_its_select_names_and_the_id() {
        let store = labels();
        for (select, model) in [
            (
                json!({ "name": true, "description": false }),
                json!({ "_id": uid(1), "name": "a" }),
            ),
            // Only false leaves a field out.
            (
                json!({ "name": "false", "description": null }),
                json!({ "_id": uid(1), "name": "a", "description": "label 1" }),
            ),
            (json!({}), json!({ "_id": uid(1) })),
            (json!({ "id": true }), json!({ "_id": uid(1) })),
            (
                json!("{\"description\":true}"),
                json!({ "_id": uid(1), "description": "label 1" }),
            ),
        ] {
            let args = json!({ "query": { "name": "a" }, "select": select });
            let (outcome, _) = run_label(&store, "find-one", args.clone()).await;
            assert_eq!(outcome, success(json!({ "model": model })), "{args}");
        }
        let (outcome, _) = run_label(
            &store,
            "find-many",
            json!({ "query": { "name": "a" }, "select": { "description": true } }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "models": [
                { "_id": uid(1), "description": "label 1" },
                { "_id": uid(3), "description": "label 3" }
            ] }))
        );
    }

    #[tokio::test]
    async fn find_returns_each_of_a_list_of_related_records_as_a_record() {
        let store = InMemoryBaseModelStore::default();
        let fields = json!({ "title": "t", "labels": [{ "_id": uid(9), "name": "l", "x": 1 }] });
        store.seed_record("Incident", PROJECT, &uid(1), object(fields), false);
        let (outcome, _) = run_on(
            &store,
            "Incident",
            "find-one",
            json!({ "query": {}, "select": { "labels": true } }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "model": {
                "_id": uid(1),
                "labels": [{ "_id": uid(9), "name": "l" }]
            } }))
        );
    }

    // ------------------------------------------------------------------
    // Create One and Create Many
    // ------------------------------------------------------------------

    /// What Create says of keys that are not columns of a label.
    fn ignored_on_label(prefix: &str, keys: &str) -> String {
        format!(
            "{prefix}Ignored {keys}: not columns on Label. Columns you can use: _id, archivedAt, \
             archivedByUser, archivedByUserId, color, createdAt, createdByActorId, \
             createdByActorType, createdByUser, createdByUserId, deletedAt, description, \
             isArchived, lastModifiedAt, lastModifiedByActorId, lastModifiedByActorType, \
             lastModifiedByUser, lastModifiedByUserId, name, nameSortKey, project, projectId, \
             slug, updatedAt, version."
        )
    }

    #[tokio::test]
    async fn create_one_writes_the_columns_of_a_record_in_the_run_s_project(
    ) -> Result<(), WorkflowError> {
        for (json, model, logs) in [
            (
                json!({ "_id": uid(10), "name": "new", "description": "d" }),
                json!({ "_id": uid(10), "projectId": PROJECT, "name": "new", "description": "d" }),
                vec![],
            ),
            // Keys that are not columns are left out, and the log says so.
            (
                json!({ "_id": uid(11), "name": "new", "foo": 1, "bar": "x" }),
                json!({ "_id": uid(11), "projectId": PROJECT, "name": "new" }),
                vec![ignored_on_label("", "bar, foo")],
            ),
            // "id" is the "_id" column, and wins over it.
            (
                json!({ "id": uid(12), "name": "aliased" }),
                json!({ "_id": uid(12), "projectId": PROJECT, "name": "aliased" }),
                vec![],
            ),
            (
                json!({ "id": uid(13), "_id": uid(14), "name": "both" }),
                json!({ "_id": uid(13), "projectId": PROJECT, "name": "both" }),
                vec![],
            ),
            // The run's project, whichever the record names.
            (
                json!({ "_id": uid(15), "name": "moved", "projectId": OTHER_PROJECT, "project": { "_id": OTHER_PROJECT } }),
                json!({ "_id": uid(15), "projectId": PROJECT, "name": "moved" }),
                vec![],
            ),
            (
                json!(format!("{{\"_id\":\"{}\",\"name\":\"text\"}}", uid(16))),
                json!({ "_id": uid(16), "projectId": PROJECT, "name": "text" }),
                vec![],
            ),
        ] {
            let store = InMemoryBaseModelStore::default();
            let args = json!({ "json": json });
            let (outcome, log) = run_label(&store, "create-one", args.clone()).await;
            assert_eq!(outcome, success(json!({ "model": model })), "{args}");
            assert_eq!(log, logs, "{args}");
            assert_eq!(rows(&store).await?, [model], "{args}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn create_reads_related_records_as_records_of_their_own() {
        let store = InMemoryBaseModelStore::default();
        for (related, model) in [
            // "id" wins over "_id", and what is not a column is left out.
            (
                json!({ "id": uid(41), "_id": uid(43), "name": "n", "project": { "id": PROJECT, "bad": 1 } }),
                json!({ "_id": uid(41), "name": "n" }),
            ),
            // One record: the first of a list.
            (
                json!([{ "id": uid(41), "foo": 1 }, { "id": uid(42) }]),
                json!({ "_id": uid(41) }),
            ),
            (json!([]), json!([])),
            (json!("abc"), json!({})),
            (json!(0), json!(0)),
        ] {
            let json = json!({ "createdByUser": related });
            let (outcome, _) = run_label(&store, "create-one", json!({ "json": json })).await;
            let created = outcome.pointer("/values/model/createdByUser").cloned();
            assert_eq!(created, Some(model), "{related}");
        }
        // Many records: each of a list, or a lone one as a list of one.
        let (outcome, _) = run_on(
            &store,
            "Incident",
            "create-one",
            json!({ "json": {
                "title": "t",
                "labels": [{ "id": uid(50), "foo": 1 }, "x"],
                "monitors": { "id": uid(51) },
                "onCallDutyPolicies": []
            } }),
        )
        .await;
        assert_eq!(
            outcome.pointer("/values/model/labels"),
            Some(&json!([{ "_id": uid(50) }, {}]))
        );
        assert_eq!(
            outcome.pointer("/values/model/monitors"),
            Some(&json!([{ "_id": uid(51) }]))
        );
        assert_eq!(
            outcome.pointer("/values/model/onCallDutyPolicies"),
            Some(&json!([]))
        );
    }

    #[tokio::test]
    async fn create_many_creates_each_record_and_logs_the_keys_it_ignores(
    ) -> Result<(), WorkflowError> {
        let store = InMemoryBaseModelStore::default();
        let (outcome, logs) = run_label(&store, "create-many", json!({ "json-array": [] })).await;
        assert_eq!(outcome, success(json!({ "models": [] })));
        assert!(logs.is_empty());

        let (outcome, logs) = run_label(
            &store,
            "create-many",
            json!({ "json-array": [
                { "_id": uid(20), "name": "one" },
                { "_id": uid(21), "name": "two", "bad": 1, "worse": 2 }
            ] }),
        )
        .await;
        let one = json!({ "_id": uid(20), "projectId": PROJECT, "name": "one" });
        let two = json!({ "_id": uid(21), "projectId": PROJECT, "name": "two" });
        assert_eq!(outcome, success(json!({ "models": [one, two] })));
        assert_eq!(logs, [ignored_on_label("Item 2: ", "bad, worse")]);

        let text = format!(
            "[{{\"_id\":\"{}\",\"name\":\"t\"}},{{\"id\":\"{}\",\"name\":\"u\",\"projectId\":\"{OTHER_PROJECT}\"}}]",
            uid(22),
            uid(23)
        );
        let (outcome, logs) = run_label(&store, "create-many", json!({ "json-array": text })).await;
        let t = json!({ "_id": uid(22), "projectId": PROJECT, "name": "t" });
        let u = json!({ "_id": uid(23), "projectId": PROJECT, "name": "u" });
        assert_eq!(outcome, success(json!({ "models": [t, u] })));
        assert!(logs.is_empty());
        assert_eq!(rows(&store).await?, [one, two, t, u]);

        // What is not an object is a record with no columns of its own.
        let empty = InMemoryBaseModelStore::default();
        let (outcome, logs) = run_label(
            &empty,
            "create-many",
            json!({ "json-array": [null, 5, "ab", [1], false] }),
        )
        .await;
        let created = outcome
            .pointer("/values/models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .map(|model| model["projectId"].clone())
                    .collect::<Vec<_>>()
            });
        assert_eq!(created, Some(vec![json!(PROJECT); 5]));
        assert_eq!(
            logs,
            [
                ignored_on_label("Item 3: ", "0, 1"),
                ignored_on_label("Item 4: ", "0")
            ]
        );
        assert_eq!(rows(&empty).await?.len(), 5);
        Ok(())
    }

    #[test]
    fn columns_are_listed_in_javascript_s_locale_order() {
        let mut names = vec!["b", "_id", "B", "a1", "aB", "ab", "a", "A", "a_", "2"];
        names.sort_by(|a, b| locale_order(a, b));
        assert_eq!(
            names,
            ["_id", "2", "a", "A", "a_", "a1", "ab", "aB", "b", "B"]
        );
    }

    // ------------------------------------------------------------------
    // Update and Delete
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn update_one_updates_the_first_record_its_query_matches() -> Result<(), WorkflowError> {
        let store = labels();
        let (outcome, logs) = run_label(
            &store,
            "update-one",
            json!({ "data": { "name": "z" }, "query": { "name": "a" } }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 1 })));
        assert_eq!(logs, ["Updated 1 Label(s)."]);
        let (outcome, logs) = run_label(
            &store,
            "update-one",
            json!({ "data": "{\"description\":\"new\"}", "query": "{\"name\":\"c\"}" }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 1 })));
        assert_eq!(logs, ["Updated 1 Label(s)."]);
        // A record stays in its project.
        let (outcome, _) = run_label(
            &store,
            "update-one",
            json!({
                "data": { "name": "y", "projectId": OTHER_PROJECT, "project": { "_id": OTHER_PROJECT } },
                "query": { "id": uid(2) }
            }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 1 })));
        let (outcome, logs) = run_label(
            &store,
            "update-one",
            json!({ "data": { "name": "z" }, "query": { "name": "nothing" } }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 0 })));
        assert_eq!(logs, ["Updated 0 Label(s)."]);

        let mut described = label(6, "c");
        described["description"] = json!("new");
        let mut other = label(4, "a");
        other["projectId"] = json!(OTHER_PROJECT);
        assert_eq!(
            rows(&store).await?,
            [
                label(1, "z"),
                label(2, "y"),
                label(3, "a"),
                described,
                other
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn update_many_updates_the_records_its_query_matches() -> Result<(), WorkflowError> {
        let store = labels();
        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "description": "seen" }, "query": { "name": "a" } }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 2 })));
        assert_eq!(logs, ["Updated 2 Label(s)."]);
        let descriptions: Vec<Value> = rows(&store)
            .await?
            .into_iter()
            .map(|row| row["description"].clone())
            .collect();
        assert_eq!(
            descriptions,
            ["seen", "label 2", "seen", "label 6", "label 4"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_deletes_the_records_its_query_matches() -> Result<(), WorkflowError> {
        let store = labels();
        let (outcome, logs) =
            run_label(&store, "delete-one", json!({ "query": { "name": "a" } })).await;
        assert_eq!(outcome, success(json!({ "items-deleted": 1 })));
        assert_eq!(logs, ["Deleted 1 Label(s)."]);
        let (outcome, logs) = run_label(
            &store,
            "delete-one",
            json!({ "query": format!("{{\"id\":\"{}\"}}", uid(6)) }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-deleted": 1 })));
        assert_eq!(logs, ["Deleted 1 Label(s)."]);
        let (outcome, logs) =
            run_label(&store, "delete-one", json!({ "query": { "name": "none" } })).await;
        assert_eq!(outcome, success(json!({ "items-deleted": 0 })));
        assert_eq!(logs, ["Deleted 0 Label(s)."]);
        let (outcome, logs) = run_label(&store, "delete-many", json!({ "query": {} })).await;
        assert_eq!(outcome, success(json!({ "items-deleted": 2 })));
        assert_eq!(logs, ["Deleted 2 Label(s)."]);
        // What is left: the other project's label, and the private one.
        let mut other = label(4, "a");
        other["projectId"] = json!(OTHER_PROJECT);
        assert_eq!(rows(&store).await?, [other]);
        assert!(store.is_private_record("Label", &uid(5)).await);
        Ok(())
    }

    // ------------------------------------------------------------------
    // Skip and Limit
    // ------------------------------------------------------------------

    #[test]
    fn parse_int_reads_text_as_javascript_does() {
        for (text, number) in [
            ("2", 2.0),
            ("+3", 3.0),
            ("-2", -2.0),
            ("3abc", 3.0),
            ("\n 2 ", 2.0),
            (" 0x2", 2.0),
            ("0X1f", 31.0),
            ("-0x10", -16.0),
            ("1e3", 1.0),
            ("2.9", 2.0),
            ("12345678901234567890", 12_345_678_901_234_567_890.0),
        ] {
            assert_eq!(parse_int(text), number, "{text}");
        }
        assert!(parse_int("-0").is_sign_negative());
        for text in ["", "x", "0x", "-", "0xg", "\u{00a0}"] {
            assert!(parse_int(text).is_nan(), "{text}");
        }
    }

    /// Twelve labels, `n` named "label n", all in the run's project.
    fn twelve_labels() -> InMemoryBaseModelStore {
        let store = InMemoryBaseModelStore::default();
        for n in 1..=12 {
            let fields = json!({ "name": format!("label {n}") });
            store.seed_record("Label", PROJECT, &uid(n), object(fields), false);
        }
        store
    }

    /// The labels Find Many returns with Skip and Limit `page`, by number.
    async fn found(store: &dyn BaseModelStore, page: Value) -> (Value, Vec<String>) {
        let mut args = json!({ "query": {}, "select": { "name": true } });
        for (key, value) in object(page) {
            args[key] = value;
        }
        let (outcome, logs) = run_label(store, "find-many", args).await;
        let numbers = outcome
            .pointer("/values/models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| model["_id"].as_str()?.get(24..)?.parse::<u32>().ok())
                    .collect::<Vec<_>>()
            });
        (numbers.map_or(outcome, |numbers| json!(numbers)), logs)
    }

    #[tokio::test]
    async fn find_many_reads_skip_and_limit_as_node_does() {
        let store = twelve_labels();
        let all: Vec<u32> = (1..=12).collect();
        let first_ten: Vec<u32> = (1..=10).collect();
        let capped = vec![
            "Limit cannot be 20000".to_string(),
            "Setting the limit to 10000".to_string(),
        ];
        for (page, numbers, logs) in [
            // Ten unless told otherwise.
            (json!({}), json!(first_ten), vec![]),
            (json!({ "limit": "", "skip": "" }), json!(first_ten), vec![]),
            (
                json!({ "limit": true, "skip": true }),
                json!(first_ten),
                vec![],
            ),
            (json!({ "limit": null }), json!(first_ten), vec![]),
            (json!({ "limit": 2 }), json!([1, 2]), vec![]),
            (json!({ "limit": "2", "skip": "1" }), json!([2, 3]), vec![]),
            (json!({ "limit": 3, "skip": 10 }), json!([11, 12]), vec![]),
            (json!({ "skip": 20 }), json!([]), vec![]),
            (json!({ "limit": "3abc" }), json!([1, 2, 3]), vec![]),
            (json!({ "limit": " 0x2" }), json!([1, 2]), vec![]),
            (json!({ "limit": 2.5 }), json!([1, 2]), vec![]),
            // No more than 10,000, said in the log.
            (json!({ "limit": 20000 }), json!(all), capped.clone()),
            (json!({ "limit": "20000" }), json!(all), capped.clone()),
            (
                json!({ "limit": 1e21 }),
                json!(all),
                vec![
                    "Limit cannot be 1e+21".to_string(),
                    "Setting the limit to 10000".to_string(),
                ],
            ),
            // The database reads Limit 0, or one that is not a number, as no
            // limit, and a Skip that is not a number as 0.
            (json!({ "limit": 0 }), json!(all), vec![]),
            (json!({ "limit": "-0" }), json!(all), vec![]),
            (json!({ "limit": "abc", "skip": "x" }), json!(all), vec![]),
        ] {
            let (outcome, log) = found(&store, page.clone()).await;
            assert_eq!(outcome, numbers, "{page}");
            assert_eq!(log, logs, "{page}");
        }
    }

    #[tokio::test]
    async fn a_skip_or_limit_below_zero_takes_the_error_output() -> Result<(), WorkflowError> {
        let reason = "positiveNumber cannot be less than 0";
        let store = twelve_labels();
        for page in [
            json!({ "limit": -1 }),
            json!({ "skip": -2 }),
            json!({ "skip": "-2" }),
            json!({ "limit": "-1", "skip": 1 }),
        ] {
            let (outcome, logs) = found(&store, page.clone()).await;
            assert_eq!(outcome, error_port(reason), "{page}");
            assert_eq!(logs, failed_log(reason), "{page}");
        }
        for (action, args) in [
            (
                "update-many",
                json!({ "data": { "name": "z" }, "query": {}, "limit": -3 }),
            ),
            ("delete-many", json!({ "query": {}, "skip": "-1" })),
        ] {
            let (outcome, logs) = run_label(&store, action, args).await;
            assert_eq!(outcome, error_port(reason), "{action}");
            assert_eq!(logs, failed_log(reason), "{action}");
        }
        assert_eq!(rows(&store).await?.len(), 12);
        Ok(())
    }

    #[tokio::test]
    async fn a_step_reads_skip_and_limit_where_node_s_does() {
        let store = twelve_labels();
        let capped = [
            "Limit cannot be 20000".to_string(),
            "Setting the limit to 10000".to_string(),
        ];
        // Find Many reads Skip and Limit before the keys of its select, and
        // checks them last.
        let (outcome, logs) = found(&store, json!({ "select": "null", "limit": 20000 })).await;
        assert_eq!(outcome, error_port(NULL_DOCUMENT));
        assert_eq!(logs, [&capped[..], &failed_log(NULL_DOCUMENT)].concat());
        let (outcome, _) = found(&store, json!({ "select": "null", "limit": -1 })).await;
        assert_eq!(outcome, error_port(NULL_DOCUMENT));
        // ... and after the keys of its query.
        let (outcome, logs) = found(&store, json!({ "query": "null", "limit": 20000 })).await;
        assert_eq!(outcome, error_port(NULL_DOCUMENT));
        assert_eq!(logs, failed_log(NULL_DOCUMENT));
        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "name": "z" }, "query": "null", "limit": 20000 }),
        )
        .await;
        assert_eq!(outcome, error_port(NULL_DOCUMENT));
        assert_eq!(logs, failed_log(NULL_DOCUMENT));
        let (outcome, logs) = run_label(
            &store,
            "delete-many",
            json!({ "query": {}, "limit": 20000, "skip": -1 }),
        )
        .await;
        let reason = "positiveNumber cannot be less than 0";
        assert_eq!(outcome, error_port(reason));
        assert_eq!(logs, [&capped[..], &failed_log(reason)].concat());
    }

    #[tokio::test]
    async fn update_many_and_delete_many_act_on_the_page_of_records() -> Result<(), WorkflowError> {
        let store = twelve_labels();
        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "name": "z" }, "query": {}, "limit": "2", "skip": 1 }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 2 })));
        assert_eq!(logs, ["Updated 2 Label(s)."]);
        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "description": "d" }, "query": {} }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 10 })));
        assert_eq!(logs, ["Updated 10 Label(s)."]);
        let names: Vec<Value> = rows(&store)
            .await?
            .into_iter()
            .map(|row| row["name"].clone())
            .collect();
        assert_eq!(
            names[..4],
            [json!("label 1"), json!("z"), json!("z"), json!("label 4")]
        );
        let (outcome, logs) = run_label(
            &store,
            "update-many",
            json!({ "data": { "name": "all" }, "query": {}, "limit": 99999 }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-updated": 12 })));
        assert_eq!(
            logs,
            [
                "Limit cannot be 99999",
                "Setting the limit to 10000",
                "Updated 12 Label(s)."
            ]
        );

        let (outcome, logs) = run_label(
            &store,
            "delete-many",
            json!({ "query": {}, "limit": 2, "skip": 1 }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-deleted": 2 })));
        assert_eq!(logs, ["Deleted 2 Label(s)."]);
        let ids: Vec<Value> = rows(&store)
            .await?
            .into_iter()
            .map(|row| row["_id"].clone())
            .collect();
        assert_eq!(ids[..2], [json!(uid(1)), json!(uid(4))]);
        let (outcome, logs) = run_label(
            &store,
            "delete-many",
            json!({ "query": {}, "limit": 10001 }),
        )
        .await;
        assert_eq!(outcome, success(json!({ "items-deleted": 10 })));
        assert_eq!(
            logs,
            [
                "Limit cannot be 10001",
                "Setting the limit to 10000",
                "Deleted 10 Label(s)."
            ]
        );
        assert!(rows(&store).await?.is_empty());
        Ok(())
    }

    // ------------------------------------------------------------------
    // Triggers
    // ------------------------------------------------------------------

    const TRIGGERS: [&str; 3] = ["on-create", "on-update", "on-delete"];

    #[tokio::test]
    async fn a_trigger_passes_on_the_record_the_event_carried() {
        let store = labels();
        for (args, values) in [
            (json!({}), json!({ "model": {} })),
            // Columns only, and what the event says of it besides.
            (
                json!({ "data": {
                    "_id": uid(1),
                    "name": "a",
                    "foo": 1,
                    "miscData": { "updatedFields": { "name": "a" }, "heardOnlyWhereWatched": true }
                } }),
                json!({
                    "model": { "_id": uid(1), "name": "a" },
                    "updatedFields": { "name": "a" },
                    "heardOnlyWhereWatched": true
                }),
            ),
            (
                json!({ "data": { "_id": uid(1), "miscData": { "model": "x", "list": [1] } } }),
                json!({ "model": "x", "list": [1] }),
            ),
            (
                json!({ "data": { "_id": uid(1), "miscData": "ab" } }),
                json!({ "model": { "_id": uid(1) }, "0": "a", "1": "b" }),
            ),
            // The ID the run was asked about is the record's.
            (
                json!({ "data": { "_id": uid(1), "name": "a" }, "_id": uid(2) }),
                json!({ "model": { "_id": uid(2), "name": "a" } }),
            ),
            (
                json!({ "data": { "name": "a" }, "_id": "" }),
                json!({ "model": { "name": "a" } }),
            ),
            (
                json!({ "data": { "_id": 5, "name": "a" } }),
                json!({ "model": { "_id": 5, "name": "a" } }),
            ),
            (json!({ "data": "not a record" }), json!({ "model": {} })),
            // No fields to pass on: nothing is read again.
            (
                json!({ "data": { "_id": uid(2), "name": "kept" }, "select": {} }),
                json!({ "model": { "_id": uid(2), "name": "kept" } }),
            ),
            (
                json!({ "data": { "_id": uid(2), "name": "kept" }, "select": 5 }),
                json!({ "model": { "_id": uid(2), "name": "kept" } }),
            ),
            (
                json!({ "data": { "name": "kept" }, "select": { "name": true } }),
                json!({ "model": { "name": "kept" } }),
            ),
        ] {
            for trigger in TRIGGERS {
                let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
                assert_eq!(outcome, success(values.clone()), "{trigger} {args}");
                assert!(logs.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn a_trigger_writes_a_list_of_related_records_as_records() {
        let store = InMemoryBaseModelStore::default();
        let (outcome, _) = run_on(
            &store,
            "Incident",
            "on-create",
            json!({ "data": {
                "_id": uid(30),
                "labels": [{ "id": uid(50), "foo": 1 }, { "_id": uid(51), "name": "l", "foo": 1 }],
                "createdByUser": { "id": uid(41), "zzz": 1 }
            } }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "model": {
                "_id": uid(30),
                "labels": [{}, { "_id": uid(51), "name": "l" }],
                "createdByUser": { "id": uid(41), "zzz": 1 }
            } }))
        );
    }

    #[tokio::test]
    async fn a_trigger_reads_the_fields_to_pass_on_again() {
        let store = labels();
        for (args, model) in [
            (
                json!({ "data": { "_id": uid(1), "name": "payload" }, "select": { "description": true } }),
                json!({ "_id": uid(1), "description": "label 1" }),
            ),
            // "true" and "false" written as text are true and false.
            (
                json!({ "data": { "_id": uid(1) }, "select": { "name": "true", "description": "false" } }),
                json!({ "_id": uid(1), "name": "a" }),
            ),
            (
                json!({ "data": { "_id": uid(2) }, "select": "{\"description\":true}" }),
                json!({ "_id": uid(2), "description": "label 2" }),
            ),
            (
                json!({ "_id": uid(6), "select": { "id": true, "name": true } }),
                json!({ "_id": uid(6), "name": "c" }),
            ),
            (
                json!({ "_id": uid(6), "select": "5" }),
                json!({ "_id": uid(6) }),
            ),
            (
                json!({ "_id": uid(6), "select": "null" }),
                json!({ "_id": uid(6) }),
            ),
        ] {
            for trigger in TRIGGERS {
                let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
                assert_eq!(
                    outcome,
                    success(json!({ "model": model })),
                    "{trigger} {args}"
                );
                assert!(logs.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn a_trigger_refuses_a_private_record() {
        let store = labels();
        let refusal = workflow_private_record_refusal("Label");
        assert!(refusal.starts_with("This label was not found"));
        for args in [
            json!({ "data": { "_id": uid(5), "name": "a" } }),
            json!({ "data": { "_id": uid(1) }, "_id": uid(5), "select": { "name": true } }),
        ] {
            for trigger in TRIGGERS {
                let (outcome, logs) = run_label(&store, trigger, args.clone()).await;
                assert_eq!(outcome, json!({ "private": refusal }), "{trigger} {args}");
                assert_eq!(logs, std::slice::from_ref(&refusal));
            }
        }
        // Only an ID that is a UUID is looked up.
        store.seed_record("Label", PROJECT, "not-a-uuid", Map::new(), true);
        let (outcome, logs) = run_label(
            &store,
            "on-create",
            json!({ "data": { "_id": "not-a-uuid", "name": "a" } }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "model": { "_id": "not-a-uuid", "name": "a" } }))
        );
        assert!(logs.is_empty());

        let incidents = InMemoryBaseModelStore::default();
        let secret = object(json!({ "title": "secret", "isPrivate": true }));
        incidents.seed_record("Incident", PROJECT, &uid(31), secret, false);
        let refusal = workflow_private_record_refusal("Incident");
        let (outcome, logs) = run_on(
            &incidents,
            "Incident",
            "on-update",
            json!({ "_id": uid(31) }),
        )
        .await;
        assert_eq!(outcome, json!({ "private": refusal }));
        assert_eq!(logs, [refusal]);
    }

    #[tokio::test]
    async fn a_trigger_stops_the_run_when_it_cannot_read_the_record_again() {
        let store = labels();
        let missing = format!("Model not found with id {}", uid(99));
        let (outcome, logs) = run_label(
            &store,
            "on-update",
            json!({ "data": { "_id": uid(99) }, "select": { "name": true } }),
        )
        .await;
        assert_eq!(outcome, stopped(&missing));
        assert_eq!(logs, [missing]);
        // Not found, on a table with private records, may be private.
        let refusal = workflow_private_record_refusal("Incident");
        let (outcome, logs) = run_on(
            &InMemoryBaseModelStore::default(),
            "Incident",
            "on-create",
            json!({ "data": { "_id": uid(99) }, "select": { "title": true } }),
        )
        .await;
        assert_eq!(outcome, stopped(&refusal));
        assert_eq!(logs, [refusal]);
        // Node throws these without saying them in the log first.
        let (outcome, logs) = run_label(
            &store,
            "on-create",
            json!({ "data": { "_id": uid(1) }, "select": "abc" }),
        )
        .await;
        assert_eq!(
            outcome,
            stopped(
                "Fields to pass on could not be read as JSON: expected value at line 1 column 1"
            )
        );
        assert!(logs.is_empty());
        let (outcome, logs) = run_label(
            &BrokenStore,
            "on-delete",
            json!({ "_id": uid(1), "select": { "name": true } }),
        )
        .await;
        assert_eq!(outcome, stopped("the database is down"));
        assert!(logs.is_empty());
    }

    #[tokio::test]
    async fn on_create_or_update_says_which_happened() {
        let store = labels();
        let long = format!("{} \n\t {}", "x".repeat(30), "y".repeat(30));
        for (what_happened, said) in [
            (None, Ok("created")),
            (Some(json!(null)), Ok("created")),
            (Some(json!("")), Ok("created")),
            (Some(json!("  ")), Ok("created")),
            (Some(json!("created")), Ok("created")),
            (Some(json!("CREATED")), Ok("created")),
            (Some(json!(" Updated ")), Ok("updated")),
            (Some(json!("\u{00a0}updated\u{00a0}")), Ok("updated")),
            (Some(json!("deleted")), Err("deleted")),
            (Some(json!(5)), Err("5")),
            (Some(json!(true)), Err("true")),
            (Some(json!({})), Err("{}")),
            (Some(json!(["a"])), Err("[\"a\"]")),
            (
                Some(json!(long)),
                Err("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx yyyyyyyy…"),
            ),
        ] {
            let mut args = json!({ "data": { "_id": uid(1), "miscData": { "what-happened": "the event's" } } });
            if let Some(value) = what_happened.clone() {
                args["what-happened"] = value;
            }
            let (outcome, logs) = run_label(&store, "on-create-or-update", args).await;
            match said {
                Ok(said) => {
                    let values = json!({ "model": { "_id": uid(1) }, "what-happened": said });
                    assert_eq!(outcome, success(values), "{what_happened:?}");
                    assert!(logs.is_empty());
                }
                Err(quoted) => {
                    let refusal = format!(
                        "What Happened must be \"created\" or \"updated\", not \"{quoted}\"."
                    );
                    assert_eq!(outcome, stopped(&refusal), "{what_happened:?}");
                    assert_eq!(logs, [refusal]);
                }
            }
        }
        let (outcome, _) = run_label(
            &store,
            "on-create-or-update",
            json!({ "_id": uid(2), "select": { "name": true }, "what-happened": "updated" }),
        )
        .await;
        assert_eq!(
            outcome,
            success(json!({ "model": { "_id": uid(2), "name": "b" }, "what-happened": "updated" }))
        );
    }

    #[test]
    fn a_refusal_quotes_the_start_of_a_value_on_one_line() {
        for (value, quoted) in [
            (json!("short"), "short".to_string()),
            (json!("  padded\n"), "padded".to_string()),
            (json!("w".repeat(40)), "w".repeat(40)),
            (json!("é".repeat(41)), format!("{}…", "é".repeat(39))),
            (
                json!(format!("{}{}", "z".repeat(159), "  tail")),
                format!("{}…", "z".repeat(39)),
            ),
            (json!(1.5), "1.5".to_string()),
            (json!(null), "null".to_string()),
        ] {
            assert_eq!(quote(&value), quoted, "{value}");
        }
        // Only the first 160 UTF-16 units are read: an emoji is two.
        let emoji = "😀".repeat(100);
        assert_eq!(quote(&json!(emoji)), format!("{}…", "😀".repeat(39)));
        assert_eq!(
            quote(&json!(format!("{}😀", "a".repeat(159)))),
            format!("{}…", "a".repeat(39))
        );
    }

    #[test]
    fn is_uuid_accepts_a_uuid_in_either_case() {
        assert!(is_uuid(&uid(1)));
        assert!(is_uuid("ABCDEF00-0000-0000-0000-00000000000a"));
        for id in [
            "",
            "not-a-uuid",
            "00000000-0000-0000-0000-00000000000",
            "00000000-0000-0000-0000-0000000000000",
            "00000000x0000-0000-0000-000000000000",
            "0000000g-0000-0000-0000-000000000000",
            "00000000-0000-0000-0000-00000000000é",
        ] {
            assert!(!is_uuid(id), "{id}");
        }
    }

    // ------------------------------------------------------------------
    // The in-memory store
    // ------------------------------------------------------------------

    /// The labels' store, with a monitor beside them and a label that is
    /// private by its own column.
    fn mixed_store() -> InMemoryBaseModelStore {
        let store = labels();
        store.seed_record(
            "Monitor",
            PROJECT,
            &uid(7),
            object(json!({ "name": "a" })),
            false,
        );
        let private = object(json!({ "name": "a", "isPrivate": true }));
        store.seed_record("Label", PROJECT, &uid(8), private, false);
        store
    }

    fn ids(records: &[Value]) -> Vec<Value> {
        records.iter().map(|record| record["_id"].clone()).collect()
    }

    #[tokio::test]
    async fn the_store_finds_a_project_s_records_that_are_not_private() -> Result<(), WorkflowError>
    {
        let store = mixed_store();
        let name_a = object(json!({ "name": "a" }));
        let found = store
            .find_many("Label", &principal(PROJECT), &name_a, 10)
            .await?;
        assert_eq!(found, [label(1, "a"), label(3, "a")]);
        assert_eq!(
            ids(&store
                .find_many("Label", &principal(PROJECT), &name_a, 1)
                .await?),
            [json!(uid(1))]
        );
        let by_alias = object(json!({ "id": uid(2) }));
        assert_eq!(
            ids(&store
                .find_many("Label", &principal(PROJECT), &by_alias, 10)
                .await?),
            [json!(uid(2))]
        );
        let nothing = object(json!({ "color": "red" }));
        assert!(store
            .find_many("Label", &principal(PROJECT), &nothing, 10)
            .await?
            .is_empty());
        assert_eq!(
            ids(&store
                .find_many("Monitor", &principal(PROJECT), &name_a, 10)
                .await?),
            [json!(uid(7))]
        );
        assert_eq!(
            ids(&store
                .find_many("Label", &principal(OTHER_PROJECT), &Map::new(), 10)
                .await?),
            [json!(uid(4))]
        );

        assert!(store.is_private_record("Label", &uid(5)).await);
        assert!(store.is_private_record("Label", &uid(8)).await);
        assert!(!store.is_private_record("Label", &uid(1)).await);
        assert!(!store.is_private_record("Monitor", &uid(5)).await);
        assert!(!store.is_private_record("Label", &uid(99)).await);
        Ok(())
    }

    #[tokio::test]
    async fn the_store_creates_a_record_in_the_project_it_is_given() -> Result<(), WorkflowError> {
        let store = InMemoryBaseModelStore::default();
        let created = store
            .create_one(
                "Label",
                &principal(PROJECT),
                object(json!({ "name": "new", "projectId": OTHER_PROJECT })),
            )
            .await?;
        let id = created["_id"].as_str().unwrap_or_default().to_string();
        assert!(is_uuid(&id), "{id}");
        assert_eq!(
            created,
            json!({ "_id": id, "name": "new", "projectId": PROJECT })
        );
        let kept = store
            .create_one(
                "Label",
                &principal(PROJECT),
                object(json!({ "_id": uid(1), "isPrivate": true })),
            )
            .await?;
        assert_eq!(
            kept,
            json!({ "_id": uid(1), "isPrivate": true, "projectId": PROJECT })
        );
        assert!(store.is_private_record("Label", &uid(1)).await);

        // A private incident is refused, an open one is not.
        let refused = store
            .create_one(
                "Incident",
                &principal(PROJECT),
                object(json!({ "isPrivate": true })),
            )
            .await;
        assert_eq!(
            refused.map_err(|err| err.to_string()),
            Err(workflow_private_record_refusal("Incident"))
        );
        let open = store
            .create_one(
                "Incident",
                &principal(PROJECT),
                object(json!({ "_id": uid(2), "isPrivate": false })),
            )
            .await?;
        assert_eq!(open["isPrivate"], json!(false));
        assert_eq!(rows(&store).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn the_store_updates_a_project_s_records_but_not_their_id_or_project(
    ) -> Result<(), WorkflowError> {
        let store = mixed_store();
        let name_a = object(json!({ "name": "a" }));
        let data =
            object(json!({ "description": "new", "_id": uid(9), "projectId": OTHER_PROJECT }));
        let updated = store
            .update_many("Label", &principal(PROJECT), &name_a, &data, 1)
            .await?;
        let mut first = label(1, "a");
        first["description"] = json!("new");
        assert_eq!(updated, [first.clone()]);
        let updated = store
            .update_many("Label", &principal(PROJECT), &name_a, &data, 10)
            .await?;
        let mut third = label(3, "a");
        third["description"] = json!("new");
        assert_eq!(updated, [first.clone(), third.clone()]);
        // Neither the other project's label, the private ones nor the monitor.
        let mut other = label(4, "a");
        other["projectId"] = json!(OTHER_PROJECT);
        assert_eq!(
            rows(&store).await?,
            [first, label(2, "b"), third, label(6, "c"), other]
        );
        let monitors = store
            .find_many("Monitor", &principal(PROJECT), &Map::new(), 10)
            .await?;
        assert_eq!(
            monitors,
            [json!({ "_id": uid(7), "projectId": PROJECT, "name": "a" })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_store_deletes_a_project_s_records_that_are_not_private(
    ) -> Result<(), WorkflowError> {
        let store = mixed_store();
        let name_a = object(json!({ "name": "a" }));
        assert_eq!(
            store
                .delete_many("Label", &principal(PROJECT), &name_a, 1)
                .await?,
            1
        );
        assert_eq!(
            store
                .delete_many("Label", &principal(PROJECT), &Map::new(), 10)
                .await?,
            3
        );
        assert!(store
            .find_many("Label", &principal(PROJECT), &Map::new(), 10)
            .await?
            .is_empty());
        assert_eq!(
            store
                .delete_many("Label", &principal(PROJECT), &Map::new(), 10)
                .await?,
            0
        );
        assert!(store.is_private_record("Label", &uid(5)).await);
        assert!(store.is_private_record("Label", &uid(8)).await);
        assert_eq!(rows(&store).await?.len(), 1);
        assert_eq!(
            store
                .find_many("Monitor", &principal(PROJECT), &Map::new(), 10)
                .await?
                .len(),
            1
        );
        Ok(())
    }
}
