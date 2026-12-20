use super::*;
use crate::state::{CallerPrincipal, PlatformDomainState};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SsoCheckStatus};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgRow, PgService, PgServiceConfig, RbacEngine,
    SqlxPgExecutor, UserTenantAccessPermission, UserType,
};
use ou_model_hooks::state_order;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

// ============================================================================
// DashboardHeaderCountsAPI (`POST /dashboard/header-counts`) and
// DashboardHomeOverviewAPI (`POST /dashboard/home-overview`)
// ============================================================================

pub(super) const HOME_ATTENTION_LIST_LIMIT: usize = 5;
pub(super) const HOME_OVERVIEW_SIGNAL_GRACE_MS: u64 = 250;
pub(super) const DASHBOARD_LIMIT_PER_PROJECT: u32 = 10_000;
pub(super) const DATA_OBSERVABILITY_MAX_FAILED_STORES: u32 = 500;
pub(super) const DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS: u32 = 5_000;
pub(super) const DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS: i64 = 30 * 24 * 60 * 60;

pub(super) const HOME_OVERVIEW_PARTS: &[&str] = &[
    "activeIncidents",
    "activeAlerts",
    "notOperationalMonitors",
    "ongoingMaintenance",
    "slosNeedingAttention",
];
pub(super) const HOME_OVERVIEW_TOTALS: &[&str] = &["totalMonitors", "totalSlos"];
pub(super) const HOME_OVERVIEW_SIGNALS: &[&str] = &[
    "openSecurityCases",
    "pendingSecurityApprovals",
    "openDataSecurityIssues",
    "openDataObservabilityIssues",
    "unresolvedExceptions",
    "newAiInsights",
];

pub(super) const DATA_OBSERVABILITY_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
    "DataObservabilityViewer",
    "ReadDataAsset",
];

pub(super) const DATA_OBSERVABILITY_OBJECT_STORE_KINDS: &[&str] = &[
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

pub(super) const DATA_OBSERVABILITY_COUNTED_STORE_KINDS: &[&str] = &[
    "PostgreSQL",
    "MySQL",
    "SQL Server",
    "AWS Redshift Cluster",
    "Snowflake",
    "Google BigQuery Dataset",
    "ClickHouse",
    "Databricks",
    "Amazon Athena",
    "Oracle",
    "MongoDB",
    "Microsoft Dataverse",
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

pub(super) const DATA_OBSERVABILITY_FAILED_RUN_STATES: &[&str] = &["ABORT", "FAIL"];
pub(super) const DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS: &[&str] =
    &["Failing", "Could Not Run"];

pub(super) const DATA_ATTENTION_KIND_ORDER: &[&str] = &[
    "Collection Failed",
    "Pipeline Failed",
    "Pipeline Stopped",
    "Check Failing",
    "Reconciliation Drifted",
    "Data Product Late",
    "Table Late",
    "Pipeline Late",
    "Check Could Not Run",
    "Reconciliation Could Not Run",
];

/// A `PgService` over `pool` reading with the platform's secrets and RBAC.
pub(crate) fn dashboard_pg_service(pool: &sqlx::PgPool, state: &PlatformDomainState) -> PgService {
    let config = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        rbac: RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled),
        ..PgServiceConfig::default()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

pub(super) fn db_table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table: {name}")))
}

pub(crate) fn map_db_error(err: DbError) -> PlatformError {
    match err {
        DbError::BadData(msg)
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::ReauthenticationRequired { message: msg, .. }
        | DbError::Conflict(msg) => PlatformError::BadData(msg),
        DbError::NotAuthenticated(msg) => PlatformError::NotAuthenticated(msg),
        DbError::NotAuthorized(msg)
        | DbError::Forbidden(msg)
        | DbError::PaymentRequired(msg)
        | DbError::SsoRequired(msg) => PlatformError::NotAuthorized(msg),
        DbError::NotFound(msg) | DbError::TenantNotFound(msg) => PlatformError::NotFound(msg),
        DbError::TooManyRequests(msg)
        | DbError::Database(msg)
        | DbError::ServiceUnavailable(msg)
        | DbError::QueryTimeout(msg) => PlatformError::Internal(msg),
    }
}

pub(super) fn is_permission_refusal(err: &DbError) -> bool {
    matches!(
        err,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_)
            | DbError::NotAuthenticated(_)
    )
}

pub(super) fn json_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

pub(super) fn includes_value<S: AsRef<str>>(values: &[S]) -> Value {
    json!({
        "_type": "Includes",
        "value": values.iter().map(|v| Value::String(v.as_ref().to_string())).collect::<Vec<_>>()
    })
}

pub(super) fn has_data_observability_read(principal: &CallerPrincipal) -> bool {
    if principal.is_master_admin {
        return true;
    }
    DATA_OBSERVABILITY_READ_PERMISSIONS.iter().any(|perm| {
        principal.permissions.contains(*perm) && !principal.blocked_permissions.contains(*perm)
    })
}

