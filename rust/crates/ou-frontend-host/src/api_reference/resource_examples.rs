//! What the examples of a resource's page hold. A field has the value `example_values.json` gives
//! it, else its schema's own example, else the first of the values it takes; a record that
//! another one names has the ID its own page shows.

use super::catalog::{pascal_case_to_dashes, ReferenceResource, ResourceTable};
use super::request_examples::Sample;
use super::resource_fields::{FieldSource, ReferenceField};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::is_count_by_group_column;
use ou_schema_ir::{answer_envelope, PgColumnDescriptor};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::LazyLock;
use uuid::Builder;

/// When what the examples tell of happened.
const EXAMPLE_TIME: &str = "2026-01-15T10:30:00.000Z";

/// The longest example of its schema a field is shown with where a create could leave it out.
const LONGEST_OPTIONAL_EXAMPLE: usize = 120;

/// How many fields an example sends or shows where the resource itself asks for fewer.
const VALUES_SHOWN: usize = 2;

/// How many fields the example of an update changes, and how many of a record nobody creates
/// are shown.
const FIELDS_SHOWN: usize = 3;

/// The types a request sends in an envelope, by the envelope's name. Any other value is sent as
/// it is.
const SENT_IN_ENVELOPES: [&str; 7] = [
    "Color", "DateTime", "Domain", "Email", "Name", "Phone", "Version",
];

/// The values of fields whose schema has no example, or none that fits its neighbours, by table
/// and field. A field that stands here is shown, also where a create could leave it out: `null`
/// shows it with the value the examples make up, such as the ID of the record it names. A field
/// that only an update can change is what the example of an update changes. The file is this
/// crate's own, and a test reads it.
static VALUES: LazyLock<HashMap<String, Map<String, Value>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("example_values.json")).unwrap_or_default());

/// The tables whose records are read by another record alone, and the field that names it.
const READ_BY: [(&str, &str); 1] = [("TelemetryExceptionActivity", "telemetryExceptionId")];

/// What the example of an update changes, where only some of those who may update the record may
/// change what its create sends: a comment's words are its writer's.
const CHANGED_BY_ALL: [(&str, &str); 1] = [("IncidentPostmortemComment", "isResolved")];

/// The ID of the example record number `index` of the page `page`: the same in every example.
pub(super) fn example_id(page: &str, index: usize) -> String {
    let digest = Sha256::digest(format!("{page}#{index}"));
    let mut bytes = [0; 16];
    for (byte, hashed) in bytes.iter_mut().zip(digest) {
        *byte = hashed;
    }
    Builder::from_random_bytes(bytes).into_uuid().to_string()
}

fn text(text: impl Into<String>) -> Sample {
    Sample::Plain(Value::String(text.into()))
}

fn in_envelope(type_name: &str, value: Value) -> Sample {
    Sample::object([("_type", text(type_name)), ("value", value.into())])
}

/// `at` or later, as a query asks for it.
fn since(at: &str) -> Sample {
    in_envelope("GreaterThan", at.into())
}

/// What every record has, which says little of this one.
fn is_of_every_record(field: &str) -> bool {
    const PREFIXES: [&str; 5] = [
        "createdBy",
        "lastModified",
        "deletedBy",
        "isArchived",
        "archived",
    ];
    matches!(
        field,
        "_id" | "createdAt" | "updatedAt" | "projectId" | "slug"
    ) || PREFIXES.iter().any(|prefix| field.starts_with(prefix))
}

/// The value the schema itself gives for `column`.
fn schemas_example(column: &PgColumnDescriptor) -> Option<&'static str> {
    column
        .example
        .or_else(|| column.values_it_takes().first().copied())
}

/// The column's own example, where it is short enough to be shown unasked.
fn short_example(field: &ReferenceField) -> Option<&'static str> {
    let FieldSource::Column(column) = field.source else {
        return None;
    };
    column
        .example
        .filter(|example| example.len() <= LONGEST_OPTIONAL_EXAMPLE && !example.contains('\n'))
}

/// Whether a create may send `field`, and an example would: it is no ID of another record, no
/// secret, and nothing OneUptime decides.
fn is_worth_sending(field: &ReferenceField) -> bool {
    let FieldSource::Column(column) = field.source else {
        return false;
    };
    !field.create.is_empty()
        && field.kind != "Object ID"
        && column.server_owned.is_none()
        && !column.shown_once
        && !column.holds_a_secret()
        && !is_of_every_record(field.name)
}

/// Whether `field` says in words what the record is.
fn names_the_record(field: &ReferenceField) -> bool {
    match field.name {
        "name" | "title" | "templateName" => true,
        "description" | "note" => short_example(field).is_some(),
        _ => false,
    }
}

