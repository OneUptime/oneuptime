//! Custom field value mapping validation and backfill hooks
//! (`CustomFieldMappingValidator.ts`, `CustomFieldValueMapping.ts`,
//! `CustomFieldDefinitionMappingHooks.ts`, `CustomFieldMappingService.ts`, `#16634`).
//!
//! Enforces mapping compatibility on create/update across all `*CustomField` definition
//! tables (`ScheduledMaintenanceCustomField`, `AlertCustomField`, `IncidentCustomField`,
//! plus rejecting unsupported mapping columns on the other eight tables), and backfills
//! existing target records from attached `Monitor.customFields` on create/update success.

use super::extract_str;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    quote_table_ident, relation_id, CreateBy, DbError, HookContext, InteractionProps, PgRow,
    UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// `CustomFieldMappingSourceResource.Monitor`.
const MONITOR_SOURCE_RESOURCE: &str = "Monitor";

/// `CUSTOM_FIELD_MAX_FILES` (`Common/Types/CustomField/CustomFieldFile.ts`).
const CUSTOM_FIELD_MAX_FILES: usize = 10;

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
struct MappingTargetSpec {
    definition_table: &'static str,
    target_name: &'static str,
    target_table: &'static str,
    relation: MonitorRelation,
}

const MAPPING_TARGETS: &[MappingTargetSpec] = &[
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

/// Parses dropdown option values from either structured JSON (`[{"value": ..., "color": ...}]`)
/// or legacy newline-delimited text (`parseCustomFieldDropdownOptions`).
pub(super) fn parse_dropdown_option_values(raw: Option<&str>) -> Vec<String> {
    let Some(serialized) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };

    if serialized.starts_with('[') {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(serialized) {
            let is_structured = items.iter().any(|entry| {
                entry
                    .as_object()
                    .is_some_and(|obj| obj.contains_key("color"))
            });
            if is_structured {
                return items
                    .iter()
                    .filter_map(|entry| match entry {
                        Value::String(s) => {
                            let t = s.trim();
                            (!t.is_empty()).then(|| t.to_string())
                        }
                        Value::Object(obj) => obj
                            .get("value")
                            .or_else(|| obj.get("label"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
                        _ => None,
                    })
                    .collect();
            }
        }
    }

    serialized
        .split('\n')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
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

    let target_options: HashSet<String> = parse_dropdown_option_values(target_dropdown_options)
        .into_iter()
        .collect();
    let missing: Vec<String> = parse_dropdown_option_values(source_dropdown_options)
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

fn is_custom_field_value_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn read_file_id_from_entry(value: &Value) -> Option<String> {
    let candidate = match value {
        Value::String(s) => Some(s.as_str()),
        Value::Object(obj) => ["fileId", "_id", "id"]
            .iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str)),
        _ => None,
    }?;
    let trimmed = candidate.trim().to_ascii_lowercase();
    Uuid::parse_str(&trimmed).ok().map(|_| trimmed)
}

fn entry_key(value: &Value) -> String {
    if let Some(file_id) = read_file_id_from_entry(value) {
        return file_id;
    }
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn canonicalize_value(value: &Value) -> String {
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
    entries.truncate(CUSTOM_FIELD_MAX_FILES);
    Value::Array(entries.into_iter().map(|(_, _, obj)| obj).collect())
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

async fn load_configured_mappings(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<ConfiguredMapping>, DbError> {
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
            ctx.table,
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

async fn backfill_project_pg(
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
            sqlx::query(sqlx::AssertSqlSafe(update_sql))
                .bind(Value::Object(merged))
                .bind(*row_id)
                .execute(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            updated_count += 1;
        }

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

    match backfill_project_pg(pool, target, project_uuid, &mappings).await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dropdown_options_parse_both_structured_json_and_legacy_newlines() {
        let structured =
            r##"[{"value":"AWS","color":"#ff9900"},{"label":"GCP","color":"#4285f4"}]"##;
        assert_eq!(
            parse_dropdown_option_values(Some(structured)),
            vec!["AWS".to_string(), "GCP".to_string()]
        );
        assert_eq!(
            parse_dropdown_option_values(Some("Alpha\n  Beta \n\nGamma")),
            vec!["Alpha".to_string(), "Beta".to_string(), "Gamma".to_string()]
        );
    }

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
