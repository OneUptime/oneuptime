//! Makes a project's checks match its file (Node's `DataCheckApply.ts` and the `checks/apply`
//! route of `DataObservabilityAPI.ts` at `9d77202ce4e`).
//!
//! Every check in the file is judged before any is written, so a mistake in the fortieth check
//! does not leave thirty-nine applied. A dry run stops there. A check is the same check if it has
//! the same name on the same table, and only what differs is written, so applying the same file
//! twice changes nothing. With prune, a check an earlier apply made that the file no longer names
//! is deleted; a check a person added by hand never is. Checks are written as the caller, through
//! the checks' own service, with its checks and hooks; then the alerts of all that were written
//! are set up together, and those that an earlier apply could not set up. A table that the caller's
//! permissions do not reach is to the apply as one that is not watched, with its checks.

use crate::caller::RequestHeaders;
use crate::caller_guard::CallerGuard;
use crate::data_observability::check_manifest::{read_data_check_manifest, DataCheckManifestEntry};
use crate::data_observability::check_rules::{
    format_pattern, read_data_asset_column_names, validate_data_check, DataCheckTableFacts,
};
use crate::data_observability::js::json_number;
use crate::data_observability::set_up_on_save::{RecordKind, SettingUp, SET_UP_BY_THE_CALLER};
use crate::security_data::DATA_OBSERVABILITY_OPERATE;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use ou_db_pg::trial_features::{assert_may_use, TrialHeldBackFeature};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgService, UpdateBy};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most tables and checks one apply reads.
const MAX_CHECKS_READ: i64 = 5000;

/// What an apply did, or would do (`DataObservabilityCheckApplyResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCheckApplyResult {
    pub is_dry_run: bool,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    pub removed: Vec<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// What an apply is asked.
#[derive(Debug, Clone, Copy)]
pub struct DataCheckApplyRequest<'a> {
    pub project_id: Uuid,
    /// The file, when the caller sent text.
    pub manifest: Option<&'a str>,
    pub is_dry_run: bool,
    pub should_prune: bool,
    pub props: &'a InteractionProps,
}

/// A watched table the file names.
#[derive(Debug, Clone)]
struct Asset {
    id: Uuid,
    asset_key: String,
    columns: Vec<String>,
    data_store_id: Option<Uuid>,
    data_store_name: Option<String>,
}

/// A check of one of those tables, with what the file can say of it.
#[derive(Debug, Clone)]
struct ExistingCheck {
    id: Uuid,
    name: Option<String>,
    data_asset_id: Option<Uuid>,
    /// Whether it asks for an alert and has no monitor.
    has_no_monitor: bool,
    fields: Map<String, Value>,
}

/// The fields a file says, as the check's own columns (`toCheckFields`), in their order.
const CHECK_FIELDS: [&str; 15] = [
    "checkType",
    "columnName",
    "segmentColumn",
    "acceptedValues",
    "formatPreset",
    "pattern",
    "referenceTableKey",
    "referenceColumnName",
    "customSql",
    "samplePercent",
    "intervalInMinutes",
    "alertCondition",
    "alertThreshold",
    "description",
    "isEnabled",
];

/// The fields whose file value is a number, compared as numbers.
const NUMBER_FIELDS: [&str; 3] = ["samplePercent", "intervalInMinutes", "alertThreshold"];

fn text(value: Option<&String>) -> Value {
    value.map_or(Value::Null, |text| Value::String(text.clone()))
}

fn number(value: Option<f64>) -> Value {
    value.map_or(Value::Null, json_number)
}

/// `toCheckFields`.
fn to_check_fields(entry: &DataCheckManifestEntry) -> Map<String, Value> {
    let pattern = format_pattern(entry.format_preset.as_deref())
        .map(str::to_string)
        .or_else(|| entry.pattern.clone());
    let accepted_values = entry
        .accepted_values
        .as_ref()
        .map_or(Value::Null, |values| {
            Value::Array(values.iter().cloned().map(Value::String).collect())
        });
    Map::from_iter([
        (
            "checkType".to_string(),
            Value::String(entry.check_type.clone()),
        ),
        ("columnName".to_string(), text(entry.column_name.as_ref())),
        (
            "segmentColumn".to_string(),
            text(entry.segment_column.as_ref()),
        ),
        ("acceptedValues".to_string(), accepted_values),
        (
            "formatPreset".to_string(),
            text(entry.format_preset.as_ref()),
        ),
        ("pattern".to_string(), text(pattern.as_ref())),
        (
            "referenceTableKey".to_string(),
            text(entry.reference_table_key.as_ref()),
        ),
        (
            "referenceColumnName".to_string(),
            text(entry.reference_column_name.as_ref()),
        ),
        ("customSql".to_string(), text(entry.custom_sql.as_ref())),
        ("samplePercent".to_string(), number(entry.sample_percent)),
        (
            "intervalInMinutes".to_string(),
            number(Some(entry.interval_in_minutes)),
        ),
        (
            "alertCondition".to_string(),
            text(entry.alert_condition.as_ref()),
        ),
        ("alertThreshold".to_string(), number(entry.alert_threshold)),
        ("description".to_string(), text(entry.description.as_ref())),
        ("isEnabled".to_string(), Value::Bool(entry.is_enabled)),
    ])
}

