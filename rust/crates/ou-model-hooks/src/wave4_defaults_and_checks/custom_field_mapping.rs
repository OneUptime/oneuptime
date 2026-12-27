//! Custom fields of incidents, alerts and scheduled maintenance events that copy a field of their
//! record's monitors (`#16634`).
//!
//! A field is checked to copy one of its own type when it is saved. What a record copies is worked
//! out by [`CopyingFields`] alone: a record written by itself has it in that write, and all others
//! are filled in after the write that changes what they copy - of a field, of a monitor, or of
//! several records at once. Copying never clears a value. It is no change that anybody made:
//! "updatedAt" stays, and no workflow, page or audit log hears of it.

use super::custom_field_value_validator::{
    format_custom_field_value_validation_errors, validate_custom_field_values,
    CustomFieldDefinition,
};
use super::extract_str;
use crate::custom_fields::{dropdown_options, CustomFieldKind, Renamed, KINDS};
use crate::resource_rules::{database, table};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::custom_field_files::{files_let_go, is_custom_field_value_empty, read_file_id};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, resolve_reference_ids, CarryForward, CreateBy, DbError, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::slice;
use uuid::Uuid;

/// `CustomFieldMappingSourceResource.Monitor`, which is the table's name too.
const MONITOR_SOURCE_RESOURCE: &str = "Monitor";

/// The columns that say what a field copies, and whether it can.
const MAPPING_COLUMNS: [&str; 4] = [
    "mapFromResourceType",
    "mapFromCustomFieldName",
    "customFieldType",
    "dropdownOptions",
];

/// How many records are filled in with one statement.
const FAN_OUT_PAGE_SIZE: i64 = 500;

/// How many records one change fills in at most, the newest of them: whoever saves it waits.
const MAX_RECORDS_RESTAMPED: usize = LIMIT_PER_PROJECT as usize;

/// How often records that somebody saves at the same moment are read and filled in again.
const MAX_ROUNDS: usize = 10;

#[derive(Debug, Clone, Copy)]
enum MonitorRelation {
    SingleFk {
        fk_column: &'static str,
    },
    ManyToMany {
        join_table: &'static str,
        target_col: &'static str,
        source_col: &'static str,
    },
}

impl MonitorRelation {
    /// The monitors of a "record", as an array.
    fn monitors(self) -> String {
        match self {
            Self::SingleFk { fk_column } => format!(r#"array_remove(ARRAY["{fk_column}"], NULL)"#),
            Self::ManyToMany {
                join_table,
                target_col,
                source_col,
            } => format!(
                r#"ARRAY(SELECT "{source_col}" FROM "{join_table}"
                         WHERE "{target_col}" = "record"."_id" ORDER BY 1)"#
            ),
        }
    }