pub(super) fn unique_caller_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let is_sso_awaited = |lower: &str| {
        props
            .tenant_access(lower)
            .is_some_and(|access| access.is_sso_sign_in_awaited)
    };
    if let Some(ref global) = props.user_global_access_permission {
        for pid in &global.project_ids {
            let trimmed = pid.trim();
            let lower = trimmed.to_ascii_lowercase();
            if !lower.is_empty() && !is_sso_awaited(&lower) && seen.insert(lower) {
                out.push(trimmed.to_string());
            }
        }
        // For master admins, global permissions carry exact accepted project memberships (#14496);
        // never widen from per-tenant entries.
        if props.is_master_admin {
            return out;
        }
    }
    for (pid, access) in &props.user_tenant_access_permission {
        if access.is_sso_sign_in_awaited {
            continue;
        }
        let trimmed = pid.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.is_empty() && seen.insert(lower) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub(super) fn row_id_of(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .unwrap_or_default()
}

pub(super) fn row_str<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub(super) fn row_timestamp(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    let raw = row.get(column)?;
    let text = match raw {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(super) fn is_store_connected(row: &PgRow) -> bool {
    let has_str = |col: &str| row_str(row, col).is_some();
    let has_id = |col: &str| !row_id_of(row, col).is_empty();
    let kind = row_str(row, "kind").unwrap_or_default();
    has_str("connectionString")
        || has_id("scanProbeId")
        || has_id("tableHealthDatabaseServerId")
        || (kind == "Google BigQuery Dataset" && has_id("cloudConnectionId"))
        || (DATA_OBSERVABILITY_OBJECT_STORE_KINDS.contains(&kind)
            && has_id("cloudConnectionId")
            && has_str("watchedPaths"))
}

/// Resolves created state IDs (`isCreatedState = true`) across `project_ids` for `state_table`.
pub(super) async fn resolve_created_state_ids(
    service: &PgService,
    state_table: &str,
    project_ids: &[String],
) -> Result<Option<Vec<String>>, DbError> {
    if project_ids.is_empty() {
        return Ok(None);
    }
    let table = db_table(state_table)?;
    let query = json_object([
        ("projectId", includes_value(project_ids)),
        ("isCreatedState", json!(true)),
    ]);
    let select = json_object([("_id", json!(true))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let ids = found
        .rows
        .iter()
        .map(|r| row_id_of(r, "_id"))
        .filter(|id| !id.is_empty())
        .collect();
    Ok(Some(ids))
}

/// Resolves unresolved state IDs (`ResolvedStateUtil.getUnresolvedStateIds`) for one project.
pub(super) async fn resolve_unresolved_state_ids(
    service: &PgService,
    state_table: &str,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table(state_table) else {
        return Err(DbError::Database(format!(
            "No state list definition for {state_table}"
        )));
    };
    let table = db_table(state_table)?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isCreatedState", json!(true)),
        ("isAcknowledgedState", json!(true)),
        ("isResolvedState", json!(true)),
        ("isArchived", json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let unresolved = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &rows, row) != Some("isResolvedState")
        })
        .map(|row| row.id)
        .collect();
    Ok(unresolved)
}

/// Resolves in-progress scheduled maintenance state IDs (`ScheduledMaintenanceStartUtil.getInProgressStateIds`).
pub(crate) async fn resolve_in_progress_maintenance_state_ids(
    service: &PgService,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table("ScheduledMaintenanceState") else {
        return Err(DbError::Database(
            "No state list definition for ScheduledMaintenanceState".to_string(),
        ));
    };
    let table = db_table("ScheduledMaintenanceState")?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isScheduledState", json!(true)),
        ("isOngoingState", json!(true)),
        ("isEndedState", json!(true)),
        ("isResolvedState", json!(true)),
        ("isArchived", json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let in_progress = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            if row.id.is_empty() {
                return false;
            }
            if row.has("isEndedState") || row.has("isResolvedState") {
                return false;
            }
            let reached = state_order::reached_built_in(definition, &rows, row);
            row.has("isOngoingState") || reached == Some("isOngoingState")
        })
        .map(|row| row.id)
        .collect();
    Ok(in_progress)
}

/// Resolves open security case status IDs (`SecurityCaseStatuses.getOpenStatusIds`), read with the caller's own permissions.
pub(super) async fn resolve_open_security_case_status_ids(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table("SecurityCaseStatus") else {
        return Err(DbError::Database(
            "No state list definition for SecurityCaseStatus".to_string(),
        ));
    };
    let table = db_table("SecurityCaseStatus")?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isArchived", json!(true)),
        ("isNewStatus", json!(true)),
        ("isAcknowledgedStatus", json!(true)),
        ("isContainedStatus", json!(true)),
        ("isClosedStatus", json!(true)),
    ]);
    let sort = json_object([("order", json!("ASC"))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let open = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isClosedStatus")
                && state_order::reached_built_in(definition, &rows, row) != Some("isClosedStatus")
        })
        .map(|row| row.id)
        .collect();
    Ok(open)
}

