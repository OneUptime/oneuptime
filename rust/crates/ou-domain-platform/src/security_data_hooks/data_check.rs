//! `DataCheckService`'s create and update hooks (Node's `DataCheckService.ts` at `9d77202ce4e`).
//!
//! Every check is validated against the table's catalog as it is saved - its column, its
//! segment column and the table it refers to must be ones the collection saw - and runs at the
//! store's next collection once saved or changed. A dbt test's check is made and kept by its
//! project's uploaded artifacts: a person turns it off or on, and sets its alert, and nothing
//! else. A check that reads one side of a reconciliation is made and kept by the reconciliation:
//! nobody changes it but through it. (A delete's refusal of a reconciliation's check is
//! `ou-domain-core`'s.)

use super::common::SecurityDataHookDeps;
use crate::data_observability::check_rules::{
    apply_format_preset, read_data_asset_column_names, validate_data_check, DataCheckTableFacts,
};
use crate::data_observability::js::is_falsy;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::data_check_health::{refresh_checks, DataCheckHealth, DBT_TEST_CHECK_TYPE};
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The table a check reads, under both of its names.
const DATA_ASSET_KEYS: [&str; 2] = ["dataAssetId", "dataAsset"];

/// What a person may change of a dbt test's check.
const DBT_TEST_EDITABLE_FIELDS: [&str; 3] = ["isEnabled", "alertCondition", "alertThreshold"];

/// Why a person may not make or change a dbt test's check.
pub const DBT_TEST_REFUSAL: &str = "A dbt test is defined in your dbt project and comes from its artifacts: here it is only turned off or on, and alerted on.";

/// Why a person may not change a reconciliation's check.
pub const RECONCILIATION_REFUSAL: &str = "This check reads one side of a reconciliation, which keeps it: change or delete it from the reconciliation, under Reconciliations.";

/// The fields of a check whose change moves how it stands.
const HEALTH_FIELDS: [&str; 3] = ["isEnabled", "monitorId", "monitor"];

/// The fields of a check that decide what it runs.
const RUN_FIELDS: [&str; 13] = [
    "checkType",
    "columnName",
    "segmentColumn",
    "acceptedValues",
    "pattern",
    "referenceTableKey",
    "referenceColumnName",
    "customSql",
    "formatPreset",
    "samplePercent",
    "intervalInMinutes",
    "alertCondition",
    "alertThreshold",
];

/// `DataCheckService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataCheckHooks {
    deps: SecurityDataHookDeps,
}

impl DataCheckHooks {
    /// The hooks, refreshing how a check stands in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

fn select(fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .map(|field| ((*field).to_string(), Value::Bool(true)))
        .collect()
}

fn is_dbt_test(data: &PgRow) -> bool {
    data.get("checkType").and_then(Value::as_str) == Some(DBT_TEST_CHECK_TYPE)
}

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn root() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table: {name}")))
}

/// `readAsset`: the table a check reads, in its project.
async fn read_asset(
    ctx: &HookContext<'_>,
    data_asset_id: Option<String>,
    project_id: Option<String>,
) -> Result<PgRow, DbError> {
    let (Some(data_asset_id), Some(project_id)) = (data_asset_id, project_id) else {
        return Err(DbError::BadData(
            "A check needs the table it reads.".to_string(),
        ));
    };
    let query = Map::from_iter([
        ("_id".to_string(), Value::String(data_asset_id)),
        ("projectId".to_string(), Value::String(project_id)),
    ]);
    let found = ctx
        .service
        .find_by(
            table("DataAsset")?,
            query,
            Some(&select(&["_id", "dataStoreId", "columns", "isDropped"])),
            None,
            0,
            1,
            &root(),
            false,
        )
        .await?;
    match found.rows.into_iter().next() {
        Some(asset)
            if asset.get("_id").and_then(relation_id::read).is_some()
                && asset
                    .get("dataStoreId")
                    .and_then(relation_id::read)
                    .is_some() =>
        {
            Ok(asset)
        }
        _ => Err(DbError::BadData("The table was not found.".to_string())),
    }
}