fn is_a_relation(field: &ReferenceField) -> bool {
    matches!(field.source, FieldSource::Relation(_))
}

fn is_a_number(kind: &str) -> bool {
    kind.ends_with("Number") || matches!(kind, "Decimal" | "UInt8" | "UInt64")
}

/// Whether a value of `field` is one line.
fn is_one_line(field: &ReferenceField) -> bool {
    let is_long = matches!(
        field.kind,
        "JSON"
            | "JSON Array"
            | "Map(String, String)"
            | "Monitor Steps"
            | "Markdown"
            | "Very Long Text"
            | "HTML"
            | "CSS"
            | "JavaSCript"
            | "File"
            | "Buffer"
    );
    !is_long && !is_a_relation(field) && !field.kind.starts_with("Array")
}

/// Whether `field` holds what a rule adds to the records it matches: a rule that adds nothing is
/// refused.
fn is_what_a_rule_adds(field: &ReferenceField) -> bool {
    matches!(field.name, "labelsToAdd" | "ownerTeams") && is_a_relation(field)
}

/// Whether `field` stands in `example_values.json`.
fn is_picked(resource: &ReferenceResource, field: &ReferenceField) -> bool {
    VALUES
        .get(&resource.table_name)
        .is_some_and(|values| values.contains_key(field.name))
}

/// The value `example_values.json` gives `field`, if it gives one.
fn picked_value(resource: &ReferenceResource, field: &ReferenceField) -> Option<&'static Value> {
    let value = VALUES.get(&resource.table_name)?.get(field.name)?;
    (!value.is_null()).then_some(value)
}

/// A value for a field that nothing else gives one: it fits the field's type.
fn made_up_value(resource: &ReferenceResource, field: &ReferenceField) -> Value {
    match field.name {
        "name" | "title" | "templateName" => return format!("Example {}", resource.name).into(),
        "feedInfoInMarkdown" => return "**Jane Doe** was added as an owner.".into(),
        _ => {}
    }
    match field.kind {
        "Boolean" => true.into(),
        "Color" => "#3498db".into(),
        "Date" | "DateTime64" => EXAMPLE_TIME.into(),
        "Domain" => "example.com".into(),
        "Email" => "jane.doe@example.com".into(),
        "Phone" => "+15555550123".into(),
        "URL" | "Short URL" => "https://example.com".into(),
        "Version" => "1.0.0".into(),
        "JSON" | "Map(String, String)" => json!({}),
        kind if is_a_number(kind) => 10.into(),
        kind if kind.starts_with("Array") || kind == "JSON Array" => json!([]),
        _ => {
            let words = pascal_case_to_dashes(field.name).replace('-', " ");
            format!("Example {words}").into()
        }
    }
}

/// The bytes a request sends as base64, as an answer numbers them.
fn numbered_bytes(base64: &Value) -> Value {
    let bytes = base64.as_str().and_then(|text| STANDARD.decode(text).ok());
    json!({ "type": "Buffer", "data": bytes.unwrap_or_default() })
}

/// The examples of one resource.
pub(super) struct ResourceExamples<'a> {
    resource: &'a ReferenceResource,
    fields: &'a [ReferenceField],
    /// What a create sends, in the model's order.
    created: Vec<&'a ReferenceField>,
    /// What a read selects and an answer shows beside the record's ID.
    shown: Vec<&'a ReferenceField>,
    /// When a record was made, or a telemetry row is from: what lists are sorted by.
    time: Option<&'a ReferenceField>,
}

impl<'a> ResourceExamples<'a> {
    /// The examples of `resource`, whose fields are `fields`.
    pub(super) fn new(resource: &'a ReferenceResource, fields: &'a [ReferenceField]) -> Self {
        let created = Self::created_fields(resource, fields);
        let time = match resource.table {
            ResourceTable::Records(_) => "createdAt",
            ResourceTable::Telemetry(table) => table.default_sort_column,
        };
        let is_readable = |field: &&ReferenceField| !field.read.is_empty() && !is_a_relation(field);
        let time = fields.iter().find(|field| field.name == time);
        let time = time.filter(is_readable);
        let mut shown: Vec<&ReferenceField> = created.iter().copied().filter(is_readable).collect();
        if shown.is_empty() {
            shown = Self::telling_fields(resource, fields);
        }
        if let Some(time) = time.filter(|time| !shown.contains(time)) {
            shown.push(time);
        }
        Self {
            resource,
            fields,
            created,
            shown,
            time,
        }
    }