/// Runs a header count closure: permission refusals degrade cleanly to `0`, while
/// real database/internal errors propagate so failures are never silently masked as `0`.
pub(super) async fn count_or_zero_if_unauthorized<F, Fut>(loader: F) -> Result<u64, PlatformError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<u64, DbError>>,
{
    match loader().await {
        Ok(count) => Ok(count),
        Err(ref err) if is_permission_refusal(err) => Ok(0),
        Err(err) => Err(map_db_error(err)),
    }
}

pub(crate) async fn count_data_observability_attention(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<u64, DbError> {
    if !has_data_observability_read(principal) {
        return Err(DbError::NotAuthorized(
            "You do not have permission to read Data Observability.".to_string(),
        ));
    }
    let root = InteractionProps::root();
    let late_before = (now - ChronoDuration::seconds(1)).to_rfc3339();
    let now_iso = now.to_rfc3339();
    let retired_before =
        (now - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)).to_rfc3339();
    let retired_before_gt_or_null = (now
        - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)
        - ChronoDuration::milliseconds(1))
    .to_rfc3339();

    let stores_table = db_table("DataStore")?;
    let assets_table = db_table("DataAsset")?;
    let pipelines_table = db_table("DataPipeline")?;
    let checks_table = db_table("DataCheck")?;
    let products_table = db_table("DataProduct")?;
    let reconciliations_table = db_table("DataReconciliation")?;

    let reads_all_assets = principal.reads_every_record_of("DataAsset");
    let asset_props = if reads_all_assets { &root } else { props };
    let pipeline_props = if principal.reads_every_record_of("DataPipeline") {
        &root
    } else {
        props
    };
    let check_props = if principal.reads_every_record_of("DataCheck") {
        &root
    } else {
        props
    };

    let failed_stores_fut = async {
        let select = json_object([
            ("_id", json!(true)),
            ("kind", json!(true)),
            ("connectionString", json!(true)),
            ("scanProbeId", json!(true)),
            ("cloudConnectionId", json!(true)),
            ("watchedPaths", json!(true)),
            ("tableHealthDatabaseServerId", json!(true)),
        ]);
        let found = service
            .find_by(
                stores_table,
                json_object([
                    ("projectId", json!(project_id)),
                    ("isArchived", json!(false)),
                    ("isTableHealthEnabled", json!(true)),
                    ("tableHealthStatus", json!("Failed")),
                    (
                        "kind",
                        includes_value(DATA_OBSERVABILITY_COUNTED_STORE_KINDS),
                    ),
                ]),
                Some(&select),
                None,
                0,
                DATA_OBSERVABILITY_MAX_FAILED_STORES,
                &root,
                false,
            )
            .await?;
        let connected: Vec<String> = found
            .rows
            .iter()
            .filter(|row| is_store_connected(row))
            .map(|row| row_id_of(row, "_id"))
            .filter(|id| !id.is_empty())
            .collect();
        if reads_all_assets || connected.is_empty() {
            return Ok::<u64, DbError>(connected.len() as u64);
        }
        let mut visible = 0u64;
        for store_id in connected {
            let count = service
                .count_by(
                    assets_table,
                    json_object([
                        ("projectId", json!(project_id)),
                        ("dataStoreId", json!(store_id)),
                    ]),
                    None,
                    asset_props,
                    false,
                )
                .await?
                .count;
            if count > 0 {
                visible += 1;
            }
        }
        Ok(visible)
    };

    let late_tables_fut = service.count_by(
        assets_table,
        json_object([
            ("projectId", json!(project_id)),
            ("isDropped", json!(false)),
            (
                "lateAt",
                json!({ "_type": "LessThanOrEqual", "value": late_before }),
            ),
        ]),
        None,
        asset_props,
        false,
    );

    let failed_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "lastRunState",
                includes_value(DATA_OBSERVABILITY_FAILED_RUN_STATES),
            ),
            (
                "lastRunStartedAt",
                json!({ "_type": "GreaterThanOrNull", "value": retired_before_gt_or_null }),
            ),
            ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
        ]),
        None,
        pipeline_props,
        false,
    );

    let late_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "lateAt",
                json!({ "_type": "LessThanOrEqual", "value": now_iso }),
            ),
            (
                "lastRunStartedAt",
                json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
            ),
            (
                "lastRunState",
                json!({
                    "_type": "IncludesNoneOrNull",
                    "value": DATA_OBSERVABILITY_FAILED_RUN_STATES
                }),
            ),
            ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
        ]),
        None,
        pipeline_props,
        false,
    );

    let stopped_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "circuitBreakerStoppedAt",
                json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
            ),
        ]),
        None,
        pipeline_props,
        false,
    );

    let checks_fut = service.count_by(
        checks_table,
        json_object([
            ("projectId", json!(project_id)),
            ("dataReconciliationId", json!({ "_type": "IsNull" })),
            (
                "health",
                includes_value(DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS),
            ),
        ]),
        None,
        check_props,
        false,
    );

    let late_products_fut = service.count_by(
        products_table,
        json_object([("projectId", json!(project_id)), ("status", json!("Late"))]),
        None,
        &root,
        false,
    );

    let reconciliations_fut = service.count_by(
        reconciliations_table,
        json_object([
            ("projectId", json!(project_id)),
            ("status", includes_value(&["Drifted", "Failed"])),
        ]),
        None,
        &root,
        false,
    );

    let (
        failed_stores,
        late_tables,
        failed_pipelines,
        late_pipelines,
        stopped_pipelines,
        checks,
        late_products,
        reconciliations,
    ) = tokio::try_join!(
        failed_stores_fut,
        late_tables_fut,
        failed_pipelines_fut,
        late_pipelines_fut,
        stopped_pipelines_fut,
        checks_fut,
        late_products_fut,
        reconciliations_fut,
    )?;

    Ok(failed_stores
        + late_tables.count
        + failed_pipelines.count
        + late_pipelines.count
        + stopped_pipelines.count
        + checks.count
        + late_products.count
        + reconciliations.count)
}