/// `validate`: the check against its table's catalog, its store's engine and the table it
/// refers to.
async fn validate(ctx: &HookContext<'_>, draft: &PgRow, asset: &PgRow) -> Result<(), DbError> {
    let store_id = asset
        .get("dataStoreId")
        .and_then(relation_id::read)
        .unwrap_or_default();
    let stores = ctx
        .service
        .find_by(
            table("DataStore")?,
            Map::from_iter([("_id".to_string(), Value::String(store_id.clone()))]),
            Some(&select(&["_id", "kind"])),
            None,
            0,
            1,
            &root(),
            false,
        )
        .await?;
    let kind = stores
        .rows
        .first()
        .and_then(|store| store.get("kind"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let engine = collector_engine_of_kind(kind.as_deref()).unwrap_or_default();
    let mut referenced: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(table_key) = draft.get("referenceTableKey").filter(|v| !is_falsy(v)) {
        let others = ctx
            .service
            .find_by(
                table("DataAsset")?,
                Map::from_iter([
                    ("dataStoreId".to_string(), Value::String(store_id)),
                    ("assetKey".to_string(), table_key.clone()),
                ]),
                Some(&select(&["_id", "schemaName", "name", "columns"])),
                None,
                0,
                1,
                &root(),
                false,
            )
            .await?;
        for other in others.rows {
            let text = |field: &str| {
                other
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let (schema, name) = (text("schemaName"), text("name"));
            let key = if schema.is_empty() {
                name
            } else {
                format!("{schema}.{name}")
            };
            referenced.insert(key, read_data_asset_column_names(other.get("columns")));
        }
    }
    let columns = read_data_asset_column_names(asset.get("columns"));
    let reference_columns = |key: &str| referenced.get(key).cloned();
    validate_data_check(
        draft,
        &DataCheckTableFacts {
            engine,
            columns: &columns,
            reference_columns: &reference_columns,
        },
    )
    .map_err(DbError::BadData)
}

fn changes_run(data: &PgRow) -> bool {
    RUN_FIELDS.iter().any(|field| data.contains_key(*field))
}

#[async_trait]
impl ModelHooks for DataCheckHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_dbt_test(&create_by.data) && !create_by.props.is_root {
            return Err(DbError::BadData(DBT_TEST_REFUSAL.to_string()));
        }
        // The table under either of its names - the two must agree - kept in the id column for
        // the saved row: the table checked is the table stored.
        let data_asset_id =
            relation_id::read_into_id_column(&mut create_by.data, &DATA_ASSET_KEYS, "Data Asset")?;
        let project_id = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| create_by.data.get("projectId").and_then(relation_id::read));
        let asset = read_asset(&ctx, data_asset_id, project_id).await?;
        apply_format_preset(&mut create_by.data);
        validate(&ctx, &create_by.data, &asset).await?;
        let data = &mut create_by.data;
        if let Some(store_id) = asset.get("dataStoreId").and_then(relation_id::read) {
            data.insert("dataStoreId".to_string(), Value::String(store_id));
        }
        data.insert("nextRunAt".to_string(), Value::String(now_text()));
        // How it stands before its first run: waiting, or off when made turned off.
        let health = if data.get("isEnabled") == Some(&Value::Bool(false)) {
            DataCheckHealth::Off
        } else {
            DataCheckHealth::Waiting
        };
        data.insert(
            "health".to_string(),
            Value::String(health.as_str().to_string()),
        );
        data.insert("healthRank".to_string(), Value::from(health.rank()));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        apply_format_preset(&mut update_by.data);
        let is_person = !update_by.props.is_root;
        if is_person && is_dbt_test(&update_by.data) {
            return Err(DbError::BadData(DBT_TEST_REFUSAL.to_string()));
        }
        let changes_dbt_test_definition = is_person
            && update_by
                .data
                .keys()
                .any(|field| !DBT_TEST_EDITABLE_FIELDS.contains(&field.as_str()));
        let changes_run = changes_run(&update_by.data);
        // A person's update is judged on its checks whatever it changes; OneUptime's only when
        // it changes what a check runs.
        if !is_person && !changes_run {
            return Ok(OnUpdate::new(update_by));
        }
        let checks = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&[
                    "projectId",
                    "dataAssetId",
                    "dataReconciliationId",
                    "checkType",
                    "columnName",
                    "segmentColumn",
                    "acceptedValues",
                    "pattern",
                    "referenceTableKey",
                    "referenceColumnName",
                    "customSql",
                    "samplePercent",
                    "intervalInMinutes",
                    "alertCondition",
                    "alertThreshold",
                ]),
            )
            .await?;
        if is_person
            && checks.iter().any(|check| {
                check
                    .get("dataReconciliationId")
                    .and_then(relation_id::read)
                    .is_some()
            })
        {
            return Err(DbError::BadData(RECONCILIATION_REFUSAL.to_string()));
        }
        if changes_dbt_test_definition && checks.iter().any(is_dbt_test) {
            return Err(DbError::BadData(DBT_TEST_REFUSAL.to_string()));
        }
        if !changes_run {
            return Ok(OnUpdate::new(update_by));
        }
        for check in &checks {
            let asset = read_asset(
                &ctx,
                check.get("dataAssetId").and_then(relation_id::read),
                check.get("projectId").and_then(relation_id::read),
            )
            .await?;
            let mut merged = check.clone();
            for (field, value) in &update_by.data {
                merged.insert(field.clone(), value.clone());
            }
            validate(&ctx, &merged, &asset).await?;
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A changed check runs again at the store's next collection: written once the change has
    /// passed every permission check, as `nextRunAt` is OneUptime's.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if changes_run(&update_by.data) {
            update_by
                .data
                .insert("nextRunAt".to_string(), Value::String(now_text()));
        }
        Ok(())
    }

    /// A check turned on or off, or whose alert was set up or taken away, stands differently
    /// now. Never a reason the change fails.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        if HEALTH_FIELDS.iter().any(|field| data.contains_key(*field)) {
            if let Some(pool) = &self.deps.postgres {
                refresh_checks(pool, updated_ids, None).await;
            }
        }
        Ok(())
    }
}
