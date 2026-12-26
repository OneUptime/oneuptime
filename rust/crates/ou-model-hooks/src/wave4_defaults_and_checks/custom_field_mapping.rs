//! Custom field value mapping validation and backfill hooks
//! (`CustomFieldMappingValidator.ts`, `CustomFieldValueMapping.ts`,
//! `CustomFieldDefinitionMappingHooks.ts`, `CustomFieldMappingService.ts`, `#16634`).
//!
//! Enforces mapping compatibility on create/update across all `*CustomField` definition
//! tables (`ScheduledMaintenanceCustomField`, `AlertCustomField`, `IncidentCustomField`,
//! plus rejecting unsupported mapping columns on the other eight tables), and backfills
//! existing target records from attached `Monitor.customFields` on create/update success.

use super::custom_field_value_validator::{
    format_custom_field_value_validation_errors, validate_custom_field_values,
    CustomFieldDefinition,
};
use super::extract_str;
use crate::custom_fields::{dropdown_options, CustomFieldKind, Renamed, KINDS};
use async_trait::async_trait;
use ou_db_pg::custom_field_files::{
    files_let_go, files_with_room, is_custom_field_value_empty, read_file_id,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    quote_table_ident, relation_id, resolve_reference_ids, CreateBy, DbError, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// `CustomFieldMappingSourceResource.Monitor`.
const MONITOR_SOURCE_RESOURCE: &str = "Monitor";

/// Page size during project-wide backfill (`FAN_OUT_PAGE_SIZE`).
const FAN_OUT_PAGE_SIZE: i64 = 500;

/// Maximum target rows inspected per backfill (`MAX_RECORDS_RESTAMPED`).
const MAX_RECORDS_RESTAMPED: i64 = LIMIT_PER_PROJECT as i64;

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
        sqlx::query(sqlx::AssertSqlSafe(update))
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
        let fields: Vec<(Uuid, String, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(select))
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
pub(super) fn normalize_custom_field_mapping_payload(data: &mut PgRow) {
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
pub(super) fn check_mapping_compatibility(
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

    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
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
            &root,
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

/// Validates custom field mapping configuration on create (`validateCustomFieldMappingOnCreate`).
pub(super) async fn validate_custom_field_mapping_on_create(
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
pub(super) async fn validate_custom_field_mapping_on_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    normalize_custom_field_mapping_payload(&mut update_by.data);

    let touches_mapping = [
        "mapFromResourceType",
        "mapFromCustomFieldName",
        "customFieldType",
        "dropdownOptions",
    ]
    .iter()
    .any(|key| update_by.data.contains_key(*key));

    if !touches_mapping {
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
// Pure Value Resolution & Backfill (CustomFieldValueMapping.ts + Service.ts)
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

fn read_file_objects(value: &Value) -> Vec<(String, String, Value)> {
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(file_id) = obj
            .get("fileId")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| Uuid::parse_str(s).is_ok())
        else {
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        out.push((file_id, name, entry.clone()));
    }
    out
}

fn union_of_files(values: &[&Value]) -> Value {
    let mut by_id: HashMap<String, (String, Value)> = HashMap::new();
    for val in values {
        for (file_id, name, obj) in read_file_objects(val) {
            by_id.entry(file_id).or_insert((name, obj));
        }
    }
    let mut entries: Vec<(String, String, Value)> = by_id
        .into_iter()
        .map(|(file_id, (name, obj))| (name, file_id, obj))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let files = entries.into_iter().map(|(_, _, obj)| obj).collect();
    Value::Array(files_with_room(files))
}

/// Resolves mapped values across 0..N sources non-destructively (`resolveMappedCustomFieldValue`).
pub(super) fn resolve_mapped_custom_field_value(
    source_values: &[Option<&Value>],
    target_field_type: Option<&str>,
) -> Option<Value> {
    let present: Vec<&Value> = source_values
        .iter()
        .copied()
        .flatten()
        .filter(|v| !is_custom_field_value_empty(v))
        .collect();

    if present.is_empty() {
        return None;
    }

    let mut distinct: BTreeMap<String, &Value> = BTreeMap::new();
    for val in &present {
        distinct.entry(canonicalize_value(val)).or_insert(*val);
    }

    if distinct.len() == 1 {
        return Some((*present[0]).clone());
    }

    if target_field_type == Some("MultipleFiles") {
        return Some(union_of_files(&present));
    }

    if target_field_type == Some("MultiSelectDropdown") {
        let mut union: BTreeSet<String> = BTreeSet::new();
        for val in &present {
            match val {
                Value::Array(items) => {
                    for item in items {
                        if let Some(s) = item.as_str() {
                            union.insert(s.to_string());
                        } else {
                            union.insert(item.to_string());
                        }
                    }
                }
                Value::String(s) => {
                    union.insert(s.clone());
                }
                other => {
                    union.insert(other.to_string());
                }
            }
        }
        return Some(Value::Array(union.into_iter().map(Value::String).collect()));
    }

    None
}

/// Non-destructively merges `resolved` into `existing` (`mergeMappedCustomFieldValues`).
pub(super) fn merge_mapped_custom_field_values(
    existing: Option<&Value>,
    resolved: &Map<String, Value>,
) -> (Map<String, Value>, bool) {
    let mut merged = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;

    for (key, next_val) in resolved {
        let same = merged
            .get(key)
            .is_some_and(|cur| canonicalize_value(cur) == canonicalize_value(next_val));
        if same {
            continue;
        }
        merged.insert(key.clone(), next_val.clone());
        changed = true;
    }

    (merged, changed)
}

#[derive(Debug, Clone)]
struct ConfiguredMapping {
    target_field_name: String,
    source_field_name: String,
    target_field_type: Option<String>,
}

async fn load_configured_mappings_for_table(
    ctx: HookContext<'_>,
    definition_table_name: &str,
    project_id: &str,
) -> Result<Vec<ConfiguredMapping>, DbError> {
    let Some(def_table) = find_table(definition_table_name) else {
        return Ok(Vec::new());
    };
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let query = Map::from_iter([(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    )]);
    let select = Map::from_iter([
        ("name".to_string(), Value::Bool(true)),
        ("customFieldType".to_string(), Value::Bool(true)),
        ("mapFromResourceType".to_string(), Value::Bool(true)),
        ("mapFromCustomFieldName".to_string(), Value::Bool(true)),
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
            &root,
            false,
        )
        .await?;

    let mut mappings = Vec::new();
    for row in &found.rows {
        let Some(target_field_name) = non_empty_str(row.get("name")) else {
            continue;
        };
        let Some(resource) = non_empty_str(row.get("mapFromResourceType")) else {
            continue;
        };
        let Some(source_field_name) = non_empty_str(row.get("mapFromCustomFieldName")) else {
            continue;
        };
        if resource != MONITOR_SOURCE_RESOURCE {
            continue;
        }
        mappings.push(ConfiguredMapping {
            target_field_name,
            source_field_name,
            target_field_type: non_empty_str(row.get("customFieldType")),
        });
    }
    mappings.sort_by(|a, b| a.target_field_name.cmp(&b.target_field_name));
    Ok(mappings)
}

async fn load_configured_mappings(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<ConfiguredMapping>, DbError> {
    load_configured_mappings_for_table(ctx, ctx.table.table_name, project_id).await
}

async fn backfill_project_pg(
    service: &PgService,
    pool: &PgPool,
    target: MappingTargetSpec,
    project_id: Uuid,
    mappings: &[ConfiguredMapping],
) -> Result<usize, DbError> {
    let target_tbl = quote_table_ident(target.target_table)?;
    let mut source_bags: HashMap<Uuid, Map<String, Value>> = HashMap::new();
    let mut offset: i64 = 0;
    let mut updated_count: usize = 0;

    while offset < MAX_RECORDS_RESTAMPED {
        let limit = FAN_OUT_PAGE_SIZE.min(MAX_RECORDS_RESTAMPED - offset);

        let page: Vec<(Uuid, Option<Value>, Option<Uuid>)> = match target.relation {
            MonitorRelation::SingleFk { fk_column } => {
                let fk = quote_table_ident(fk_column)?;
                let sql = format!(
                    r#"SELECT "_id", "customFields", {fk}
                       FROM {target_tbl}
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT $2 OFFSET $3"#
                );
                sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(limit)
                    .bind(offset)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?
            }
            MonitorRelation::ManyToMany { .. } => {
                let sql = format!(
                    r#"SELECT "_id", "customFields", NULL::uuid
                       FROM {target_tbl}
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT $2 OFFSET $3"#
                );
                sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(limit)
                    .bind(offset)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?
            }
        };

        if page.is_empty() {
            break;
        }
        let page_len = page.len() as i64;

        let mut monitor_ids_by_target: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let mut missing_monitors: HashSet<Uuid> = HashSet::new();

        match target.relation {
            MonitorRelation::SingleFk { .. } => {
                for (row_id, _, monitor_id) in &page {
                    if let Some(mid) = monitor_id {
                        monitor_ids_by_target.insert(*row_id, vec![*mid]);
                        if !source_bags.contains_key(mid) {
                            missing_monitors.insert(*mid);
                        }
                    }
                }
            }
            MonitorRelation::ManyToMany {
                join_table,
                target_col,
                source_col,
            } => {
                let target_ids: Vec<Uuid> = page.iter().map(|(id, _, _)| *id).collect();
                let join_tbl = quote_table_ident(join_table)?;
                let t_col = quote_table_ident(target_col)?;
                let s_col = quote_table_ident(source_col)?;
                let join_sql = format!(
                    r#"SELECT {t_col}, {s_col} FROM {join_tbl} WHERE {t_col} = ANY($1::uuid[])"#
                );
                let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(join_sql))
                    .bind(&target_ids)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                for (tid, mid) in pairs {
                    monitor_ids_by_target.entry(tid).or_default().push(mid);
                    if !source_bags.contains_key(&mid) {
                        missing_monitors.insert(mid);
                    }
                }
            }
        }

        if !missing_monitors.is_empty() {
            let ids_to_load: Vec<Uuid> = missing_monitors.iter().copied().collect();
            let monitors: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
                r#"SELECT "_id", "customFields" FROM "Monitor"
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&ids_to_load)
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            for (mid, cf) in monitors {
                let bag = cf.and_then(|v| v.as_object().cloned()).unwrap_or_default();
                source_bags.insert(mid, bag);
            }
            for mid in ids_to_load {
                source_bags.entry(mid).or_default();
            }
        }

        let mut let_go = HashSet::new();
        for (row_id, existing_cf, _) in &page {
            let attached = monitor_ids_by_target
                .get(row_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut resolved = Map::new();
            for mapping in mappings {
                let source_vals: Vec<Option<&Value>> = attached
                    .iter()
                    .map(|mid| {
                        source_bags
                            .get(mid)
                            .and_then(|bag| bag.get(&mapping.source_field_name))
                    })
                    .collect();
                if let Some(value) = resolve_mapped_custom_field_value(
                    &source_vals,
                    mapping.target_field_type.as_deref(),
                ) {
                    resolved.insert(mapping.target_field_name.clone(), value);
                }
            }

            if resolved.is_empty() {
                continue;
            }

            let (merged, changed) =
                merge_mapped_custom_field_values(existing_cf.as_ref(), &resolved);
            if !changed {
                continue;
            }

            let update_sql = format!(
                r#"UPDATE {target_tbl}
                   SET "customFields" = $1, "updatedAt" = now()
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#
            );
            let merged = Value::Object(merged);
            sqlx::query(sqlx::AssertSqlSafe(update_sql))
                .bind(&merged)
                .bind(*row_id)
                .execute(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            let_go.extend(files_let_go(existing_cf.as_ref(), Some(&merged)));
            updated_count += 1;
        }
        service.delete_files_let_go(project_id, let_go).await;

        if page_len < FAN_OUT_PAGE_SIZE {
            break;
        }
        offset += page_len;
    }

    Ok(updated_count)
}

/// Runs custom-field mapping backfill after a custom field definition is created or updated
/// (`backfillMappedCustomFieldValues`). Logs errors without failing the caller's write.
pub(super) async fn backfill_mapped_custom_field_values(
    ctx: HookContext<'_>,
    postgres: Option<&PgPool>,
    project_id: Option<&str>,
) {
    let Some(target) = mapping_target_for(ctx.table.table_name) else {
        return;
    };
    let Some(project_id_str) = project_id.filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(pool) = postgres else {
        return;
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id_str) else {
        return;
    };

    let mappings = match load_configured_mappings(ctx, project_id_str).await {
        Ok(m) if !m.is_empty() => m,
        Ok(_) => return,
        Err(err) => {
            tracing::error!(
                table = target.definition_table,
                project_id = project_id_str,
                error = %err,
                "Custom field value mapping: failed loading mappings for backfill."
            );
            return;
        }
    };

    match backfill_project_pg(ctx.service, pool, target, project_uuid, &mappings).await {
        Ok(updated) => {
            if updated > 0 {
                tracing::debug!(
                    table = target.target_table,
                    project_id = project_id_str,
                    updated,
                    "Custom field value mapping: backfilled mapped custom field values."
                );
            }
        }
        Err(err) => {
            tracing::error!(
                table = target.target_table,
                project_id = project_id_str,
                error = %err,
                "Custom field value mapping: backfill failed."
            );
        }
    }
}

// ============================================================================
// Target Create/Update Mapping & Incident Value Validation Hooks + Monitor Propagation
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

fn read_hydrated_monitor_bags(
    target: MappingTargetSpec,
    data: &PgRow,
) -> HashMap<String, Map<String, Value>> {
    let mut out = HashMap::new();
    let mut capture_obj = |val: &Value| {
        let Some(obj) = val.as_object() else {
            return;
        };
        let Some(id) = relation_id::read(val) else {
            return;
        };
        if let Some(cf) = obj.get("customFields").and_then(Value::as_object) {
            out.insert(id.to_ascii_lowercase(), cf.clone());
        }
    };
    match target.relation {
        MonitorRelation::SingleFk { .. } => {
            if let Some(mon) = data.get("monitor") {
                capture_obj(mon);
            }
        }
        MonitorRelation::ManyToMany { .. } => {
            if let Some(Value::Array(items)) = data.get("monitors") {
                for item in items {
                    capture_obj(item);
                }
            }
        }
    }
    out
}

/// Returns `Some(ids)` if the payload explicitly writes the monitor relation (even to empty/null),
/// or `None` if the payload does not touch the monitor relation.
fn read_monitor_ids_from_payload(target: MappingTargetSpec, data: &PgRow) -> Option<Vec<String>> {
    match target.relation {
        MonitorRelation::SingleFk { fk_column } => {
            if !data.contains_key(fk_column) && !data.contains_key("monitor") {
                return None;
            }
            let id = data
                .get(fk_column)
                .and_then(relation_id::read)
                .or_else(|| data.get("monitor").and_then(relation_id::read));
            Some(id.into_iter().collect())
        }
        MonitorRelation::ManyToMany { .. } => {
            let raw = data.get("monitors")?;
            let ids = resolve_reference_ids(raw);
            Some(ids)
        }
    }
}

fn does_update_affect_mapped_values(target: MappingTargetSpec, update_by: &UpdateBy) -> bool {
    if update_by.data.contains_key("customFields") {
        return true;
    }
    match target.relation {
        MonitorRelation::SingleFk { fk_column } => {
            update_by.data.contains_key(fk_column) || update_by.data.contains_key("monitor")
        }
        MonitorRelation::ManyToMany { .. } => {
            update_by.data.contains_key("monitors")
                || update_by
                    .list_changes
                    .as_ref()
                    .is_some_and(|changes| changes.contains_key("monitors"))
        }
    }
}

/// What `mappings` copy from the monitors to a record of `project_id`, as the record stores it.
async fn resolve_mappings_for_monitor_ids(
    ctx: HookContext<'_>,
    project_id: &str,
    mappings: &[ConfiguredMapping],
    monitor_ids: &[String],
    hydrated_bags: &mut HashMap<String, Map<String, Value>>,
) -> Result<Map<String, Value>, DbError> {
    let unique_ids: Vec<String> = {
        let mut seen = HashSet::new();
        monitor_ids
            .iter()
            .filter_map(|id| {
                let norm = id.trim().to_ascii_lowercase();
                (!norm.is_empty() && seen.insert(norm.clone())).then_some(norm)
            })
            .collect()
    };

    let missing: Vec<String> = unique_ids
        .iter()
        .filter(|id| !hydrated_bags.contains_key(id.as_str()))
        .cloned()
        .collect();

    if !missing.is_empty() {
        if let Some(monitor_table) = find_table("Monitor") {
            let query = Map::from_iter([(
                "_id".to_string(),
                serde_json::json!({ "_type": "Includes", "value": missing }),
            )]);
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("customFields".to_string(), Value::Bool(true)),
            ]);
            let found = ctx
                .service
                .find_by(
                    monitor_table,
                    query,
                    Some(&select),
                    None,
                    0,
                    missing.len() as u32,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?;
            for row in found.rows {
                if let Some(id) = row.get("_id").and_then(relation_id::read) {
                    let bag = row
                        .get("customFields")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    hydrated_bags.insert(id.to_ascii_lowercase(), bag);
                }
            }
            for id in missing {
                hydrated_bags.entry(id).or_default();
            }
        }
    }

    let mut resolved = Map::new();
    for mapping in mappings {
        let source_vals: Vec<Option<&Value>> = unique_ids
            .iter()
            .map(|mid| {
                hydrated_bags
                    .get(mid.as_str())
                    .and_then(|bag| bag.get(&mapping.source_field_name))
            })
            .collect();
        if let Some(value) =
            resolve_mapped_custom_field_value(&source_vals, mapping.target_field_type.as_deref())
        {
            resolved.insert(mapping.target_field_name.clone(), value);
        }
    }
    // A file of a monitor that the record does not take keeps nobody from writing the record.
    match Uuid::parse_str(project_id) {
        Ok(project_id) => {
            ctx.service
                .copied_custom_fields(ctx.table, project_id, resolved)
                .await
        }
        Err(_) => Ok(resolved),
    }
}

async fn load_attached_monitor_ids_for_target_pg(
    pool: &PgPool,
    target: MappingTargetSpec,
    record_id: Uuid,
    stored_row: &PgRow,
) -> Result<Vec<String>, DbError> {
    match target.relation {
        MonitorRelation::SingleFk { fk_column } => Ok(stored_row
            .get(fk_column)
            .and_then(relation_id::read)
            .into_iter()
            .collect()),
        MonitorRelation::ManyToMany {
            join_table,
            target_col,
            source_col,
        } => {
            let join_tbl = quote_table_ident(join_table)?;
            let t_col = quote_table_ident(target_col)?;
            let s_col = quote_table_ident(source_col)?;
            let sql = format!(r#"SELECT {s_col} FROM {join_tbl} WHERE {t_col} = $1"#);
            let rows: Vec<(Uuid,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(record_id)
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            Ok(rows.into_iter().map(|(id,)| id.to_string()).collect())
        }
    }
}

async fn restamp_target_rows_pg(
    service: &PgService,
    pool: &PgPool,
    (project_id, target): (Uuid, MappingTargetSpec),
    mappings: &[ConfiguredMapping],
    rows: &[(Uuid, Option<Value>, Option<Uuid>)],
) -> Result<usize, DbError> {
    if rows.is_empty() || mappings.is_empty() {
        return Ok(0);
    }
    let target_tbl = quote_table_ident(target.target_table)?;
    let mut monitor_ids_by_target: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut missing_monitors: HashSet<Uuid> = HashSet::new();

    match target.relation {
        MonitorRelation::SingleFk { .. } => {
            for (row_id, _, monitor_id) in rows {
                if let Some(mid) = monitor_id {
                    monitor_ids_by_target.insert(*row_id, vec![*mid]);
                    missing_monitors.insert(*mid);
                }
            }
        }
        MonitorRelation::ManyToMany {
            join_table,
            target_col,
            source_col,
        } => {
            let target_ids: Vec<Uuid> = rows.iter().map(|(id, _, _)| *id).collect();
            let join_tbl = quote_table_ident(join_table)?;
            let t_col = quote_table_ident(target_col)?;
            let s_col = quote_table_ident(source_col)?;
            let join_sql = format!(
                r#"SELECT {t_col}, {s_col} FROM {join_tbl} WHERE {t_col} = ANY($1::uuid[])"#
            );
            let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(join_sql))
                .bind(&target_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            for (tid, mid) in pairs {
                monitor_ids_by_target.entry(tid).or_default().push(mid);
                missing_monitors.insert(mid);
            }
        }
    }

    let mut source_bags: HashMap<Uuid, Map<String, Value>> = HashMap::new();
    if !missing_monitors.is_empty() {
        let ids_to_load: Vec<Uuid> = missing_monitors.into_iter().collect();
        let monitors: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "customFields" FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids_to_load)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        for (mid, cf) in monitors {
            let bag = cf.and_then(|v| v.as_object().cloned()).unwrap_or_default();
            source_bags.insert(mid, bag);
        }
        for mid in ids_to_load {
            source_bags.entry(mid).or_default();
        }
    }

    let mut updated_count = 0usize;
    let mut let_go = HashSet::new();
    for (row_id, existing_cf, _) in rows {
        let attached = monitor_ids_by_target
            .get(row_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut resolved = Map::new();
        for mapping in mappings {
            let source_vals: Vec<Option<&Value>> = attached
                .iter()
                .map(|mid| {
                    source_bags
                        .get(mid)
                        .and_then(|bag| bag.get(&mapping.source_field_name))
                })
                .collect();
            if let Some(value) = resolve_mapped_custom_field_value(
                &source_vals,
                mapping.target_field_type.as_deref(),
            ) {
                resolved.insert(mapping.target_field_name.clone(), value);
            }
        }
        if resolved.is_empty() {
            continue;
        }
        let (merged, changed) = merge_mapped_custom_field_values(existing_cf.as_ref(), &resolved);
        if !changed {
            continue;
        }
        // Compare-and-set on customFields without modifying updatedAt (matching Node).
        let sql = format!(
            r#"UPDATE {target_tbl}
               SET "customFields" = $1
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL
                 AND "customFields" IS NOT DISTINCT FROM $3"#
        );
        let merged = Value::Object(merged);
        let res = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&merged)
            .bind(*row_id)
            .bind(existing_cf)
            .execute(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        if res.rows_affected() > 0 {
            let_go.extend(files_let_go(existing_cf.as_ref(), Some(&merged)));
            updated_count += 1;
        }
    }
    service.delete_files_let_go(project_id, let_go).await;
    Ok(updated_count)
}

async fn restamp_records_by_ids_pg(
    ctx: HookContext<'_>,
    pool: &PgPool,
    target: MappingTargetSpec,
    record_ids: &[Uuid],
) -> Result<usize, DbError> {
    if record_ids.is_empty() {
        return Ok(0);
    }
    let target_tbl = quote_table_ident(target.target_table)?;
    let rows: Vec<(Uuid, Uuid, Option<Value>, Option<Uuid>)> = match target.relation {
        MonitorRelation::SingleFk { fk_column } => {
            let fk = quote_table_ident(fk_column)?;
            let sql = format!(
                r#"SELECT "_id", "projectId", "customFields", {fk}
                   FROM {target_tbl}
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#
            );
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(record_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
        }
        MonitorRelation::ManyToMany { .. } => {
            let sql = format!(
                r#"SELECT "_id", "projectId", "customFields", NULL::uuid
                   FROM {target_tbl}
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#
            );
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(record_ids)
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
        }
    };

    type TargetCustomFieldRow = (Uuid, Option<Value>, Option<Uuid>);
    let mut by_project: HashMap<Uuid, Vec<TargetCustomFieldRow>> = HashMap::new();
    for (row_id, project_id, cf, fk_id) in rows {
        by_project
            .entry(project_id)
            .or_default()
            .push((row_id, cf, fk_id));
    }

    let mut total = 0usize;
    for (project_id, project_rows) in by_project {
        let mappings = load_configured_mappings_for_table(
            ctx,
            target.definition_table,
            &project_id.to_string(),
        )
        .await?;
        if mappings.is_empty() {
            continue;
        }
        let of = (project_id, target);
        total += restamp_target_rows_pg(ctx.service, pool, of, &mappings, &project_rows).await?;
    }
    Ok(total)
}

async fn propagate_from_monitor_pg(
    ctx: HookContext<'_>,
    pool: &PgPool,
    monitor_id: Uuid,
    project_id: Uuid,
) {
    let project_id_str = project_id.to_string();
    for &target in MAPPING_TARGETS {
        let mappings = match load_configured_mappings_for_table(
            ctx,
            target.definition_table,
            &project_id_str,
        )
        .await
        {
            Ok(m) if !m.is_empty() => m,
            Ok(_) => continue,
            Err(err) => {
                tracing::error!(
                    table = target.target_table,
                    project_id = %project_id,
                    monitor_id = %monitor_id,
                    error = %err,
                    "Custom field value mapping: failed loading mappings for Monitor propagation"
                );
                continue;
            }
        };

        let Ok(target_tbl) = quote_table_ident(target.target_table) else {
            continue;
        };
        type TargetCustomFieldPageRow = (Uuid, Option<Value>, Option<Uuid>);
        let mut offset: i64 = 0;
        while offset < MAX_RECORDS_RESTAMPED {
            let limit = FAN_OUT_PAGE_SIZE.min(MAX_RECORDS_RESTAMPED - offset);
            let page: Result<Vec<TargetCustomFieldPageRow>, sqlx::Error> = match target.relation {
                MonitorRelation::SingleFk { fk_column } => {
                    let Ok(fk) = quote_table_ident(fk_column) else {
                        break;
                    };
                    let sql = format!(
                        r#"SELECT "_id", "customFields", {fk}
                               FROM {target_tbl}
                               WHERE "projectId" = $1 AND {fk} = $2 AND "deletedAt" IS NULL
                               ORDER BY "createdAt" DESC
                               LIMIT $3 OFFSET $4"#
                    );
                    sqlx::query_as(sqlx::AssertSqlSafe(sql))
                        .bind(project_id)
                        .bind(monitor_id)
                        .bind(limit)
                        .bind(offset)
                        .fetch_all(pool)
                        .await
                }
                MonitorRelation::ManyToMany {
                    join_table,
                    target_col,
                    source_col,
                } => {
                    let (Ok(join_tbl), Ok(t_col), Ok(s_col)) = (
                        quote_table_ident(join_table),
                        quote_table_ident(target_col),
                        quote_table_ident(source_col),
                    ) else {
                        break;
                    };
                    let sql = format!(
                        r#"SELECT t."_id", t."customFields", NULL::uuid
                               FROM {target_tbl} t
                               WHERE t."projectId" = $1
                                 AND t."deletedAt" IS NULL
                                 AND EXISTS (
                                     SELECT 1 FROM {join_tbl} j
                                     WHERE j.{t_col} = t."_id" AND j.{s_col} = $2
                                 )
                               ORDER BY t."createdAt" DESC
                               LIMIT $3 OFFSET $4"#
                    );
                    sqlx::query_as(sqlx::AssertSqlSafe(sql))
                        .bind(project_id)
                        .bind(monitor_id)
                        .bind(limit)
                        .bind(offset)
                        .fetch_all(pool)
                        .await
                }
            };

            let Ok(page_rows) = page else {
                break;
            };
            if page_rows.is_empty() {
                break;
            }
            let page_len = page_rows.len() as i64;
            let of = (project_id, target);
            let restamped = restamp_target_rows_pg(ctx.service, pool, of, &mappings, &page_rows);
            if let Err(err) = restamped.await {
                tracing::error!(
                    table = target.target_table,
                    project_id = %project_id,
                    monitor_id = %monitor_id,
                    error = %err,
                    "Custom field value mapping: Monitor propagation failed"
                );
                break;
            }
            if page_len < FAN_OUT_PAGE_SIZE {
                break;
            }
            offset += page_len;
        }
    }
}

/// Applies monitor custom-field mappings on `Alert`, `Incident`, and `ScheduledMaintenance`
/// create/update, and validates `Incident.customFields` values for non-root callers.
#[derive(Debug, Clone)]
pub(super) struct CustomFieldMappingTargetHooks {
    pub(super) target: MappingTargetSpec,
    pub(super) postgres: Option<PgPool>,
}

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
        let defs = load_incident_custom_field_definitions(ctx, &project_id).await?;
        let errors = validate_custom_field_values(&defs, sent, None);
        if errors.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(
            format_custom_field_value_validation_errors(&errors),
        ))
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Apply Monitor -> target custom-field mappings (never fails the create).
        let project_id = project_of_create(&create_by);
        if let Some(pid) = project_id.as_deref() {
            match load_configured_mappings_for_table(ctx, self.target.definition_table, pid).await {
                Ok(mappings) if !mappings.is_empty() => {
                    let monitor_ids = read_monitor_ids_from_payload(self.target, &create_by.data)
                        .unwrap_or_default();
                    let mut hydrated = read_hydrated_monitor_bags(self.target, &create_by.data);
                    match resolve_mappings_for_monitor_ids(
                        ctx,
                        pid,
                        &mappings,
                        &monitor_ids,
                        &mut hydrated,
                    )
                    .await
                    {
                        Ok(resolved) if !resolved.is_empty() => {
                            let (merged, changed) = merge_mapped_custom_field_values(
                                create_by.data.get("customFields"),
                                &resolved,
                            );
                            if changed {
                                create_by
                                    .data
                                    .insert("customFields".to_string(), Value::Object(merged));
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::error!(
                                table = self.target.target_table,
                                error = %err,
                                "Custom field value mapping failed on create"
                            );
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        table = self.target.target_table,
                        error = %err,
                        "Custom field value mapping failed loading mappings on create"
                    );
                }
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let should_validate_incident = self.target.target_table == "Incident"
            && !update_by.props.is_root
            && has_non_empty_custom_fields_bag(update_by.data.get("customFields"));
        let affects_mappings = does_update_affect_mapped_values(self.target, &update_by);

        if !should_validate_incident && !affects_mappings {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("customFields".to_string(), Value::Bool(true)),
        ]);
        if let MonitorRelation::SingleFk { fk_column } = self.target.relation {
            select.insert(fk_column.to_string(), Value::Bool(true));
        }
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        // 1. Validate Incident custom field values against each matched row's stored values.
        if should_validate_incident {
            if let Some(cf) = update_by.data.get("customFields") {
                let mut defs_by_project: HashMap<String, Vec<CustomFieldDefinition>> =
                    HashMap::new();
                for row in &matched {
                    let Some(pid) = row.get("projectId").and_then(relation_id::read) else {
                        continue;
                    };
                    if !defs_by_project.contains_key(&pid) {
                        let defs = load_incident_custom_field_definitions(ctx, &pid).await?;
                        defs_by_project.insert(pid.clone(), defs);
                    }
                    if let Some(defs) = defs_by_project.get(&pid) {
                        let errors =
                            validate_custom_field_values(defs, cf, row.get("customFields"));
                        if !errors.is_empty() {
                            return Err(DbError::BadData(
                                format_custom_field_value_validation_errors(&errors),
                            ));
                        }
                    }
                }
            }
        }

        // 2. Single-row mapping fold-in (unless list_changes edits monitors, which finishes post-write).
        let uses_list_changes = update_by
            .list_changes
            .as_ref()
            .is_some_and(|changes| changes.contains_key("monitors"));
        if affects_mappings && matched.len() == 1 && !uses_list_changes {
            let record = &matched[0];
            if let (Some(pid), Some(record_id_str)) = (
                record.get("projectId").and_then(relation_id::read),
                record.get("_id").and_then(relation_id::read),
            ) {
                match load_configured_mappings_for_table(ctx, self.target.definition_table, &pid)
                    .await
                {
                    Ok(mappings) if !mappings.is_empty() => {
                        let monitor_ids =
                            match read_monitor_ids_from_payload(self.target, &update_by.data) {
                                Some(from_payload) => from_payload,
                                None => {
                                    let pool = self
                                        .postgres
                                        .as_ref()
                                        .or_else(|| ctx.service.primary_pool());
                                    match (pool, Uuid::try_parse(&record_id_str)) {
                                        (Some(pool), Ok(rid)) => {
                                            load_attached_monitor_ids_for_target_pg(
                                                pool,
                                                self.target,
                                                rid,
                                                record,
                                            )
                                            .await
                                            .unwrap_or_default()
                                        }
                                        _ => Vec::new(),
                                    }
                                }
                            };
                        let mut hydrated = read_hydrated_monitor_bags(self.target, &update_by.data);
                        if let Ok(resolved) = resolve_mappings_for_monitor_ids(
                            ctx,
                            &pid,
                            &mappings,
                            &monitor_ids,
                            &mut hydrated,
                        )
                        .await
                        {
                            if !resolved.is_empty() {
                                let base = if update_by.data.contains_key("customFields") {
                                    update_by.data.get("customFields")
                                } else {
                                    record.get("customFields")
                                };
                                let (merged, changed) =
                                    merge_mapped_custom_field_values(base, &resolved);
                                if changed {
                                    update_by
                                        .data
                                        .insert("customFields".to_string(), Value::Object(merged));
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::error!(
                            table = self.target.target_table,
                            error = %err,
                            "Custom field value mapping failed on update"
                        );
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let uses_list_changes = on_update
            .update_by
            .list_changes
            .as_ref()
            .is_some_and(|changes| changes.contains_key("monitors"));
        if updated_ids.len() < 2 && !uses_list_changes {
            return Ok(());
        }
        if !does_update_affect_mapped_values(self.target, &on_update.update_by) {
            return Ok(());
        }
        let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        else {
            return Ok(());
        };
        if let Err(err) = restamp_records_by_ids_pg(ctx, pool, self.target, updated_ids).await {
            tracing::error!(
                table = self.target.target_table,
                error = %err,
                "Custom field value mapping: failed restamping after multi-row/list update"
            );
        }
        Ok(())
    }
}

/// Propagates `Monitor.customFields` updates to attached `Alert`, `Incident`, and
/// `ScheduledMaintenance` rows (`MonitorService.onUpdateSuccess` ->
/// `CustomFieldMappingService.propagateFromSourceRecord`).
#[derive(Debug, Clone)]
pub(super) struct MonitorCustomFieldPropagationHooks {
    pub(super) postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for MonitorCustomFieldPropagationHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() || !on_update.update_by.data.contains_key("customFields") {
            return Ok(());
        }
        let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        else {
            return Ok(());
        };
        let rows: Result<Vec<(Uuid, Uuid)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await;
        let Ok(monitors) = rows else {
            return Ok(());
        };
        for (monitor_id, project_id) in monitors {
            propagate_from_monitor_pg(ctx, pool, monitor_id, project_id).await;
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
            resolve_mapped_custom_field_value(&[Some(&a), Some(&a)], Some("Text")),
            Some(json!("prod"))
        );
        assert_eq!(
            resolve_mapped_custom_field_value(&[Some(&a), Some(&b)], Some("Text")),
            None
        );
        // False and 0 are valid non-empty values.
        let false_val = json!(false);
        assert_eq!(
            resolve_mapped_custom_field_value(&[Some(&false_val)], Some("Boolean")),
            Some(json!(false))
        );
        // MultiSelectDropdown takes sorted union on disagreement.
        let m1 = json!(["us-east", "eu-west"]);
        let m2 = json!(["eu-west", "ap-south"]);
        assert_eq!(
            resolve_mapped_custom_field_value(&[Some(&m1), Some(&m2)], Some("MultiSelectDropdown")),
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