#[derive(Debug)]
pub(super) struct DataAttentionCandidate {
    pub(super) kind: &'static str,
    pub(super) name: String,
    pub(super) where_text: Option<String>,
    pub(super) message: Option<String>,
    pub(super) overdue_by_seconds: i64,
    pub(super) since: Option<DateTime<Utc>>,
    pub(super) data_store_id: Option<String>,
    pub(super) data_asset_id: Option<String>,
    pub(super) data_pipeline_id: Option<String>,
    pub(super) data_check_id: Option<String>,
    pub(super) data_product_id: Option<String>,
    pub(super) data_reconciliation_id: Option<String>,
}

impl DataAttentionCandidate {
    pub(super) fn kind_rank(&self) -> usize {
        DATA_ATTENTION_KIND_ORDER
            .iter()
            .position(|k| *k == self.kind)
            .unwrap_or(DATA_ATTENTION_KIND_ORDER.len())
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "name": self.name,
            "where": self.where_text,
            "message": self.message,
            "overdueBySeconds": self.overdue_by_seconds,
            "since": self.since.map(|dt| dt.to_rfc3339()),
            "dataStoreId": self.data_store_id,
            "dataAssetId": self.data_asset_id,
            "dataPipelineId": self.data_pipeline_id,
            "dataCheckId": self.data_check_id,
            "dataProductId": self.data_product_id,
            "dataReconciliationId": self.data_reconciliation_id,
            "alert": Value::Null,
        })
    }
}

struct DataObservabilityAttentionRows {
    failed_stores: Vec<PgRow>,
    late_tables: Vec<PgRow>,
    failed_pipelines: Vec<PgRow>,
    late_pipelines: Vec<PgRow>,
    stopped_pipelines: Vec<PgRow>,
    checks: Vec<PgRow>,
    late_products: Vec<PgRow>,
    reconciliations: Vec<PgRow>,
}