    /// Whether a "record" has one of the monitors `$2`.
    fn has_one(self) -> String {
        match self {
            Self::SingleFk { fk_column } => format!(r#""{fk_column}" = ANY($2)"#),
            Self::ManyToMany {
                join_table,
                target_col,
                source_col,
            } => format!(
                r#""_id" IN (SELECT "{target_col}" FROM "{join_table}"
                             WHERE "{source_col}" = ANY($2))"#
            ),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MappingTargetSpec {
    pub(super) definition_table: &'static str,
    pub(super) target_name: &'static str,
    pub(super) target_table: &'static str,
    relation: MonitorRelation,
}

pub(super) const MAPPING_TARGETS: &[MappingTargetSpec] = &[
    MappingTargetSpec {
        definition_table: "AlertCustomField",
        target_name: "Alert",
        target_table: "Alert",
        relation: MonitorRelation::SingleFk {
            fk_column: "monitorId",
        },
    },
    MappingTargetSpec {
        definition_table: "IncidentCustomField",
        target_name: "Incident",
        target_table: "Incident",
        relation: MonitorRelation::ManyToMany {
            join_table: "IncidentMonitor",
            target_col: "incidentId",
            source_col: "monitorId",
        },
    },
    MappingTargetSpec {
        definition_table: "ScheduledMaintenanceCustomField",
        target_name: "Scheduled Maintenance",
        target_table: "ScheduledMaintenance",
        relation: MonitorRelation::ManyToMany {
            join_table: "ScheduledMaintenanceMonitor",
            target_col: "scheduledMaintenanceId",
            source_col: "monitorId",
        },
    },
];

/// The fields that copy a monitor's field name it by its name: they go on copying it once it is
/// renamed.
pub(crate) async fn rename_copied_monitor_field(
    connection: &mut PgConnection,
    renamed: Renamed<'_>,
) -> Result<(), sqlx::Error> {
    for target in MAPPING_TARGETS {
        let update = format!(
            r#"UPDATE "{}" SET "mapFromCustomFieldName" = $3
               WHERE "projectId" = $1 AND "mapFromCustomFieldName" = $2
                 AND "mapFromResourceType" = $4"#,
            target.definition_table
        );
        sqlx::query(AssertSqlSafe(update))
            .bind(renamed.project_id)
            .bind(renamed.from)
            .bind(renamed.to)
            .bind(MONITOR_SOURCE_RESOURCE)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// A dropdown field that copies its value from a monitor's field.
#[derive(Debug)]
pub(crate) struct CopyingField {
    pub(crate) kind: &'static CustomFieldKind,
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) dropdown_options: Option<String>,
}

/// The dropdown fields of the project that copy the monitors' field `name`. Nobody else changes
/// them before the transaction of `connection` ends.
pub(crate) async fn fields_that_copy(
    connection: &mut PgConnection,
    project_id: Uuid,
    name: &str,
) -> Result<Vec<CopyingField>, sqlx::Error> {
    let mut copying = Vec::new();
    for kind in KINDS
        .iter()
        .filter(|kind| mapping_target_for(kind.fields).is_some())
    {
        let select = format!(
            r#"SELECT "_id", "name", "dropdownOptions" FROM "{}"
               WHERE "projectId" = $1 AND "mapFromCustomFieldName" = $2
                 AND "mapFromResourceType" = $3 AND "name" <> '' AND "deletedAt" IS NULL
                 AND "customFieldType" IN ('Dropdown', 'MultiSelectDropdown')
               FOR NO KEY UPDATE"#,
            kind.fields
        );
        let fields: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(AssertSqlSafe(select))
            .bind(project_id)
            .bind(name)
            .bind(MONITOR_SOURCE_RESOURCE)
            .fetch_all(&mut *connection)
            .await?;
        copying.extend(
            fields
                .into_iter()
                .map(|(id, name, dropdown_options)| CopyingField {
                    kind,
                    id,
                    name,
                    dropdown_options,
                }),
        );
    }
    Ok(copying)
}

fn mapping_target_for(definition_table: &str) -> Option<MappingTargetSpec> {
    MAPPING_TARGETS
        .iter()
        .copied()
        .find(|t| t.definition_table == definition_table)
}

fn is_cleared_mapping_value(value: Option<&Value>) -> bool {
    let Some(val) = value else {
        return false;
    };
    match val {
        Value::String(s) => s.trim().is_empty(),
        _ => true,
    }
}

/// Normalizes `mapFromResourceType` and `mapFromCustomFieldName` in place
/// (`normalizeCustomFieldMappingPayload`).
fn normalize_custom_field_mapping_payload(data: &mut PgRow) {
    let resource_cleared = is_cleared_mapping_value(data.get("mapFromResourceType"));
    let field_cleared = is_cleared_mapping_value(data.get("mapFromCustomFieldName"));

    if resource_cleared || field_cleared {
        data.insert("mapFromResourceType".to_string(), Value::Null);
        data.insert("mapFromCustomFieldName".to_string(), Value::Null);
        return;
    }

    if let Some(trimmed) = data
        .get("mapFromResourceType")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
    {
        data.insert("mapFromResourceType".to_string(), Value::String(trimmed));
    }

    if let Some(trimmed) = data
        .get("mapFromCustomFieldName")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
    {
        data.insert("mapFromCustomFieldName".to_string(), Value::String(trimmed));
    }
}

/// Checks compatibility between a target custom field and its source custom field
/// (`getCustomFieldMappingCompatibilityError`).
fn check_mapping_compatibility(
    target_field_type: Option<&str>,
    source_field_type: Option<&str>,
    target_dropdown_options: Option<&str>,
    source_dropdown_options: Option<&str>,
    source_field_name: &str,
) -> Result<(), DbError> {
    let Some(target_type) = target_field_type.filter(|s| !s.is_empty()) else {
        return Err(DbError::BadData(
            "Please choose a field type before mapping this field's value from another resource."
                .to_string(),
        ));
    };

    let Some(source_type) = source_field_type.filter(|s| !s.is_empty()) else {
        return Err(DbError::BadData(format!(
            "The source field \"{source_field_name}\" does not have a field type set. Set its field type before mapping from it."
        )));
    };

    if target_type != source_type {
        return Err(DbError::BadData(format!(
            "This field is a {target_type} field, but \"{source_field_name}\" is a {source_type} field. Map from a field of the same type."
        )));
    }

    if target_type != "Dropdown" && target_type != "MultiSelectDropdown" {
        return Ok(());
    }

    let target_options: HashSet<String> = dropdown_options::values(target_dropdown_options)
        .into_iter()
        .collect();
    let missing: Vec<String> = dropdown_options::values(source_dropdown_options)
        .into_iter()
        .filter(|opt| !target_options.contains(opt))
        .collect();

    if missing.is_empty() {
        return Ok(());
    }

    let listed = missing
        .iter()
        .map(|opt| format!("\"{opt}\""))
        .collect::<Vec<_>>()
        .join(", ");
    Err(DbError::BadData(format!(
        "\"{source_field_name}\" can hold {listed}, which this field does not offer. Add those options here, or map from a different field."
    )))
}

struct MappingDefinitionState {
    project_id: Option<String>,
    custom_field_type: Option<String>,
    dropdown_options: Option<String>,
    map_from_resource_type: Option<String>,
    map_from_custom_field_name: Option<String>,
}

async fn validate_mapping_state(
    ctx: HookContext<'_>,
    target: MappingTargetSpec,
    state: &MappingDefinitionState,
) -> Result<(), DbError> {
    let resource = state
        .map_from_resource_type
        .as_deref()
        .filter(|s| !s.is_empty());
    let source_field_name = state
        .map_from_custom_field_name
        .as_deref()
        .filter(|s| !s.is_empty());

    if resource.is_none() && source_field_name.is_none() {
        return Ok(());
    }

    let (Some(resource), Some(source_field_name)) = (resource, source_field_name) else {
        return Err(DbError::BadData(
            "Choose both the resource to copy this field's value from and the field to copy, or leave both empty to enter values by hand."
                .to_string(),
        ));
    };

    if resource != MONITOR_SOURCE_RESOURCE {
        return Err(DbError::BadData(format!(
            "{} custom fields cannot take their value from \"{resource}\".",
            target.target_name
        )));
    }

    let Some(project_id) = state.project_id.as_deref().filter(|s| !s.is_empty()) else {
        return Err(DbError::BadData(
            "ProjectId is required to map a custom field's value from another resource."
                .to_string(),
        ));
    };

    let Some(source_def_table) = find_table("MonitorCustomField") else {
        return Ok(());
    };

    let query = Map::from_iter([
        (
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        ),
        (
            "name".to_string(),
            Value::String(source_field_name.to_string()),
        ),
    ]);
    let select = Map::from_iter([
        ("name".to_string(), Value::Bool(true)),
        ("customFieldType".to_string(), Value::Bool(true)),
        ("dropdownOptions".to_string(), Value::Bool(true)),
    ]);

    let found = ctx
        .service
        .find_by(
            source_def_table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;

    let Some(source_def) = found.rows.first() else {
        return Err(DbError::BadData(format!(
            "Monitor does not have a custom field called \"{source_field_name}\". Create it first, or choose a different field."
        )));
    };

    let source_type = extract_str(source_def.get("customFieldType"));
    let source_dropdown = extract_str(source_def.get("dropdownOptions"));
    check_mapping_compatibility(
        state.custom_field_type.as_deref(),
        source_type.as_deref(),
        state.dropdown_options.as_deref(),
        source_dropdown.as_deref(),
        source_field_name,
    )
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    extract_str(val).filter(|s| !s.trim().is_empty())
}

/// Whether an update of a field changes what it copies, or whether it can.
fn touches_mapping(data: &PgRow) -> bool {
    let mut columns = MAPPING_COLUMNS.iter();
    columns.any(|column| data.contains_key(*column))
}

/// Validates custom field mapping configuration on create (`validateCustomFieldMappingOnCreate`).
async fn validate_custom_field_mapping_on_create(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
) -> Result<(), DbError> {
    normalize_custom_field_mapping_payload(&mut create_by.data);

    let Some(target) = mapping_target_for(ctx.table.table_name) else {
        if non_empty_str(create_by.data.get("mapFromResourceType")).is_some() {
            return Err(DbError::BadData(
                "Custom fields on this resource cannot take their value from another resource."
                    .to_string(),
            ));
        }
        return Ok(());
    };

    let state = MappingDefinitionState {
        project_id: create_by
            .props
            .normalized_tenant_id()
            .or_else(|| create_by.data.get("projectId").and_then(relation_id::read)),
        custom_field_type: non_empty_str(create_by.data.get("customFieldType")),
        dropdown_options: extract_str(create_by.data.get("dropdownOptions")),
        map_from_resource_type: non_empty_str(create_by.data.get("mapFromResourceType")),
        map_from_custom_field_name: non_empty_str(create_by.data.get("mapFromCustomFieldName")),
    };

    validate_mapping_state(ctx, target, &state).await
}

/// Validates custom field mapping configuration on update (`validateCustomFieldMappingOnUpdate`).
async fn validate_custom_field_mapping_on_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    normalize_custom_field_mapping_payload(&mut update_by.data);

    if !touches_mapping(&update_by.data) {
        return Ok(());
    }

    let Some(target) = mapping_target_for(ctx.table.table_name) else {
        if non_empty_str(update_by.data.get("mapFromResourceType")).is_some() {
            return Err(DbError::BadData(
                "Custom fields on this resource cannot take their value from another resource."
                    .to_string(),
            ));
        }
        return Ok(());
    };

    let select = Map::from_iter([
        ("projectId".to_string(), Value::Bool(true)),
        ("customFieldType".to_string(), Value::Bool(true)),
        ("dropdownOptions".to_string(), Value::Bool(true)),
        ("mapFromResourceType".to_string(), Value::Bool(true)),
        ("mapFromCustomFieldName".to_string(), Value::Bool(true)),
    ]);

    let existing_rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;

    for row in &existing_rows {
        let pick_str = |key: &str| -> Option<String> {
            if update_by.data.contains_key(key) {
                non_empty_str(update_by.data.get(key))
            } else {
                non_empty_str(row.get(key))
            }
        };
        let pick_raw = |key: &str| -> Option<String> {
            if update_by.data.contains_key(key) {
                extract_str(update_by.data.get(key))
            } else {
                extract_str(row.get(key))
            }
        };

        let merged = MappingDefinitionState {
            project_id: row.get("projectId").and_then(relation_id::read),
            custom_field_type: pick_str("customFieldType"),
            dropdown_options: pick_raw("dropdownOptions"),
            map_from_resource_type: pick_str("mapFromResourceType"),
            map_from_custom_field_name: pick_str("mapFromCustomFieldName"),
        };

        validate_mapping_state(ctx, target, &merged).await?;
    }

    Ok(())
}

// ============================================================================
// What a record copies (CustomFieldValueMapping.ts, CustomFieldMappingService.ts)
// ============================================================================

fn entry_key(value: &Value) -> String {
    if let Some(file_id) = read_file_id(value) {
        return file_id.to_string();
    }
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(super) fn canonicalize_value(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let mut keys: Vec<String> = items.iter().map(entry_key).collect();
            keys.sort();
            serde_json::to_string(&keys).unwrap_or_default()
        }
        Value::Object(_) => serde_json::to_string(&entry_key(value)).unwrap_or_default(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// The entries of a list, or the value itself.
fn entries_of(value: &Value) -> &[Value] {
    match value {
        Value::Array(entries) => entries,
        one => slice::from_ref(one),
    }
}

/// Each file of `values` once, by their names.
fn union_of_files(values: &[&Value]) -> Value {
    let mut seen = HashSet::new();
    let mut files: Vec<(&str, Uuid, &Value)> = values
        .iter()
        .flat_map(|value| entries_of(value))
        .filter_map(|file| {
            let name = file.get("name").and_then(Value::as_str);
            Some((name.unwrap_or_default(), read_file_id(file)?, file))
        })
        .filter(|(_, id, _)| seen.insert(*id))
        .collect();
    files.sort_by_key(|(name, id, _)| (*name, *id));
    Value::Array(files.into_iter().map(|(_, _, file)| file.clone()).collect())
}

/// What a field of `target_field_type` copies of `held`, the values that a record's monitors hold:
/// the one they agree on, or all of them where the field holds several. Nothing where they differ
/// otherwise, as where none holds a value (`resolveMappedCustomFieldValue`).
fn resolve_mapped_custom_field_value(
    held: &[&Value],
    target_field_type: Option<&str>,
) -> Option<Value> {
    let present: Vec<&Value> = held
        .iter()
        .copied()
        .filter(|value| !is_custom_field_value_empty(value))
        .collect();
    let first = present.first()?;
    let different: BTreeSet<String> = present
        .iter()
        .map(|value| canonicalize_value(value))
        .collect();
    if different.len() == 1 {
        return Some((*first).clone());
    }
    match target_field_type {
        Some("MultipleFiles") => Some(union_of_files(&present)),
        Some("MultiSelectDropdown") => {
            let options: BTreeSet<String> = present
                .iter()
                .flat_map(|value| entries_of(value))
                .map(|option| {
                    let text = option.as_str().map(str::to_string);
                    text.unwrap_or_else(|| option.to_string())
                })
                .collect();
            Some(options.into_iter().collect())
        }
        _ => None,
    }
}

/// `held`, the custom fields of a record, with those that it `copied`; nothing when it holds all
/// of them already.
fn with_copied(held: Option<&Value>, copied: Map<String, Value>) -> Option<Map<String, Value>> {
    let held = held.and_then(Value::as_object);
    let is_held = |name: &str, value: &Value| {
        held.and_then(|held| held.get(name))
            .is_some_and(|held| canonicalize_value(held) == canonicalize_value(value))
    };
    let changed: Vec<(String, Value)> = copied
        .into_iter()
        .filter(|(name, value)| !is_held(name, value))
        .collect();
    if changed.is_empty() {
        return None;
    }
    let mut fields = held.cloned().unwrap_or_default();
    fields.extend(changed);
    Some(fields)
}

/// A field that copies a field of its record's monitors.
#[derive(Debug)]
struct ConfiguredMapping {
    target_field_name: String,
    source_field_name: String,
    target_field_type: Option<String>,
}

/// Which records of a project are filled in.
enum Which {
    All,
    OfMonitor(Uuid),
    These(Vec<Uuid>),
}

/// A record: its id, when it was made, its custom fields and its monitors.
type Record = (Uuid, DateTime<Utc>, Option<Value>, Vec<Uuid>);

/// The custom fields of monitors, by their ids.
type FieldsOfMonitors = HashMap<Uuid, Map<String, Value>>;

/// The fields of a project's incidents, alerts or maintenance events that copy their monitors'.
struct CopyingFields<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    project_id: Uuid,
    target: MappingTargetSpec,
    mappings: Vec<ConfiguredMapping>,
    /// What a record stores of the values it copies, by those: a file of them is looked up once.
    stored: HashMap<String, Map<String, Value>>,
}

impl<'a> CopyingFields<'a> {
    /// Those of `target` in the project, if it has any.
    async fn of(
        service: &'a PgService,
        project_id: Uuid,
        target: MappingTargetSpec,
    ) -> Result<Option<Self>, DbError> {
        let Some(pool) = service.primary_pool() else {
            return Ok(None);
        };
        let select = format!(
            r#"SELECT "name", "mapFromCustomFieldName", "customFieldType" FROM "{}"
               WHERE "projectId" = $1 AND "mapFromResourceType" = $2 AND "deletedAt" IS NULL
                 AND "name" <> '' AND "mapFromCustomFieldName" <> ''"#,
            target.definition_table
        );
        let found: Vec<(String, String, Option<String>)> = sqlx::query_as(AssertSqlSafe(select))
            .bind(project_id)
            .bind(MONITOR_SOURCE_RESOURCE)
            .fetch_all(pool)
            .await
            .map_err(|error| database(&error))?;
        if found.is_empty() {
            return Ok(None);
        }
        let mapping =
            |(target_field_name, source_field_name, target_field_type)| ConfiguredMapping {
                target_field_name,
                source_field_name,
                target_field_type,
            };
        Ok(Some(Self {
            service,
            pool,
            project_id,
            target,
            mappings: found.into_iter().map(mapping).collect(),
            stored: HashMap::new(),
        }))
    }

    /// The custom fields of those of `monitors` that are the project's.
    async fn fields_of(&self, monitors: &[Uuid]) -> Result<FieldsOfMonitors, DbError> {
        if monitors.is_empty() {
            return Ok(FieldsOfMonitors::new());
        }
        let found: Vec<(Uuid, Json<Map<String, Value>>)> = sqlx::query_as(
            r#"SELECT "_id", "customFields" FROM "Monitor"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND jsonb_typeof("customFields") = 'object'"#,
        )
        .bind(monitors)
        .bind(self.project_id)
        .fetch_all(self.pool)
        .await
        .map_err(|error| database(&error))?;
        let fields = found.into_iter().map(|(id, Json(fields))| (id, fields));
        Ok(fields.collect())
    }

    /// What a record with `monitors` copies of their `fields`, as it stores it. A file that the
    /// record does not take is left out: it keeps nobody from writing the record.
    async fn copied(
        &mut self,
        monitors: &[Uuid],
        fields: &FieldsOfMonitors,
    ) -> Result<Map<String, Value>, DbError> {
        let mut copied = Map::new();
        for mapping in &self.mappings {
            let held: Vec<&Value> = monitors
                .iter()
                .filter_map(|monitor| fields.get(monitor)?.get(&mapping.source_field_name))
                .collect();
            let field_type = mapping.target_field_type.as_deref();
            if let Some(value) = resolve_mapped_custom_field_value(&held, field_type) {
                copied.insert(mapping.target_field_name.clone(), value);
            }
        }
        let values = serde_json::to_string(&copied).unwrap_or_default();
        if let Some(stored) = self.stored.get(&values) {
            return Ok(stored.clone());
        }
        let records = table(self.target.target_table)?;
        let stored = self
            .service
            .copied_custom_fields(records, self.project_id, copied)
            .await?;
        self.stored.insert(values, stored.clone());
        Ok(stored)
    }

    /// The next records that `which` names after the one at `after`, the newest first.
    async fn read(
        &self,
        which: &Which,
        after: Option<(DateTime<Utc>, Uuid)>,
    ) -> Result<Vec<Record>, DbError> {
        let relation = self.target.relation;
        let (is_named, ids): (String, &[Uuid]) = match which {
            Which::All => ("$2::uuid[] IS NOT NULL".to_string(), &[]),
            Which::OfMonitor(monitor) => (relation.has_one(), slice::from_ref(monitor)),
            Which::These(ids) => (r#""_id" = ANY($2)"#.to_string(), ids),
        };
        let select = format!(
            r#"SELECT "_id", "createdAt", "customFields", {} FROM "{}" AS "record"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND {is_named}
                 AND ("createdAt", "_id") < (COALESCE($3, 'infinity'::timestamptz), $4)
               ORDER BY "createdAt" DESC, "_id" DESC LIMIT $5"#,
            relation.monitors(),
            self.target.target_table
        );
        let (made_at, id) = after.unzip();
        sqlx::query_as(AssertSqlSafe(select))
            .bind(self.project_id)
            .bind(ids)
            .bind(made_at)
            .bind(id)
            .bind(FAN_OUT_PAGE_SIZE)
            .fetch_all(self.pool)
            .await
            .map_err(|error| database(&error))
    }

    /// Fills in `records` and returns those that somebody saved since they were read: they keep
    /// what was saved.
    async fn fill_in_page(&mut self, records: Vec<Record>) -> Result<Vec<Uuid>, DbError> {
        // Read after the records: whatever a monitor is given later has them filled in once more.
        let monitors: BTreeSet<Uuid> = records
            .iter()
            .flat_map(|(_, _, _, monitors)| monitors)
            .copied()
            .collect();
        let fields = self.fields_of(&Vec::from_iter(monitors)).await?;
        let (mut ids, mut before, mut after) = (Vec::new(), Vec::new(), Vec::new());
        for (id, _, held, monitors) in records {
            let copied = self.copied(&monitors, &fields).await?;
            if let Some(filled_in) = with_copied(held.as_ref(), copied) {
                ids.push(id);
                before.push(held);
                after.push(Value::Object(filled_in));
            }
        }
        if ids.is_empty() {
            return Ok(ids);
        }
        // Held in the order of their ids, so that two that fill in the same records at once wait
        // for each other in turn.
        let update = format!(
            r#"WITH "held" AS (
                 SELECT "record"."_id", "filled"."after"
                 FROM UNNEST($1::uuid[], $2::jsonb[], $3::jsonb[])
                        AS "filled"("id", "before", "after")
                 JOIN "{0}" AS "record" ON "record"."_id" = "filled"."id"
                 WHERE "record"."deletedAt" IS NULL
                   AND "record"."customFields" IS NOT DISTINCT FROM "filled"."before"
                 ORDER BY "record"."_id"
                 FOR NO KEY UPDATE OF "record")
               UPDATE "{0}" AS "record" SET "customFields" = "held"."after"
               FROM "held" WHERE "record"."_id" = "held"."_id"
               RETURNING "record"."_id""#,
            self.target.target_table
        );
        let written: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(update))
            .bind(&ids)
            .bind(&before)
            .bind(&after)
            .fetch_all(self.pool)
            .await
            .map_err(|error| database(&error))?;
        let written: HashSet<Uuid> = written.into_iter().collect();
        let mut let_go = HashSet::new();
        for ((id, before), after) in ids.iter().zip(&before).zip(&after) {
            if written.contains(id) {
                let_go.extend(files_let_go(before.as_ref(), Some(after)));
            }
        }
        self.service
            .delete_files_let_go(self.project_id, let_go)
            .await;
        ids.retain(|id| !written.contains(id));
        Ok(ids)
    }

    /// Fills in the records that `which` names, the newest first, and returns those that somebody
    /// saved at the same moment.
    async fn fill_in_once(&mut self, which: &Which) -> Result<Vec<Uuid>, DbError> {
        let mut saved_meanwhile = Vec::new();
        let mut read = 0;
        let mut after = None;
        loop {
            let records = self.read(which, after).await?;
            let Some((id, made_at, _, _)) = records.last() else {
                return Ok(saved_meanwhile);
            };
            if read >= MAX_RECORDS_RESTAMPED {
                tracing::warn!(
                    table = self.target.target_table,
                    project_id = %self.project_id,
                    records = read,
                    "The monitors' custom fields were copied to the newest records only: the older ones keep what they hold"
                );
                return Ok(saved_meanwhile);
            }
            after = Some((*made_at, *id));
            read += records.len();
            saved_meanwhile.extend(self.fill_in_page(records).await?);
        }
    }
}

/// Has the records of the project that `which` names copy their monitors' fields once more.
async fn fill_in(
    service: &PgService,
    project_id: Uuid,
    target: MappingTargetSpec,
    mut which: Which,
) -> Result<(), DbError> {
    for _ in 0..MAX_ROUNDS {
        // Read again too: a field may have been renamed since.
        let Some(mut fields) = CopyingFields::of(service, project_id, target).await? else {
            return Ok(());
        };
        let saved_meanwhile = fields.fill_in_once(&which).await?;
        if saved_meanwhile.is_empty() {
            return Ok(());
        }
        which = Which::These(saved_meanwhile);
    }
    tracing::warn!(
        table = target.target_table,
        %project_id,
        "The monitors' custom fields were not copied to records that are saved again and again"
    );
    Ok(())
}

/// Copying is done beside a write that stands without it: what fails is logged.
fn log_failure(target_table: &str, copied: Result<(), DbError>) {
    if let Err(error) = copied {
        tracing::error!(
            table = target_table,
            %error,
            "The monitors' custom fields could not be copied to the records that copy them"
        );
    }
}

/// Fills in the records whose copies a write of the rows `ids` of the hooks' table may have
/// changed: those that have one of these monitors, all that have one of these fields, or these
/// records themselves.
async fn fill_in_after_write(ctx: HookContext<'_>, ids: &[Uuid]) {
    let written = ctx.table.table_name;
    let Some(pool) = ctx.service.primary_pool().filter(|_| !ids.is_empty()) else {
        return;
    };
    let by_project = format!(
        r#"SELECT "projectId", array_agg("_id") FROM "{written}"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL GROUP BY "projectId""#
    );
    let projects: Result<Vec<(Uuid, Vec<Uuid>)>, _> = sqlx::query_as(AssertSqlSafe(by_project))
        .bind(ids)
        .fetch_all(pool)
        .await;
    let projects = match projects {
        Ok(projects) => projects,
        Err(error) => return log_failure(written, Err(database(&error))),
    };
    for (project_id, ids) in projects {
        for &target in MAPPING_TARGETS {
            let reached: Vec<Which> = if written == MONITOR_SOURCE_RESOURCE {
                ids.iter().copied().map(Which::OfMonitor).collect()
            } else if written == target.definition_table {
                vec![Which::All]
            } else if written == target.target_table {
                vec![Which::These(ids.clone())]
            } else {
                Vec::new()
            };
            for which in reached {
                let filled_in = fill_in(ctx.service, project_id, target, which).await;
                log_failure(target.target_table, filled_in);
            }
        }
    }
}

/// The monitors that a write gives its record: none where it takes them all away, and nothing
/// where it does not name them.
fn monitors_written(target: MappingTargetSpec, data: &PgRow) -> Option<Vec<Uuid>> {
    let ids = match target.relation {
        MonitorRelation::SingleFk { fk_column } => {
            Vec::from_iter(relation_id::read(data.get(fk_column)?))
        }
        MonitorRelation::ManyToMany { .. } => resolve_reference_ids(data.get("monitors")?),
    };
    let ids = ids.iter().filter_map(|id| Uuid::parse_str(id.trim()).ok());
    Some(ids.collect())
}

/// Gives `data`, the write of one record of the project, what the record copies of its monitors.
/// Where an update of the record `stored` names no monitors or sends no custom fields, those it
/// has count.
async fn copy_into_write(
    service: &PgService,
    (project_id, target): (Uuid, MappingTargetSpec),
    data: &mut PgRow,
    stored: Option<(Uuid, &PgRow)>,
) -> Result<(), DbError> {
    let Some(mut fields) = CopyingFields::of(service, project_id, target).await? else {
        return Ok(());
    };
    let monitors = match (monitors_written(target, data), stored) {
        (Some(monitors), _) => monitors,
        (None, Some((id, _))) => {
            let records = fields.read(&Which::These(vec![id]), None).await?;
            let monitors = records.into_iter().flat_map(|(_, _, _, monitors)| monitors);
            monitors.collect()
        }
        (None, None) => Vec::new(),
    };
    let of_monitors = fields.fields_of(&monitors).await?;
    let copied = fields.copied(&monitors, &of_monitors).await?;
    let held = data
        .get("customFields")
        .or_else(|| stored.and_then(|(_, record)| record.get("customFields")));
    if let Some(filled_in) = with_copied(held, copied) {
        data.insert("customFields".to_string(), Value::Object(filled_in));
    }
    Ok(())
}

// ============================================================================
// The hooks, and the values sent for an incident's custom fields
// ============================================================================

async fn load_incident_custom_field_definitions(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<CustomFieldDefinition>, DbError> {
    let Some(def_table) = find_table("IncidentCustomField") else {
        return Ok(Vec::new());
    };
    let query = Map::from_iter([(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    )]);
    let select = Map::from_iter([
        ("name".to_string(), Value::Bool(true)),
        ("customFieldType".to_string(), Value::Bool(true)),
        ("dropdownOptions".to_string(), Value::Bool(true)),
    ]);
    let found = ctx
        .service
        .find_by(
            def_table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let mut defs = Vec::new();
    for row in found.rows {
        let Some(name) = extract_str(row.get("name")) else {
            continue;
        };
        defs.push(CustomFieldDefinition {
            name,
            custom_field_type: non_empty_str(row.get("customFieldType")),
            dropdown_options: extract_str(row.get("dropdownOptions")),
        });
    }
    Ok(defs)
}

fn has_non_empty_custom_fields_bag(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty())
}

/// Refuses `sent`, the custom fields that somebody gives an incident, where a field does not take
/// a value that the incident does not hold already.
fn check_sent_values(
    definitions: &[CustomFieldDefinition],
    sent: &Value,
    stored: Option<&Value>,
) -> Result<(), DbError> {
    let errors = validate_custom_field_values(definitions, sent, stored);
    if errors.is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(
        format_custom_field_value_validation_errors(&errors),
    ))
}

/// Refuses a field that copies one it cannot, and has the records copy it once it is saved.
#[derive(Debug, Clone)]
pub(super) struct CustomFieldMappingHooks;

#[async_trait]
impl ModelHooks for CustomFieldMappingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_custom_field_mapping_on_create(ctx, &mut create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let copies = non_empty_str(on_create.create_by.data.get("mapFromResourceType")).is_some();
        let id = created.get("_id").and_then(relation_id::read);
        if let Some(id) = id
            .filter(|_| copies)
            .and_then(|id| Uuid::parse_str(&id).ok())
        {
            fill_in_after_write(ctx, &[id]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_custom_field_mapping_on_update(ctx, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if touches_mapping(&on_update.update_by.data) {
            fill_in_after_write(ctx, updated_ids).await;
        }
        Ok(())
    }
}

/// Gives incidents, alerts and scheduled maintenance events what they copy of their monitors, and
/// checks the values that people and API keys send for an incident's custom fields.
#[derive(Debug, Clone)]
pub(super) struct CustomFieldMappingTargetHooks {
    pub(super) target: MappingTargetSpec,
}

/// What an update of several records hands on: they are filled in once it is written, since it
/// gives all of them the same values and each may have other monitors.
struct FillInOnceWritten;

/// The project a record is created in.
fn project_of_create(create_by: &CreateBy) -> Option<String> {
    let of_record = || create_by.data.get("projectId").and_then(relation_id::read);
    create_by.props.normalized_tenant_id().or_else(of_record)
}

#[async_trait]
impl ModelHooks for CustomFieldMappingTargetHooks {
    /// `IncidentService.validateCustomFieldValuesOnCreate`: the values a caller sends for an
    /// incident's custom fields. Those that its template or a mapping adds are not the caller's to
    /// get wrong, so this comes before both.
    async fn check_create_before_references(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let sent = create_by.data.get("customFields");
        if self.target.target_table != "Incident"
            || create_by.props.is_root
            || !has_non_empty_custom_fields_bag(sent)
        {
            return Ok(());
        }
        let (Some(project_id), Some(sent)) = (project_of_create(create_by), sent) else {
            return Ok(());
        };
        let definitions = load_incident_custom_field_definitions(ctx, &project_id).await?;
        check_sent_values(&definitions, sent, None)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_of_create(&create_by);
        if let Some(project_id) = project_id.and_then(|id| Uuid::parse_str(&id).ok()) {
            let of = (project_id, self.target);
            let copied = copy_into_write(ctx.service, of, &mut create_by.data, None).await;
            log_failure(self.target.target_table, copied);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let sent = update_by.data.get("customFields");
        if sent.is_none() && monitors_written(self.target, &update_by.data).is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let is_checked = self.target.target_table == "Incident"
            && !update_by.props.is_root
            && has_non_empty_custom_fields_bag(sent);

        let select = ["_id", "projectId", "customFields"]
            .map(|column| (column.to_string(), Value::Bool(true)));
        let records = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &Map::from_iter(select))
            .await?;

        if let Some(sent) = update_by.data.get("customFields").filter(|_| is_checked) {
            let mut by_project: HashMap<String, Vec<CustomFieldDefinition>> = HashMap::new();
            for record in &records {
                let Some(project_id) = record.get("projectId").and_then(relation_id::read) else {
                    continue;
                };
                if !by_project.contains_key(&project_id) {
                    let found = load_incident_custom_field_definitions(ctx, &project_id).await?;
                    by_project.insert(project_id.clone(), found);
                }
                if let Some(definitions) = by_project.get(&project_id) {
                    check_sent_values(definitions, sent, record.get("customFields"))?;
                }
            }
        }

        let [record] = records.as_slice() else {
            let several = CarryForward::new(FillInOnceWritten);
            return Ok(OnUpdate::with_carry_forward(update_by, several));
        };
        let id_in = |column: &str| {
            let id = record.get(column).and_then(relation_id::read)?;
            Uuid::parse_str(&id).ok()
        };
        if let (Some(id), Some(project_id)) = (id_in("_id"), id_in("projectId")) {
            let of = (project_id, self.target);
            let stored = Some((id, record));
            let copied = copy_into_write(ctx.service, of, &mut update_by.data, stored).await;
            log_failure(self.target.target_table, copied);
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.carry_forward.get::<FillInOnceWritten>().is_some() {
            fill_in_after_write(ctx, updated_ids).await;
        }
        Ok(())
    }
}

/// Has the records of a monitor copy its custom fields again when they are changed
/// (`CustomFieldMappingService.propagateFromSourceRecord`).
#[derive(Debug, Clone)]
pub(super) struct MonitorCustomFieldPropagationHooks;

#[async_trait]
impl ModelHooks for MonitorCustomFieldPropagationHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.update_by.data.contains_key("customFields") {
            fill_in_after_write(ctx, updated_ids).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compatibility_checks_types_and_dropdown_superset() {
        assert!(check_mapping_compatibility(Some("Text"), Some("Text"), None, None, "Env").is_ok());
        assert!(
            check_mapping_compatibility(Some("Text"), Some("Number"), None, None, "Env").is_err()
        );
        assert!(check_mapping_compatibility(
            Some("Dropdown"),
            Some("Dropdown"),
            Some("AWS\nGCP"),
            Some("AWS"),
            "Cloud"
        )
        .is_ok());
        let err = check_mapping_compatibility(
            Some("Dropdown"),
            Some("Dropdown"),
            Some("AWS"),
            Some("AWS\nAzure"),
            "Cloud",
        );
        assert!(matches!(err, Err(DbError::BadData(msg)) if msg.contains("\"Azure\"")));
    }

    #[test]
    fn resolve_mapped_values_preserves_agreement_and_unions_multiselect() {
        let a = json!("prod");
        let b = json!("staging");
        assert_eq!(
            resolve_mapped_custom_field_value(&[&a, &a], Some("Text")),
            Some(json!("prod"))
        );
        assert_eq!(
            resolve_mapped_custom_field_value(&[&a, &b], Some("Text")),
            None
        );
        // False and 0 are valid non-empty values.
        let false_val = json!(false);
        assert_eq!(
            resolve_mapped_custom_field_value(&[&false_val], Some("Boolean")),
            Some(json!(false))
        );
        // MultiSelectDropdown takes sorted union on disagreement.
        let m1 = json!(["us-east", "eu-west"]);
        let m2 = json!(["eu-west", "ap-south"]);
        assert_eq!(
            resolve_mapped_custom_field_value(&[&m1, &m2], Some("MultiSelectDropdown")),
            Some(json!(["ap-south", "eu-west", "us-east"]))
        );
    }

    #[test]
    fn normalize_payload_clears_both_columns_when_either_is_emptied() {
        let mut row = Map::from_iter([
            ("mapFromResourceType".to_string(), json!("")),
            ("mapFromCustomFieldName".to_string(), json!("Environment")),
        ]);
        normalize_custom_field_mapping_payload(&mut row);
        assert_eq!(row.get("mapFromResourceType"), Some(&Value::Null));
        assert_eq!(row.get("mapFromCustomFieldName"), Some(&Value::Null));
    }
}