/// The number a stored value reads as (`Number(was)`), or nothing for a stored null.
fn stored_number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => Some(f64::NAN),
    }
}

/// `getCheckChanges`: what differs between a check and what the file says of it, in the
/// file's order of its fields.
fn check_changes(
    current: &Map<String, Value>,
    entry: &DataCheckManifestEntry,
    fields: &Map<String, Value>,
) -> Vec<(String, Value)> {
    let file_numbers: HashMap<&str, Option<f64>> = HashMap::from([
        ("samplePercent", entry.sample_percent),
        ("intervalInMinutes", Some(entry.interval_in_minutes)),
        ("alertThreshold", entry.alert_threshold),
    ]);
    CHECK_FIELDS
        .iter()
        .filter_map(|field| {
            let value = fields.get(*field).cloned().unwrap_or(Value::Null);
            let was = current.get(*field).cloned().unwrap_or(Value::Null);
            let is_same = match file_numbers.get(field).copied().flatten() {
                Some(number) if NUMBER_FIELDS.contains(field) => {
                    stored_number(&was).is_some_and(|was| was == number)
                }
                _ => was == value,
            };
            (!is_same).then(|| ((*field).to_string(), value))
        })
        .collect()
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

fn data_check_table() -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table("DataCheck").ok_or_else(|| DbError::Database("Unknown table: DataCheck".to_string()))
}