#[allow(clippy::too_many_arguments)]
async fn fetch_data_observability_attention_rows(
    service: &PgService,
    project_id: &str,
    root: &InteractionProps,
    asset_props: &InteractionProps,
    pipeline_props: &InteractionProps,
    check_props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<DataObservabilityAttentionRows, DbError> {
    let late_before = (now - ChronoDuration::seconds(1)).to_rfc3339();
    let now_iso = now.to_rfc3339();
    let retired_before =
        (now - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)).to_rfc3339();
    let retired_before_gt_or_null = (now
        - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)
        - ChronoDuration::milliseconds(1))
    .to_rfc3339();

    let stores_table = db_table("DataStore")?;
    let assets_table = db_table("DataAsset")?;
    let pipelines_table = db_table("DataPipeline")?;
    let checks_table = db_table("DataCheck")?;
    let products_table = db_table("DataProduct")?;
    let reconciliations_table = db_table("DataReconciliation")?;

    let stores_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("kind", json!(true)),
        ("tableHealthMessage", json!(true)),
        ("tableHealthAttemptedAt", json!(true)),
        ("tableHealthCollectedAt", json!(true)),
        ("connectionString", json!(true)),
        ("scanProbeId", json!(true)),
        ("cloudConnectionId", json!(true)),
        ("watchedPaths", json!(true)),
        ("tableHealthDatabaseServerId", json!(true)),
    ]);
    let assets_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("assetKey", json!(true)),
        ("dataStoreId", json!(true)),
        ("dataStoreName", json!(true)),
        ("lastChangedAt", json!(true)),
        ("lateAt", json!(true)),
    ]);
    let assets_sort = json_object([("lateAt", json!("ASC"))]);
    let failed_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lastErrorMessage", json!(true)),
        ("lastFailureAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let late_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lateAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let stopped_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("circuitBreakerStoppedAt", json!(true)),
    ]);
    let checks_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("health", json!(true)),
        ("lastRunMessage", json!(true)),
        ("lastRunAt", json!(true)),
        ("dataAssetId", json!(true)),
        ("dataStoreId", json!(true)),
    ]);
    let products_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("statusChangedAt", json!(true)),
        ("dataAsOf", json!(true)),
    ]);
    let reconciliations_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("status", json!(true)),
        ("statusMessage", json!(true)),
        ("statusChangedAt", json!(true)),
        ("comparedAt", json!(true)),
    ]);

    let (
        failed_stores,
        late_tables,
        failed_pipelines,
        late_pipelines,
        stopped_pipelines,
        checks,
        late_products,
        reconciliations,
    ) = tokio::try_join!(
        service.find_by(
            stores_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isArchived", json!(false)),
                ("isTableHealthEnabled", json!(true)),
                ("tableHealthStatus", json!("Failed")),
                (
                    "kind",
                    includes_value(DATA_OBSERVABILITY_COUNTED_STORE_KINDS)
                ),
            ]),
            Some(&stores_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_FAILED_STORES,
            root,
            false,
        ),
        service.find_by(
            assets_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isDropped", json!(false)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": late_before })
                ),
            ]),
            Some(&assets_select),
            Some(&assets_sort),
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            asset_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lastRunState",
                    includes_value(DATA_OBSERVABILITY_FAILED_RUN_STATES)
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrNull", "value": retired_before_gt_or_null }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
            ]),
            Some(&failed_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": now_iso })
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
                (
                    "lastRunState",
                    json!({
                        "_type": "IncludesNoneOrNull",
                        "value": DATA_OBSERVABILITY_FAILED_RUN_STATES
                    }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
            ]),
            Some(&late_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "circuitBreakerStoppedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
            ]),
            Some(&stopped_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            checks_table,
            json_object([
                ("projectId", json!(project_id)),
                ("dataReconciliationId", json!({ "_type": "IsNull" })),
                (
                    "health",
                    includes_value(DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS)
                ),
            ]),
            Some(&checks_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            check_props,
            false,
        ),
        service.find_by(
            products_table,
            json_object([("projectId", json!(project_id)), ("status", json!("Late"))]),
            Some(&products_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            root,
            false,
        ),
        service.find_by(
            reconciliations_table,
            json_object([
                ("projectId", json!(project_id)),
                ("status", includes_value(&["Drifted", "Failed"])),
            ]),
            Some(&reconciliations_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            root,
            false,
        ),
    )?;

    Ok(DataObservabilityAttentionRows {
        failed_stores: failed_stores.rows,
        late_tables: late_tables.rows,
        failed_pipelines: failed_pipelines.rows,
        late_pipelines: late_pipelines.rows,
        stopped_pipelines: stopped_pipelines.rows,
        checks: checks.rows,
        late_products: late_products.rows,
        reconciliations: reconciliations.rows,
    })
}

async fn collect_data_observability_attention_candidates(
    service: &PgService,
    project_id: &str,
    reads_all_assets: bool,
    asset_props: &InteractionProps,
    rows: &DataObservabilityAttentionRows,
    now: DateTime<Utc>,
) -> Result<Vec<DataAttentionCandidate>, DbError> {
    let assets_table = db_table("DataAsset")?;
    let mut items: Vec<DataAttentionCandidate> = Vec::new();

    for row in &rows.failed_stores {
        if !is_store_connected(row) {
            continue;
        }
        let store_id = row_id_of(row, "_id");
        if store_id.is_empty() {
            continue;
        }
        if !reads_all_assets {
            let readable = service
                .count_by(
                    assets_table,
                    json_object([
                        ("projectId", json!(project_id)),
                        ("dataStoreId", json!(&store_id)),
                    ]),
                    None,
                    asset_props,
                    false,
                )
                .await?
                .count;
            if readable == 0 {
                continue;
            }
        }
        items.push(DataAttentionCandidate {
            kind: "Collection Failed",
            name: row_str(row, "name").unwrap_or("Data store").to_string(),
            where_text: row_str(row, "kind").map(str::to_string),
            message: row_str(row, "tableHealthMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "tableHealthAttemptedAt")
                .or_else(|| row_timestamp(row, "tableHealthCollectedAt")),
            data_store_id: Some(store_id),
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.failed_pipelines {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Failed",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: row_str(row, "lastErrorMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastFailureAt")
                .or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.stopped_pipelines {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Stopped",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "circuitBreakerStoppedAt"),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.checks {
        let id = row_id_of(row, "_id");
        let asset_id = row_id_of(row, "dataAssetId");
        let health = row_str(row, "health").unwrap_or_default();
        let kind = if health == "Could Not Run" {
            "Check Could Not Run"
        } else {
            "Check Failing"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Check").to_string(),
            where_text: None,
            message: row_str(row, "lastRunMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastRunAt"),
            data_store_id: None,
            data_asset_id: (!asset_id.is_empty()).then_some(asset_id),
            data_pipeline_id: None,
            data_check_id: (!id.is_empty()).then_some(id),
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.reconciliations {
        let id = row_id_of(row, "_id");
        let status = row_str(row, "status").unwrap_or_default();
        let kind = if status == "Failed" {
            "Reconciliation Could Not Run"
        } else {
            "Reconciliation Drifted"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Reconciliation").to_string(),
            where_text: None,
            message: row_str(row, "statusMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt")
                .or_else(|| row_timestamp(row, "comparedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: (!id.is_empty()).then_some(id),
        });
    }

    for row in &rows.late_products {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Data Product Late",
            name: row_str(row, "name").unwrap_or("Data product").to_string(),
            where_text: None,
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt").or_else(|| row_timestamp(row, "dataAsOf")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: (!id.is_empty()).then_some(id),
            data_reconciliation_id: None,
        });
    }

    for row in &rows.late_tables {
        let id = row_id_of(row, "_id");
        let store_id = row_id_of(row, "dataStoreId");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Table Late",
            name: row_str(row, "name")
                .or_else(|| row_str(row, "assetKey"))
                .unwrap_or("Table")
                .to_string(),
            where_text: row_str(row, "dataStoreName").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: row_timestamp(row, "lastChangedAt").or(late_at),
            data_store_id: (!store_id.is_empty()).then_some(store_id),
            data_asset_id: (!id.is_empty()).then_some(id),
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.late_pipelines {
        let id = row_id_of(row, "_id");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Pipeline Late",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: late_at.or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    Ok(items)
}

pub(super) async fn read_data_observability_attention_items(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<(Vec<Value>, u64), DbError> {
    if !has_data_observability_read(principal) {
        return Err(DbError::NotAuthorized(
            "You do not have permission to read Data Observability.".to_string(),
        ));
    }
    let root = InteractionProps::root();
    let reads_all_assets = principal.reads_every_record_of("DataAsset");
    let asset_props = if reads_all_assets { &root } else { props };
    let pipeline_props = if principal.reads_every_record_of("DataPipeline") {
        &root
    } else {
        props
    };
    let check_props = if principal.reads_every_record_of("DataCheck") {
        &root
    } else {
        props
    };

    let rows = fetch_data_observability_attention_rows(
        service,
        project_id,
        &root,
        asset_props,
        pipeline_props,
        check_props,
        now,
    )
    .await?;

    let mut items = collect_data_observability_attention_candidates(
        service,
        project_id,
        reads_all_assets,
        asset_props,
        &rows,
        now,
    )
    .await?;

    items.sort_by(|a, b| {
        a.kind_rank()
            .cmp(&b.kind_rank())
            .then_with(|| b.overdue_by_seconds.cmp(&a.overdue_by_seconds))
            .then_with(|| match (a.since, b.since) {
                (Some(sa), Some(sb)) => sa.cmp(&sb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.name.cmp(&b.name))
    });

    let count = items.len() as u64;
    let top = items
        .into_iter()
        .take(HOME_ATTENTION_LIST_LIMIT)
        .map(|item| item.to_json())
        .collect();
    Ok((top, count))
}

/// Hydrates per-project permissions across every project the caller belongs to
/// when a single-tenant request (such as `Header.tsx`'s `POST /dashboard/header-counts`,
/// which carries `tenantid` without `is-multi-tenant-query`) needs multi-tenant counts.
///
/// Mirrors Node's `TenantPermission.addTenantScopeToQuery`, which loads each
/// project's permissions on demand for every project in
/// `userGlobalAccessPermission.projectIds` (skipping blocked projects and projects
/// awaiting SSO sign-in).
pub(super) async fn hydrate_multi_tenant_permissions(
    pool: &sqlx::PgPool,
    state: &PlatformDomainState,
    headers: &HeaderMap,
    multi_tenant_props: &mut InteractionProps,
) -> Result<(), PlatformError> {
    if !matches!(
        multi_tenant_props.user_type,
        UserType::User | UserType::MasterAdmin
    ) || multi_tenant_props.api_key_name.is_some()
    {
        return Ok(());
    }
    let Some(user_id) = multi_tenant_props.user_id.clone() else {
        return Ok(());
    };

    let mut candidate_project_ids: Vec<String> = multi_tenant_props
        .user_global_access_permission
        .as_ref()
        .map(|global| global.project_ids.clone())
        .unwrap_or_default();

    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(state.config.encryption_secret.clone()),
            previous_encryption_secret: state.config.previous_encryption_secret.clone(),
            billing_enabled: state.config.is_billing_enabled,
            ..Default::default()
        },
        state.config.token_signing_key.clone(),
    );

    if candidate_project_ids.is_empty() {
        let global = resolver
            .get_user_global_permissions(&user_id)
            .await
            .map_err(map_db_error)?;
        if !global.project_ids.is_empty() || multi_tenant_props.is_master_admin {
            candidate_project_ids = global.project_ids.clone();
            multi_tenant_props.user_global_access_permission = Some(global);
        }
    }

    for pid in candidate_project_ids {
        let key = pid.trim().to_ascii_lowercase();
        if key.is_empty()
            || multi_tenant_props
                .user_tenant_access_permission
                .contains_key(&key)
        {
            continue;
        }
        let Some(project) = resolver.get_project(&pid).await.map_err(map_db_error)? else {
            continue;
        };
        if project.is_blocked && !multi_tenant_props.is_master_admin {
            continue;
        }
        if project.requires_sso {
            let sso = resolver
                .check_project_sso(&user_id, &pid, headers)
                .await
                .map_err(map_db_error)?;
            if sso == SsoCheckStatus::Awaited {
                multi_tenant_props.user_tenant_access_permission.insert(
                    key,
                    UserTenantAccessPermission {
                        permissions: Vec::new(),
                        is_sso_sign_in_awaited: true,
                    },
                );
                continue;
            }
        }
        if let Some(tenant_perms) = resolver
            .get_user_tenant_permissions(&user_id, &pid)
            .await
            .map_err(map_db_error)?
        {
            multi_tenant_props
                .user_tenant_access_permission
                .insert(key, tenant_perms);
        }
    }

    Ok(())
}

struct HeaderCountFlags {
    include_security_events: bool,
    include_data_security: bool,
    include_data_observability: bool,
    include_exceptions: bool,
    include_ai_insights: bool,
}

async fn count_multi_tenant_header_badges(
    service: &PgService,
    props: &InteractionProps,
    multi_tenant_props: &InteractionProps,
) -> Result<(u64, u64, u64, u64, u64), PlatformError> {
    let caller_project_ids = unique_caller_project_ids(multi_tenant_props);
    let (created_incident_state_ids, created_alert_state_ids) = tokio::try_join!(
        resolve_created_state_ids(service, "IncidentState", &caller_project_ids),
        resolve_created_state_ids(service, "AlertState", &caller_project_ids),
    )
    .map_err(map_db_error)?;

    let incidents_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_incident_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentIncidentStateId", includes_value(ids))]),
            None => json_object([("currentIncidentState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("Incident")?,
                query,
                None,
                multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let alerts_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_alert_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentAlertStateId", includes_value(ids))]),
            None => json_object([("currentAlertState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(db_table("Alert")?, query, None, multi_tenant_props, false)
            .await?
            .count)
    });

    let alert_episodes_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_alert_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentAlertStateId", includes_value(ids))]),
            None => json_object([("currentAlertState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("AlertEpisode")?,
                query,
                None,
                multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let incident_episodes_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_incident_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentIncidentStateId", includes_value(ids))]),
            None => json_object([("currentIncidentState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("IncidentEpisode")?,
                query,
                None,
                multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let invitations_fut = count_or_zero_if_unauthorized(|| async {
        let Some(ref user_id) = props.user_id else {
            return Ok(0);
        };
        let query = json_object([
            ("userId", json!(user_id)),
            ("hasAcceptedInvitation", json!(false)),
        ]);
        Ok(service
            .count_by(
                db_table("TeamMember")?,
                query,
                None,
                multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    tokio::try_join!(
        incidents_fut,
        alerts_fut,
        alert_episodes_fut,
        incident_episodes_fut,
        invitations_fut,
    )
}

async fn count_project_header_badges(
    service: &PgService,
    state: &PlatformDomainState,
    active_project: Option<&str>,
    project_props: &InteractionProps,
    principal: &CallerPrincipal,
    flags: &HeaderCountFlags,
) -> Result<(u64, u64, u64, u64, u64, u64), PlatformError> {
    let security_cases_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_security_events) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let open_ids =
                resolve_open_security_case_status_ids(service, pid, project_props).await?;
            if open_ids.is_empty() {
                return Ok(0);
            }
            let query = json_object([
                ("projectId", json!(pid)),
                ("securityCaseStatusId", includes_value(&open_ids)),
            ]);
            Ok(service
                .count_by(db_table("SecurityCase")?, query, None, project_props, false)
                .await?
                .count)
        })
        .await
    };

    let security_approvals_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_security_events) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("status", json!("Waiting for Approval")),
            ]);
            Ok(service
                .count_by(
                    db_table("SecurityPlaybookRun")?,
                    query,
                    None,
                    project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let data_security_issues_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_data_security) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([("projectId", json!(pid)), ("status", json!("Open"))]);
            Ok(service
                .count_by(
                    db_table("DataSecurityIssue")?,
                    query,
                    None,
                    project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let data_observability_issues_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_data_observability) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            count_data_observability_attention(
                service,
                pid,
                project_props,
                principal,
                state.config.now(),
            )
            .await
        })
        .await
    };

    let unresolved_exceptions_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_exceptions) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("isResolved", json!(false)),
                ("isArchived", json!(false)),
                (
                    "mergedIntoTelemetryExceptionId",
                    json!({ "_type": "IsNull" }),
                ),
            ]);
            Ok(service
                .count_by(
                    db_table("TelemetryException")?,
                    query,
                    None,
                    project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let ai_insights_fut = async {
        let Some(pid) = active_project.filter(|_| flags.include_ai_insights) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("status", includes_value(&["ActionRequired", "Detected"])),
            ]);
            Ok(service
                .count_by(db_table("AIInsight")?, query, None, project_props, false)
                .await?
                .count)
        })
        .await
    };

    tokio::try_join!(
        security_cases_fut,
        security_approvals_fut,
        data_security_issues_fut,
        data_observability_issues_fut,
        unresolved_exceptions_fut,
        ai_insights_fut,
    )
}

pub(super) async fn dashboard_header_counts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let principal = headers.require_principal()?;
    let props = headers.props()?.clone();
    let req_obj = parse_optional_json_object(&body)?;

    let flags = HeaderCountFlags {
        include_security_events: req_obj.get("includeSecurityEvents") == Some(&Value::Bool(true)),
        include_data_security: req_obj.get("includeDataSecurity") == Some(&Value::Bool(true)),
        include_data_observability: req_obj.get("includeDataObservability")
            == Some(&Value::Bool(true)),
        include_exceptions: req_obj.get("includeExceptions") == Some(&Value::Bool(true)),
        include_ai_insights: req_obj.get("includeAiInsights") == Some(&Value::Bool(true)),
    };

    let project_id = props.normalized_tenant_id();
    let has_project_access = project_id.as_deref().is_some_and(|pid| {
        props.is_master_admin
            || props.user_type == UserType::Api
            || props
                .tenant_access(pid)
                .is_some_and(|access| !access.is_sso_sign_in_awaited)
    });

    let Some(pool) = state.store.pg_pool() else {
        let security_cases_count = if has_project_access && flags.include_security_events {
            if let Some(ref pid) = project_id {
                state.store.list_security_cases(pid).await?.len() as u64
            } else {
                0
            }
        } else {
            0
        };
        return Ok(Json(json!({
            "incidentsCount": 0,
            "alertsCount": 0,
            "alertEpisodesCount": 0,
            "incidentEpisodesCount": 0,
            "invitationsCount": 0,
            "securityCasesCount": security_cases_count,
            "securityApprovalsCount": 0,
            "dataSecurityIssuesCount": 0,
            "dataObservabilityIssuesCount": 0,
            "unresolvedExceptionsCount": 0,
            "aiInsightsCount": 0,
        })));
    };

    let service = dashboard_pg_service(pool, &state);
    let mut multi_tenant_props = props.clone();
    multi_tenant_props.tenant_id = None;
    multi_tenant_props.is_multi_tenant_request = true;
    multi_tenant_props.is_root = false;
    hydrate_multi_tenant_permissions(pool, &state, &headers, &mut multi_tenant_props).await?;

    let mut project_props = props.clone();
    project_props.is_multi_tenant_request = false;
    project_props.is_root = false;

    let active_project = has_project_access
        .then_some(project_id.as_deref())
        .flatten();

    let (
        (
            incidents_count,
            alerts_count,
            alert_episodes_count,
            incident_episodes_count,
            invitations_count,
        ),
        (
            security_cases_count,
            security_approvals_count,
            data_security_issues_count,
            data_observability_issues_count,
            unresolved_exceptions_count,
            ai_insights_count,
        ),
    ) = tokio::try_join!(
        count_multi_tenant_header_badges(&service, &props, &multi_tenant_props),
        count_project_header_badges(
            &service,
            &state,
            active_project,
            &project_props,
            &principal,
            &flags,
        ),
    )?;

    Ok(Json(json!({
        "incidentsCount": incidents_count,
        "alertsCount": alerts_count,
        "alertEpisodesCount": alert_episodes_count,
        "incidentEpisodesCount": incident_episodes_count,
        "invitationsCount": invitations_count,
        "securityCasesCount": security_cases_count,
        "securityApprovalsCount": security_approvals_count,
        "dataSecurityIssuesCount": data_security_issues_count,
        "dataObservabilityIssuesCount": data_observability_issues_count,
        "unresolvedExceptionsCount": unresolved_exceptions_count,
        "aiInsightsCount": ai_insights_count,
    })))
}