    /// What the example of a create sends: what it has to, what says in words what the record
    /// is, what `example_values.json` adds, and, where that is little, the first fields the
    /// schema has an example of.
    fn created_fields(
        resource: &ReferenceResource,
        fields: &'a [ReferenceField],
    ) -> Vec<&'a ReferenceField> {
        let is_shown = |field: &&ReferenceField| {
            let is_wanted = is_picked(resource, field) || is_what_a_rule_adds(field);
            field.is_required
                || (!field.create.is_empty() && is_wanted)
                || (is_worth_sending(field) && names_the_record(field))
        };
        let mut names: Vec<&str> = fields
            .iter()
            .filter(is_shown)
            .map(|field| field.name)
            .collect();
        let says_something = |field: &&ReferenceField| {
            names.contains(&field.name) && field.kind != "Object ID" && !is_a_relation(field)
        };
        let missing = VALUES_SHOWN.saturating_sub(fields.iter().filter(says_something).count());
        let others = fields.iter().filter(|field| {
            !names.contains(&field.name)
                && is_worth_sending(field)
                && short_example(field).is_some()
        });
        let others: Vec<&str> = others.take(missing).map(|field| field.name).collect();
        names.extend(others);
        fields
            .iter()
            .filter(|field| names.contains(&field.name))
            .collect()
    }

    /// The fields that tell most of a record nobody creates through the API.
    fn telling_fields(
        resource: &ReferenceResource,
        fields: &'a [ReferenceField],
    ) -> Vec<&'a ReferenceField> {
        let readable = fields
            .iter()
            .filter(|field| !field.read.is_empty() && !is_of_every_record(field.name));
        let first = |is_wanted: &dyn Fn(&ReferenceField) -> bool, most: usize| {
            let wanted = readable.clone().filter(|field| is_wanted(field));
            wanted.take(most).collect::<Vec<_>>()
        };
        let has_an_example = |field: &ReferenceField| match field.source {
            FieldSource::Column(column) => {
                short_example(field).is_some() || !column.values_it_takes().is_empty()
            }
            _ => false,
        };
        let picked = first(&|field| is_picked(resource, field), usize::MAX);
        if !picked.is_empty() {
            return picked;
        }
        let with_examples = first(&has_an_example, FIELDS_SHOWN);
        if !with_examples.is_empty() {
            return with_examples;
        }
        first(&is_one_line, FIELDS_SHOWN)
    }

    /// The ID of record number `index` of the examples, which are about number 0.
    pub(super) fn id(&self, index: usize) -> String {
        example_id(&self.resource.path, index)
    }

    /// The table of the records `field` holds the IDs of.
    fn related_table(&self, field: &str) -> Option<&'static str> {
        let ResourceTable::Records(table) = self.resource.table else {
            return None;
        };
        let mut relations = table.relations().iter();
        let relation = relations.find(|relation| relation.join_column == Some(field))?;
        Some(relation.target_table)
    }

    /// The ID number `index` of the records `field` holds the ID of, as their own page shows it.
    fn related_id(&self, field: &str, index: usize) -> String {
        let named = self
            .related_table(field)
            .unwrap_or_else(|| field.strip_suffix("Id").unwrap_or(field));
        example_id(&pascal_case_to_dashes(named), index)
    }

    /// How many fields a create sends before `field` that name a record of the same table: a
    /// link leads from one record to another, not to itself.
    fn named_before(&self, field: &ReferenceField) -> usize {
        let related = self.related_table(field.name);
        let place = self.created.iter().position(|one| one.name == field.name);
        let before = self.created.iter().take(place.unwrap_or_default());
        before
            .filter(|one| related.is_some() && self.related_table(one.name) == related)
            .count()
    }

    /// The value of `field`, in no envelope.
    fn value(&self, field: &ReferenceField) -> Value {
        if let Some(value) = picked_value(self.resource, field) {
            return match (field.kind, value) {
                // A record of another kind than the field's name says is given as its page.
                ("Object ID", Value::String(page)) => example_id(page, 0).into(),
                _ => value.clone(),
            };
        }
        if field.kind == "Object ID" {
            return self.related_id(field.name, self.named_before(field)).into();
        }
        let FieldSource::Column(column) = field.source else {
            return made_up_value(self.resource, field);
        };
        if let Some(example) = schemas_example(column) {
            return example.into();
        }
        let default = column
            .documented_default
            .and_then(|json| serde_json::from_str::<Value>(json).ok())
            .filter(|default| default.is_boolean() || default.is_number());
        default.unwrap_or_else(|| made_up_value(self.resource, field))
    }

    /// `field` as a request sends it.
    fn sent(&self, field: &ReferenceField) -> Sample {
        let envelope = match (field.source, self.resource.table) {
            (FieldSource::Relation(relation), _) => {
                let id = example_id(&pascal_case_to_dashes(relation.target_table), 0);
                return Sample::List(vec![Sample::object([("_id", text(id))])]);
            }
            (FieldSource::Column(column), ResourceTable::Records(table)) => {
                answer_envelope(table.table_name, column).map(|envelope| envelope.type_name)
            }
            _ => None,
        };
        let value = self.value(field);
        match envelope.filter(|name| SENT_IN_ENVELOPES.contains(name)) {
            Some(name) => in_envelope(name, value),
            None => value.into(),
        }
    }

    /// `field` as an answer holds it.
    fn answered(&self, field: &ReferenceField) -> Sample {
        let value = self.value(field);
        match (field.source, self.resource.table) {
            (FieldSource::Column(column), ResourceTable::Records(table)) => {
                match answer_envelope(table.table_name, column) {
                    Some(envelope) if envelope.type_name == "Buffer" => {
                        in_envelope("Buffer", numbered_bytes(&value))
                    }
                    Some(envelope) => in_envelope(envelope.type_name, value),
                    None => value.into(),
                }
            }
            _ => match field.kind {
                "Object ID" => in_envelope("ObjectID", value),
                "Date" | "DateTime64" => in_envelope("DateTime", value),
                // A number too long for JavaScript is sent as text, and answered as a number.
                kind if is_a_number(kind) => {
                    let number = value.as_str().and_then(|digits| digits.parse::<u64>().ok());
                    number.map_or(value, Value::from).into()
                }
                _ => value.into(),
            },
        }
    }

    /// The `data` of a create.
    pub(super) fn create(&self) -> Sample {
        let sent = self.created.iter();
        let sent = sent.map(|field| (field.name.to_string(), self.sent(field)));
        Sample::Object(sent.collect())
    }

    /// The `data` of an update: what `example_values.json` gives the fields that only an update can
    /// change, else up to three fields of the create, else the first field an update can change.
    pub(super) fn update(&self) -> Sample {
        let can_change =
            |field: &&ReferenceField| !field.update.is_empty() && !is_of_every_record(field.name);
        let fields = || self.fields.iter().filter(can_change);
        let changes_alone =
            |field: &&ReferenceField| field.create.is_empty() && is_picked(self.resource, field);
        let mut tables = CHANGED_BY_ALL.iter();
        let by_all = tables.find(|(table, _)| *table == self.resource.table_name);
        let mut changed: Vec<&ReferenceField> = match by_all {
            Some((_, name)) => fields().filter(|field| field.name == *name).collect(),
            None => fields().filter(changes_alone).collect(),
        };
        if changed.is_empty() {
            changed.clone_from(&self.created);
            changed.retain(|field| {
                !field.update.is_empty() && field.kind != "Object ID" && !is_a_relation(field)
            });
            changed.truncate(FIELDS_SHOWN);
        }
        if changed.is_empty() {
            let found = fields()
                .find(|field| short_example(field).is_some())
                .or_else(|| fields().find(|field| field.kind == "Boolean"))
                .or_else(|| fields().find(|field| is_one_line(field)))
                .or_else(|| fields().next());
            changed.extend(found);
        }
        let sent = changed.into_iter();
        Sample::Object(
            sent.map(|field| (field.name.to_string(), self.sent(field)))
                .collect(),
        )
    }

    /// The `select` of a read.
    pub(super) fn select(&self) -> Sample {
        let names: Vec<&str> = self.shown.iter().map(|field| field.name).collect();
        Sample::select(&names)
    }

    /// The field that names whose records are read, on a table that answers nothing without it.
    fn read_by(&self) -> Option<&'static str> {
        let mut tables = READ_BY.iter();
        let (_, field) = tables.find(|(table, _)| *table == self.resource.table_name)?;
        Some(*field)
    }

    /// The `query` of a grouped count: every record, on a table that answers for them all.
    pub(super) fn grouped_query(&self) -> Sample {
        match self.read_by() {
            Some(_) => self.query(),
            None => Sample::Object(Vec::new()),
        }
    }

    /// The `query` of a read: records of one name, of one other record, or since a day.
    pub(super) fn query(&self) -> Sample {
        let since_the_new_year = since("2026-01-01T00:00:00.000Z");
        let is_a_name = |field: &&&ReferenceField| {
            matches!(field.kind, "Text" | "Long Text")
                && matches!(self.answered(field), Sample::Plain(Value::String(_)))
        };
        let shown = || self.shown.iter();
        let (field, value) = match self.resource.table {
            ResourceTable::Telemetry(_) => match self.time {
                Some(time) => (time, since_the_new_year),
                None => return Sample::Object(Vec::new()),
            },
            ResourceTable::Records(_) => {
                let read_by = self.read_by();
                let named = shown()
                    .find(|field| Some(field.name) == read_by)
                    .or_else(|| shown().find(is_a_name))
                    .or_else(|| shown().find(|field| field.kind == "Object ID"));
                match (named, self.time) {
                    (Some(field), _) => (*field, Sample::Plain(self.value(field))),
                    (None, Some(time)) => (time, since_the_new_year),
                    (None, None) => return Sample::Object(Vec::new()),
                }
            }
        };
        Sample::object([(field.name, value)])
    }

    /// The `sort` of a list, if its records tell when they are from.
    pub(super) fn sort(&self) -> Option<Sample> {
        let time = self.time?;
        Some(Sample::object([(time.name, text("DESC"))]))
    }

    /// The example record number `index`, as a read answers it.
    pub(super) fn record(&self, index: usize) -> Sample {
        let id = self.id(index);
        let id = match self.resource.table {
            ResourceTable::Records(_) => text(id),
            ResourceTable::Telemetry(_) => in_envelope("ObjectID", id.into()),
        };
        let shown = self.shown.iter();
        let shown = shown.map(|field| (field.name.to_string(), self.answered(field)));
        let fields = std::iter::once(("_id".to_string(), id)).chain(shown);
        Sample::Object(fields.collect())
    }

    /// The columns a count can be grouped by, in the model's order.
    pub(super) fn count_by_group_columns(&self) -> Vec<&'a ReferenceField> {
        let can_be_grouped_by = |field: &&ReferenceField| match field.source {
            FieldSource::Column(column) => {
                !field.read.is_empty() && is_count_by_group_column(column)
            }
            _ => false,
        };
        self.fields.iter().filter(can_be_grouped_by).collect()
    }

    /// The column the example of a grouped count is by, with two of its values: a state, a
    /// status or a severity before any other record, a record before a switch.
    pub(super) fn grouped_by(&self) -> Option<(&'static str, [Sample; 2])> {
        let score = |field: &ReferenceField| {
            let is_a_state = ["StatusId", "StateId", "SeverityId"]
                .iter()
                .any(|suffix| field.name.ends_with(suffix));
            match field.kind {
                _ if is_of_every_record(field.name) => 0,
                "Object ID" if is_a_state => 3,
                "Object ID" | "Monitor Type" => 2,
                "Boolean" => 1,
                _ => 0,
            }
        };
        let columns = self.count_by_group_columns();
        let best = columns.iter().map(|field| score(field)).max()?;
        let field = columns.into_iter().find(|field| score(field) == best)?;
        let values = match field.kind {
            "Object ID" => [0, 1].map(|index| text(self.related_id(field.name, index))),
            "Boolean" => [false, true].map(|value| Sample::Plain(value.into())),
            _ => match field.source {
                FieldSource::Column(column) => match column.values_it_takes() {
                    [first, second, ..] => [text(*first), text(*second)],
                    _ => ["Example A", "Example B"].map(text),
                },
                _ => return None,
            },
        };
        Some((field.name, values))
    }

    /// What an aggregate counts, and the column that says when each row is from.
    pub(super) fn aggregated(&self) -> Option<(&'static str, &'static str)> {
        let time = self.time?.name;
        let number = self
            .shown
            .iter()
            .find(|field| is_a_number(field.kind) && !field.name.ends_with("Nano"));
        Some((number.map_or(time, |field| field.name), time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_reference::ReferenceCatalog;

    #[test]
    fn every_example_value_is_of_a_field_the_reference_shows() {
        let catalog = ReferenceCatalog::from_schema_ir(false);
        assert!(!VALUES.is_empty(), "example_values.json cannot be read");
        for (table, values) in VALUES.iter() {
            let resource = catalog.resource_of(table);
            assert!(resource.is_some(), "{table} is no resource");
            let fields = resource.map(ReferenceResource::fields).unwrap_or_default();
            for name in values.keys() {
                let field = fields.iter().find(|field| field.name == name);
                assert!(field.is_some(), "{table} has no field {name}");
            }
        }
    }

    #[test]
    fn a_record_has_the_same_id_in_every_example() {
        assert_eq!(
            [0, 1, 2].map(|index| example_id("monitor", index)),
            [
                "5ad84209-aec7-46db-9963-98154574fac8",
                "ee1fa9cf-0d47-4850-8327-352fa24c46fc",
                "f19a0ff1-9c76-4101-a609-7392ace76db5",
            ]
        );
    }
}