/// Of these tables, the ones that the caller's permissions to change checks reach.
async fn tables_reached(
    service: &PgService,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, DbError> {
    let table = find_table("DataAsset")
        .ok_or_else(|| DbError::Database("Unknown table: DataAsset".to_string()))?;
    let reached = service
        .ids_reached_by(table, ids, props, DATA_OBSERVABILITY_OPERATE)
        .await?;
    Ok(reached.into_iter().collect())
}

/// `readAssets`: the watched tables the file names, and the tables its checks refer to, as far as
/// the caller reaches them.
async fn read_assets(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    entries: &[DataCheckManifestEntry],
    props: &InteractionProps,
) -> Result<Vec<Asset>, DbError> {
    let mut keys: Vec<String> = Vec::new();
    for entry in entries {
        for key in std::iter::once(&entry.table).chain(entry.reference_table_key.as_ref()) {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "assetKey", "columns", "dataStoreId", "dataStoreName"
           FROM "DataAsset"
           WHERE "projectId" = $1 AND "isDropped" = false AND "assetKey" = ANY($2)
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&keys)
    .bind(MAX_CHECKS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut assets = rows
        .iter()
        .map(|row| {
            let columns: Option<Value> = row.try_get("columns").map_err(db)?;
            Ok(Asset {
                id: row.try_get("_id").map_err(db)?,
                asset_key: row
                    .try_get::<Option<String>, _>("assetKey")
                    .map_err(db)?
                    .unwrap_or_default(),
                columns: read_data_asset_column_names(columns.as_ref()),
                data_store_id: row.try_get("dataStoreId").map_err(db)?,
                data_store_name: row.try_get("dataStoreName").map_err(db)?,
            })
        })
        .collect::<Result<Vec<Asset>, DbError>>()?;
    let ids: Vec<Uuid> = assets.iter().map(|asset| asset.id).collect();
    let reached = tables_reached(service, &ids, props).await?;
    assets.retain(|asset| reached.contains(&asset.id));
    Ok(assets)
}

/// `readEngines`: each store's collector engine, by its id.
async fn read_engines(pool: &PgPool, assets: &[Asset]) -> Result<HashMap<Uuid, String>, DbError> {
    let ids: Vec<Uuid> = assets.iter().filter_map(|a| a.data_store_id).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "kind" FROM "DataStore" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    rows.iter()
        .map(|row| {
            let kind: Option<String> = row.try_get("kind").map_err(db)?;
            Ok((
                row.try_get("_id").map_err(db)?,
                collector_engine_of_kind(kind.as_deref())
                    .unwrap_or_default()
                    .to_string(),
            ))
        })
        .collect()
}

/// `readChecks`: the checks of those tables.
async fn read_checks(
    pool: &PgPool,
    project_id: Uuid,
    assets: &[Asset],
) -> Result<Vec<ExistingCheck>, DbError> {
    if assets.is_empty() {
        return Ok(Vec::new());
    }
    let asset_ids: Vec<Uuid> = assets.iter().map(|asset| asset.id).collect();
    let rows = sqlx::query(
        r#"SELECT c."_id", c."name", c."dataAssetId", c."checkType", c."columnName",
                  c."segmentColumn", c."acceptedValues", c."formatPreset", c."pattern",
                  c."referenceTableKey", c."referenceColumnName", c."customSql",
                  c."samplePercent"::float8 AS "samplePercent", c."intervalInMinutes",
                  c."alertCondition", c."alertThreshold"::float8 AS "alertThreshold",
                  c."description", c."isEnabled",
                  (COALESCE(c."alertCondition", '') <> '' AND m."_id" IS NULL) AS "hasNoMonitor"
           FROM "DataCheck" c
           LEFT JOIN "Monitor" m ON m."_id" = c."monitorId" AND m."deletedAt" IS NULL
           WHERE c."projectId" = $1 AND c."dataAssetId" = ANY($2) AND c."deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&asset_ids)
    .bind(MAX_CHECKS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut checks = Vec::with_capacity(rows.len());
    for row in &rows {
        let text = |field: &str| -> Result<Value, DbError> {
            Ok(row
                .try_get::<Option<String>, _>(field)
                .map_err(db)?
                .map_or(Value::Null, Value::String))
        };
        let float = |field: &str| -> Result<Value, DbError> {
            Ok(row
                .try_get::<Option<f64>, _>(field)
                .map_err(db)?
                .map_or(Value::Null, json_number))
        };
        let mut fields = Map::new();
        for field in [
            "checkType",
            "columnName",
            "segmentColumn",
            "formatPreset",
            "pattern",
            "referenceTableKey",
            "referenceColumnName",
            "customSql",
            "alertCondition",
            "description",
        ] {
            fields.insert(field.to_string(), text(field)?);
        }
        let accepted: Option<Value> = row.try_get("acceptedValues").map_err(db)?;
        fields.insert(
            "acceptedValues".to_string(),
            accepted.unwrap_or(Value::Null),
        );
        fields.insert("samplePercent".to_string(), float("samplePercent")?);
        fields.insert("alertThreshold".to_string(), float("alertThreshold")?);
        let interval: Option<i32> = row.try_get("intervalInMinutes").map_err(db)?;
        fields.insert(
            "intervalInMinutes".to_string(),
            interval.map_or(Value::Null, Value::from),
        );
        let is_enabled: Option<bool> = row.try_get("isEnabled").map_err(db)?;
        fields.insert(
            "isEnabled".to_string(),
            is_enabled.map_or(Value::Null, Value::Bool),
        );
        checks.push(ExistingCheck {
            id: row.try_get("_id").map_err(db)?,
            name: row.try_get("name").map_err(db)?,
            data_asset_id: row.try_get("dataAssetId").map_err(db)?,
            has_no_monitor: row.try_get("hasNoMonitor").map_err(db)?,
            fields,
        });
    }
    Ok(checks)
}

/// `readChecksToPrune`: the checks a file made that the file no longer names, labelled with
/// their table: those of the tables that the caller reaches.
async fn read_checks_to_prune(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    kept: &HashSet<Uuid>,
    props: &InteractionProps,
) -> Result<Vec<(Uuid, String)>, DbError> {
    let rows = sqlx::query(
        r#"SELECT c."_id", c."name", c."dataAssetId", a."assetKey"
           FROM "DataCheck" c
           LEFT JOIN "DataAsset" a ON a."_id" = c."dataAssetId"
           WHERE c."projectId" = $1 AND c."isManagedByFile" = true AND c."deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_CHECKS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let tables = rows
        .iter()
        .map(|row| row.try_get("dataAssetId").map_err(db))
        .collect::<Result<Vec<Option<Uuid>>, DbError>>()?;
    let ids: HashSet<Uuid> = tables.iter().flatten().copied().collect();
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let reached = tables_reached(service, &ids, props).await?;
    let mut removed = Vec::new();
    for (row, table) in rows.iter().zip(tables) {
        let id: Uuid = row.try_get("_id").map_err(db)?;
        if kept.contains(&id) || table.is_some_and(|table| !reached.contains(&table)) {
            continue;
        }
        let name: Option<String> = row.try_get("name").map_err(db)?;
        let asset_key: Option<String> = row.try_get("assetKey").map_err(db)?;
        removed.push((
            id,
            format!(
                "{}: {}",
                asset_key.unwrap_or_default(),
                name.unwrap_or_default()
            ),
        ));
    }
    Ok(removed)
}

/// `markManagedByFile`: which of a project's checks came from a file - pruning touches nothing
/// else. Written without hooks.
async fn mark_managed_by_file(pool: &PgPool, check_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "DataCheck"
           SET "isManagedByFile" = true, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

/// The checks an apply saved, or found without their monitor, each with its name.
#[derive(Debug, Default)]
struct ToSetUp(Vec<(Uuid, String)>);

impl ToSetUp {
    /// Sets their alerts up, all together (`syncAlert`): a check saved stays saved when its alert
    /// cannot be set up - the build says so, and carries on.
    async fn set_up(
        self,
        setting_up: &SettingUp,
        request: &DataCheckApplyRequest<'_>,
        result: &mut DataCheckApplyResult,
    ) -> Result<(), DbError> {
        let kind = RecordKind::Check;
        let records: Vec<(Uuid, Uuid)> = self
            .0
            .iter()
            .map(|(id, _)| (request.project_id, *id))
            .collect();
        let became = setting_up.together(kind, &records, request.props).await?;
        for (id, why) in &became.failed {
            let name = self.0.iter().find(|(check, _)| check == id);
            let name = name.map(|(_, name)| name.as_str()).unwrap_or_default();
            result.warnings.push(format!(
                "{name}: saved, but its alert could not be set up: {why}"
            ));
        }
        result.warnings.extend(became.of_the_others(kind));
        Ok(())
    }
}

/// Writes what differs, as the caller. Each check written is added to `to_set_up`, also when a
/// later one is refused.
async fn write_checks(
    service: &PgService,
    pool: &PgPool,
    request: &DataCheckApplyRequest<'_>,
    creates: Vec<(&DataCheckManifestEntry, &Asset)>,
    updates: Vec<(&ExistingCheck, Map<String, Value>)>,
    to_set_up: &mut ToSetUp,
) -> Result<(), DbError> {
    let table = data_check_table()?;
    let set_up_here = || Map::from_iter([(SET_UP_BY_THE_CALLER.to_string(), Value::Bool(true))]);
    for (entry, asset) in creates {
        let mut data = to_check_fields(entry);
        for (column, value) in [
            ("name", entry.name.clone()),
            ("projectId", request.project_id.to_string()),
            ("dataAssetId", asset.id.to_string()),
        ] {
            data.insert(column.to_string(), Value::String(value));
        }
        let mut create = CreateBy::new(data, request.props.clone());
        create.misc_data_props = set_up_here();
        let created = service.create_with(table, create).await?;
        let id = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| DbError::Database("The check was created without an id.".to_string()))?;
        to_set_up.0.push((id, entry.name.clone()));
        mark_managed_by_file(pool, id).await?;
    }
    for (check, changes) in updates {
        let mut update = UpdateBy::by_id(check.id, changes, request.props.clone());
        update.misc_data_props = set_up_here();
        service.update_by(table, update).await?;
        let name = check.name.clone().unwrap_or_default();
        to_set_up.0.push((check.id, name));
        mark_managed_by_file(pool, check.id).await?;
    }
    Ok(())
}

/// `DataCheckApply.apply`, the alerts set up by `setting_up`.
pub async fn apply_data_checks(
    service: &PgService,
    pool: &PgPool,
    setting_up: &SettingUp,
    request: DataCheckApplyRequest<'_>,
) -> Result<DataCheckApplyResult, DbError> {
    let mut result = DataCheckApplyResult {
        is_dry_run: request.is_dry_run,
        ..DataCheckApplyResult::default()
    };
    let manifest = read_data_check_manifest(request.manifest);
    result.errors.extend(manifest.errors);
    if !result.errors.is_empty() {
        return Ok(result);
    }

    let assets = read_assets(
        service,
        pool,
        request.project_id,
        &manifest.checks,
        request.props,
    )
    .await?;
    let engines = read_engines(pool, &assets).await?;
    let checks = read_checks(pool, request.project_id, &assets).await?;

    let mut creates: Vec<(&DataCheckManifestEntry, &Asset)> = Vec::new();
    let mut updates: Vec<(&ExistingCheck, Map<String, Value>)> = Vec::new();
    let mut kept: HashSet<Uuid> = HashSet::new();
    let mut to_set_up = ToSetUp::default();

    for entry in &manifest.checks {
        let label = format!("{}: {}", entry.table, entry.name);
        let matching: Vec<&Asset> = assets
            .iter()
            .filter(|asset| asset.asset_key == entry.table)
            .filter(|asset| {
                entry
                    .database
                    .as_ref()
                    .is_none_or(|database| asset.data_store_name.as_ref() == Some(database))
            })
            .collect();
        let asset = match matching.as_slice() {
            [] => {
                let in_database = entry
                    .database
                    .as_ref()
                    .map(|database| format!(" in {database}"))
                    .unwrap_or_default();
                result.errors.push(format!(
                    "{label}: no watched table is called {}{in_database}.",
                    entry.table
                ));
                continue;
            }
            [asset] => *asset,
            _ => {
                result.errors.push(format!(
                    "{label}: more than one database has {}. Name one with \"database\".",
                    entry.table
                ));
                continue;
            }
        };
        let fields = to_check_fields(entry);
        let engine = asset
            .data_store_id
            .and_then(|id| engines.get(&id))
            .map(String::as_str)
            .unwrap_or_default();
        // A reference's table is judged by the save: it may be in another batch of the file.
        let reference_columns = |table_key: &str| {
            assets
                .iter()
                .find(|other| {
                    other.asset_key == table_key && other.data_store_id == asset.data_store_id
                })
                .map(|other| other.columns.clone())
        };
        if let Err(reason) = validate_data_check(
            &fields,
            &DataCheckTableFacts {
                engine,
                columns: &asset.columns,
                reference_columns: &reference_columns,
            },
        ) {
            result.errors.push(format!("{label}: {reason}"));
            continue;
        }
        let existing = checks.iter().find(|check| {
            check.name.as_deref() == Some(entry.name.as_str())
                && check.data_asset_id == Some(asset.id)
        });
        let Some(existing) = existing else {
            creates.push((entry, asset));
            result.created.push(label);
            continue;
        };
        kept.insert(existing.id);
        let changes = check_changes(&existing.fields, entry, &fields);
        if changes.is_empty() {
            result.unchanged.push(label);
            // The apply that made it could not set its alert up, or its monitor is deleted.
            if existing.has_no_monitor {
                to_set_up.0.push((existing.id, entry.name.clone()));
            }
        } else {
            updates.push((existing, changes.into_iter().collect()));
            result.updated.push(label);
        }
    }

    // Nothing is written unless everything can be.
    if !result.errors.is_empty() {
        result.created.clear();
        result.updated.clear();
        result.unchanged.clear();
        return Ok(result);
    }

    let to_remove = if request.should_prune {
        read_checks_to_prune(service, pool, request.project_id, &kept, request.props).await?
    } else {
        Vec::new()
    };
    result.removed = to_remove.iter().map(|(_, label)| label.clone()).collect();
    if request.is_dry_run {
        return Ok(result);
    }

    let written = write_checks(service, pool, &request, creates, updates, &mut to_set_up).await;
    // What was saved before a refusal stays saved, and so it has its alert.
    let set_up = to_set_up.set_up(setting_up, &request, &mut result).await;
    written?;
    set_up?;
    let table = data_check_table()?;
    for (id, _) in to_remove {
        service
            .delete_one_by_id(table, id, false, request.props)
            .await?;
    }
    Ok(result)
}

/// What `checks/apply` asks of its caller first (`OPERATE_PERMISSIONS`, `allowsApiKey`).
pub(crate) static CHECK_APPLY: &CallerGuard = &crate::security_data::DO_OPERATE_BY_KEY;

/// `POST /data-observability/checks/apply`: the body's `manifest` applied, or only judged with
/// `isDryRun`, with `shouldPrune` deleting what the file no longer names.
pub async fn post_check_apply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let params = HashMap::new();
    if let Some(refused) = CHECK_APPLY
        .refuse_caller_with_state(&state, &headers, &params, &body)
        .await
    {
        return refused;
    }
    let (Some(service), Some(pool)) = (state.hooked_service.clone(), state.store.pg_pool()) else {
        return CHECK_APPLY.unavailable_response();
    };
    let props = match headers.props() {
        Ok(props) => props,
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return crate::dashboards_integrations::map_db_error(DbError::BadData(
            "ProjectID not found.".to_string(),
        ))
        .into_response();
    };
    // Checks have OneUptime connect to their stores: held back from a trial without a card
    // (`ou_db_pg::trial_features`).
    if let Err(refused) = assert_may_use(
        state.trial_gate.as_ref(),
        Some(&project_id.to_string()),
        TrialHeldBackFeature::DataStores,
        props,
    )
    .await
    {
        return PlatformError::thrown(refused).into_response();
    }
    let request = DataCheckApplyRequest {
        project_id,
        manifest: body.get("manifest").and_then(Value::as_str),
        is_dry_run: body.get("isDryRun") == Some(&Value::Bool(true)),
        should_prune: body.get("shouldPrune") == Some(&Value::Bool(true)),
        props,
    };
    let setting_up = SettingUp::new(
        (*service).clone(),
        pool.clone(),
        Semaphore::from_backend(state.workspace_cache.as_valkey()),
    );
    match apply_data_checks(&service, pool, &setting_up, request).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => crate::dashboards_integrations::map_db_error(error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::check_manifest::read_data_check_manifest;
    use serde_json::json;

    fn entry(text: &str) -> DataCheckManifestEntry {
        let manifest = read_data_check_manifest(Some(text));
        manifest
            .checks
            .into_iter()
            .next()
            .unwrap_or_else(|| DataCheckManifestEntry {
                name: String::new(),
                table: String::new(),
                database: None,
                check_type: String::new(),
                column_name: None,
                segment_column: None,
                accepted_values: None,
                format_preset: None,
                pattern: None,
                reference_table_key: None,
                reference_column_name: None,
                custom_sql: None,
                sample_percent: None,
                interval_in_minutes: 0.0,
                alert_condition: None,
                alert_threshold: None,
                description: None,
                is_enabled: false,
            })
    }

    #[test]
    fn only_what_differs_is_a_change() {
        let entry = entry(
            "checks:\n  - name: A\n    table: public.orders\n    type: Format Mismatch Percent\n    column: email\n    format: Email\n    every: 15\n    sample_percent: 12.5\n    alert: { when: Above, threshold: 2 }\n",
        );
        let fields = to_check_fields(&entry);
        assert_eq!(fields["pattern"], json!("^[^@ ]+@[^@ ]+[.][^@ ]+$"));
        assert_eq!(fields["intervalInMinutes"], json!(15));
        assert_eq!(fields["samplePercent"], json!(12.5));
        assert_eq!(fields["acceptedValues"], Value::Null);
        let mut current = fields.clone();
        current.insert("samplePercent".to_string(), json!("12.50"));
        current.insert("alertThreshold".to_string(), json!(2.0));
        assert_eq!(check_changes(&current, &entry, &fields), Vec::new());
        current.insert("intervalInMinutes".to_string(), json!(60));
        current.insert("description".to_string(), json!("old"));
        current.insert("alertThreshold".to_string(), Value::Null);
        assert_eq!(
            check_changes(&current, &entry, &fields),
            vec![
                ("intervalInMinutes".to_string(), json!(15)),
                ("alertThreshold".to_string(), json!(2)),
                ("description".to_string(), Value::Null),
            ]
        );
        assert_eq!(stored_number(&json!(true)).map(f64::is_nan), Some(true));
        assert_eq!(stored_number(&json!("x")), None);
    }

    #[test]
    fn an_apply_answers_as_node_answers() -> Result<(), serde_json::Error> {
        let result = DataCheckApplyResult {
            is_dry_run: true,
            created: vec!["public.orders: A".to_string()],
            ..DataCheckApplyResult::default()
        };
        assert_eq!(
            serde_json::to_value(result)?,
            json!({
                "isDryRun": true,
                "created": ["public.orders: A"],
                "updated": [],
                "unchanged": [],
                "removed": [],
                "errors": [],
                "warnings": [],
            })
        );
        Ok(())
    }
}
