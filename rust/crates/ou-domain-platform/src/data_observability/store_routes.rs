//! Data Observability's routes about its databases: the lists of them, connecting one, its
//! settings and what is done to it, and running a check now (the store, check, reconciliation
//! and data product badge routes of Node's `DataObservabilityAPI.ts`, at `9d77202ce4e`).
//!
//! Each asks first what Node asked of its caller - signed in, of the project, holding one of the
//! product's permissions for the kind of route it is (and label-scoped through `PgService` where
//! required) - with [`crate::caller_guard::CallerGuard`]; a change, or an action, is refused while
//! the server has switched Data Observability off, and a read is not.

use crate::caller_guard::{CallerGuard, STORE_UNAVAILABLE};
use crate::dashboards_integrations::count_data_observability_attention;
use crate::data_observability::alert_explanation::{assert_can_read_alert, read_alert_explanation};
use crate::data_observability::alert_feedback::{record_feedback, AlertFeedback};
use crate::data_observability::attention::health_of_checks;
use crate::data_observability::check_ingest::IngestStore;
use crate::data_observability::circuit_breaker::{
    switched_off_answer, CircuitBreaker, CircuitBreakerRequest,
};
use crate::data_observability::collection::{
    queue_collections, DueStoreCollection, OBJECT_STORE_KINDS,
};
use crate::data_observability::database_agent_state::list_database_agents;
use crate::data_observability::issue_dismissals::{dismiss, issues_named, restore};
use crate::data_observability::metric_rows::{ClickHouseMetricRowsWriter, MetricRowsWriter};
use crate::data_observability::overview::{issues, overview, quality, IssuesRequest};
use crate::data_observability::product_badge::render_data_product_badge;
use crate::data_observability::read_scope::{
    any_of, assert_can_change_check, assert_can_read_table, db, iso, query, row, table,
    DatabaseReach, DatabaseUse, ReadScope, CHECK_NOT_FOUND,
};
use crate::data_observability::set_up_on_save::{RecordKind, SettingUp};
use crate::data_observability::store_settings::{StoreDesk, DATABASE_NOT_FOUND};
use crate::data_observability::stores::{
    source_suggestions, storage_paths, store_summaries, Collector, StoreSummary,
};
use crate::data_observability::table_answer::answer_about_tables;
use crate::data_observability::table_health::TableHealthSnapshot;
use crate::data_observability::table_health_ingest::{
    record_snapshot, IngestContext, NoWatchedTableLimit,
};
use crate::data_observability::table_reads::{
    late_tables_of_ai_apps, spend_summary, table_dashboards, table_errors, table_sensitivity,
};
use crate::data_observability::watched_tables::{stop_judging_tables, WatchedTableLimit};
use crate::security_data::{DO_CONNECT, DO_OPERATE, DO_OPERATE_BY_KEY, DO_READ, DO_READ_BY_KEY};
use crate::security_data_hooks::data_store::normalized_watched_paths;
use crate::served_route::{failed, route, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_crypto::{read_stored_value, timing_safe_equal};
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::trial_features::TrialHeldBackFeature;
use ou_db_pg::{DbError, PgRow, UpdateBy};
use ou_monitor::probe_extras::{pending_work_feature, ProbePendingWorkHints};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The most BI tools a lineage map offers (`MAX_DATA_LINEAGE_MAP_BI_TOOLS`).
const MAX_BI_TOOLS: i64 = 100;
/// The most checks one health request names.
const MAX_CHECK_HEALTH_IDS: usize = 200;

type SharedState = Arc<PlatformDomainState>;

impl Call {
    fn scope(&self) -> Result<ReadScope<'_>, DbError> {
        ReadScope::of(&self.service, self.project_id, &self.props, &self.principal)
    }

    /// The databases the caller reaches.
    fn databases(&self) -> DatabaseReach<'_> {
        DatabaseReach::of(&self.service, self.project_id, &self.props, &self.principal)
    }

    fn desk(&self) -> StoreDesk<'_> {
        StoreDesk {
            service: &self.service,
            pool: &self.pool,
            project_id: self.project_id,
            props: &self.props,
            databases: self.databases(),
            secrets: (&self.secrets.0, self.secrets.1.as_deref()),
            now: self.now,
        }
    }

    /// The store of the path, with who reads it (`readStore`), when the caller reaches it to have
    /// it watched or collected.
    async fn store(&self) -> Result<(Uuid, Collector), DbError> {
        const NOT_FOUND: &str = "Data store not found.";
        let id = self.path_id(NOT_FOUND)?;
        if !self.databases().reaches(id, DatabaseUse::Operate).await? {
            return Err(DbError::BadData(NOT_FOUND.to_string()));
        }
        let kinds: Vec<String> = DATA_OBSERVABILITY_KINDS
            .iter()
            .chain(OBJECT_STORE_KINDS.iter())
            .map(|kind| (*kind).to_string())
            .collect();
        let found: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "tableHealthDatabaseServerId", "scanProbeId" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "kind" = ANY($3)
                 AND "tableHealthRemovedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(&kinds)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        found
            .map(|(server, probe)| (id, Collector::of(server, probe)))
            .ok_or_else(|| DbError::BadData(NOT_FOUND.to_string()))
    }

    /// Makes these stores due now, queues collection for those OneUptime's workers read, and
    /// notifies any custom probe whose stores were made due so it starts at its next heartbeat
    /// instead of waiting for its 5-minute fallback poll.
    async fn collect_stores(&self, stores: &[Uuid]) -> Result<(), DbError> {
        let due: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = $3, "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
               RETURNING "_id", "tableHealthDatabaseServerId", "scanProbeId""#,
        )
        .bind(stores)
        .bind(self.project_id)
        .bind(self.now)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut here = Vec::new();
        let mut probes = BTreeSet::new();
        for (data_store_id, server, probe) in due {
            match Collector::of(server, probe) {
                Collector::OneUptime => here.push(DueStoreCollection {
                    project_id: self.project_id,
                    data_store_id,
                }),
                Collector::Probe => {
                    if let Some(probe_id) = probe {
                        probes.insert(probe_id);
                    }
                }
                Collector::DatabaseAgent => {}
            }
        }
        queue_collections(&self.pool, &here).await;
        if !probes.is_empty() {
            let hints = ProbePendingWorkHints::new(Some(Arc::clone(&self.cache)));
            for probe_id in probes {
                hints
                    .mark_pending(
                        &probe_id.to_string(),
                        pending_work_feature::DATA_OBSERVABILITY,
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Makes what goes with a record, or brings it in step, as the caller: what saving the record
    /// does too. The columns of the record that say what it is now.
    pub(super) async fn set_up(&self, kind: RecordKind, id: Uuid) -> Result<Value, DbError> {
        SettingUp::new(
            (*self.service).clone(),
            self.pool.clone(),
            self.turns.clone(),
        )
        .one(kind, self.project_id, id, &self.props)
        .await
        .map(Value::Object)
    }

    /// Where metric rows go, once a telemetry database is connected.
    fn writer(&self) -> Option<ClickHouseMetricRowsWriter> {
        self.clickhouse
            .clone()
            .map(|client| ClickHouseMetricRowsWriter::new(client, None))
    }

    /// The table the body names by its ID, of those the caller may read.
    async fn named_table(&self) -> Result<Uuid, DbError> {
        let id = self.body_id("dataAssetId", "Name the table by its ID.")?;
        assert_can_read_table(&self.service, self.project_id, id, &self.props).await?;
        Ok(id)
    }

    /// With no paths left, nothing collects this bucket again: its tables are called dropped now,
    /// as they would be at a collection, not left to go late.
    async fn call_tables_dropped(&self, bucket: &IngestStore) -> Result<(), DbError> {
        let Some(writer) = self.writer() else {
            return Err(DbError::Database(
                "ClickHouse is not connected.".to_string(),
            ));
        };
        let mut nothing = TableHealthSnapshot {
            engine: "storage".to_string(),
            collected_at: self.now,
            tables: Vec::new(),
            is_complete: true,
            warnings: Vec::new(),
            target: None,
            check_results: None,
            seconds_since_stats_reset: None,
            lineage: None,
            is_view_lineage_complete: false,
            spend: None,
            skipped_tables: None,
            unwatched_tables: None,
        };
        let ctx = IngestContext {
            pool: &self.pool,
            service: &self.service,
            writer: &writer,
            watched_tables: &NoWatchedTableLimit,
        };
        record_snapshot(&ctx, bucket, &mut nothing)
            .await
            .map(|_| ())
            .map_err(DbError::Database)
    }
}

/// The stores, as the pages read them.
fn pages_of(stores: Vec<StoreSummary>) -> Vec<Value> {
    stores.into_iter().map(|store| store.json).collect()
}

route!(
    /// `POST /data-observability/stores`.
    list_stores,
    DO_READ,
    |call| {
        let stores =
            store_summaries(&call.service, &call.pool, &call.scope()?, None, call.now).await?;
        Ok(json!({ "stores": pages_of(stores) }))
    }
);

route!(
    /// `POST /data-observability/stores/of-database-server`.
    list_stores_of_server,
    DO_READ,
    |call| {
        let server = call.body_id("databaseServerId", "Name the database server by its ID.")?;
        let stores = store_summaries(
            &call.service,
            &call.pool,
            &call.scope()?,
            Some(server),
            call.now,
        )
        .await?;
        Ok(json!({ "stores": pages_of(stores) }))
    }
);

route!(
    /// `POST /data-observability/stores/suggestions`.
    suggest_stores,
    DO_READ,
    |call| {
        let suggestions =
            source_suggestions(&call.pool, call.project_id, &call.databases()).await?;
        Ok(json!({ "suggestions": suggestions }))
    }
);

route!(
    /// `POST /data-observability/stores/connect`.
    connect_store,
    DO_CONNECT,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataStores)
            .await?;
        let id = call.desk().connect(&call.body).await?;
        Ok(json!({ "dataStoreId": id.to_string() }))
    }
);

route!(
    /// `POST /data-observability/stores/:id/settings`.
    store_settings,
    DO_READ,
    |call| {
        call.desk()
            .settings(call.path_id(DATABASE_NOT_FOUND)?)
            .await
    }
);

route!(
    /// `POST /data-observability/stores/:id/update`.
    update_store,
    DO_CONNECT,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataStores)
            .await?;
        call.desk()
            .update(call.path_id(DATABASE_NOT_FOUND)?, &call.body)
            .await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/stores/:id/remove`.
    remove_store,
    DO_CONNECT,
    |call| {
        call.desk()
            .remove(call.path_id(DATABASE_NOT_FOUND)?)
            .await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/stores/:id/delete`.
    delete_store,
    DO_CONNECT,
    |call| {
        call.desk()
            .delete(call.path_id(DATABASE_NOT_FOUND)?)
            .await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/stores/:id/watch`: its tables watched, or not.
    watch_store,
    DO_OPERATE,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataStores)
            .await?;
        let (id, _) = call.store().await?;
        let is_watched = call.body.get("isWatched") == Some(&Value::Bool(true));
        let mut data = query([("isTableHealthEnabled", json!(is_watched))]);
        if is_watched {
            data.insert(
                "nextTableHealthCollectionAt".to_string(),
                json!(iso(call.now)),
            );
        }
        // Written round the hooks, and told as the caller's: who watches its tables, or stopped.
        let store = (id, call.project_id);
        call.service
            .update_columns_as_change_by(table("DataStore")?, store, data, &[], &call.props)
            .await?;
        if !is_watched {
            stop_judging_tables(&call.pool, &[id]).await.map_err(db)?;
        }
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/stores/:id/collect-now`. The page waits for the store's
    /// `attemptedAt` to pass `requestedAt`: the collection asked for has ended.
    collect_store_now,
    DO_OPERATE,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataStores)
            .await?;
        let (id, _) = call.store().await?;
        // Asked for by hand: every table the database refused is asked again at once.
        sqlx::query(r#"UPDATE "DataStore" SET "tableHealthSkippedTables" = NULL WHERE "_id" = $1"#)
            .bind(id)
            .execute(&call.pool)
            .await
            .map_err(db)?;
        call.collect_stores(&[id]).await?;
        Ok(json!({ "requestedAt": iso(call.now) }))
    }
);

route!(
    /// `POST /data-observability/watched-tables` (`WatchedTableLimit.read`): what the project's
    /// watched tables cost - whether anything is billed, whether tables are charged yet, how many
    /// it watches, their month's cost, the rates, and whether it may add more.
    read_watched_tables,
    DO_READ,
    |call| {
        WatchedTableLimit {
            pool: &call.pool,
            billing: &call.watched_tables,
        }
        .read(call.project_id)
        .await
        .map_err(db)
    }
);

route!(
    /// `POST /data-observability/database-agents`.
    database_agents,
    DO_READ,
    |call| {
        let agents =
            list_database_agents(&call.pool, call.project_id, &call.databases(), call.now).await?;
        Ok(json!({ "agents": agents }))
    }
);

route!(
    /// `POST /data-observability/storage-paths`: the buckets whose name holds a text, a page at a
    /// time.
    list_storage_paths,
    DO_READ,
    |call| { storage_paths(&call.pool, call.project_id, &call.databases(), &call.body).await }
);

route!(
    /// `POST /data-observability/storage-paths/:id`: which paths of a bucket are watched.
    save_storage_paths,
    DO_CONNECT,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataStores)
            .await?;
        let id = call.path_id("Not found.")?;
        let paths = normalized_watched_paths(call.body.get("watchedPaths").unwrap_or(&Value::Null));
        let no_longer_watched = call.desk().watch_paths(id, &paths).await?;
        if let Some((name, kind)) = no_longer_watched {
            let bucket = IngestStore {
                id,
                project_id: call.project_id,
                name,
                kind,
            };
            call.call_tables_dropped(&bucket).await?;
        }
        Ok(json!({ "watchedPaths": paths }))
    }
);

route!(
    /// `POST /data-observability/bi-connections`.
    list_bi_connections,
    DO_READ,
    |call| {
        // A connection: its id, name, tool and how many dashboards it read.
        type BiConnectionRow = (Uuid, Option<String>, Option<String>, Option<i32>);
        let found: Vec<BiConnectionRow> = sqlx::query_as(
            r#"SELECT "_id", "name", "tool", "dashboardCount" FROM "DataBiConnection"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(call.project_id)
        .bind(MAX_BI_TOOLS)
        .fetch_all(&call.pool)
        .await
        .map_err(db)?;
        let connections: Vec<Value> = found
            .into_iter()
            .map(|(id, name, tool, dashboards)| {
                json!({
                    "dataBiConnectionId": id.to_string(),
                    "name": name.unwrap_or_default(),
                    "tool": tool.filter(|tool| !tool.is_empty()),
                    "dashboardCount": dashboards.unwrap_or(0),
                })
            })
            .collect();
        Ok(json!({ "biConnections": connections }))
    }
);

route!(
    /// `POST /data-observability/attention/count`: how many things need someone now.
    attention_count,
    DO_READ,
    |call| {
        // Refused for a caller who may not read one of the three at all.
        call.scope()?;
        let count = count_data_observability_attention(
            &call.service,
            &call.project_id.to_string(),
            &call.props,
            &call.principal,
            call.now,
        )
        .await?;
        Ok(json!({ "count": count }))
    }
);

route!(
    /// `POST /data-observability/overview`.
    read_overview,
    DO_READ,
    |call| { overview(&call.service, &call.pool, &call.scope()?, call.now).await }
);

route!(
    /// `POST /data-observability/issues`: a page of what needs someone, or of what somebody
    /// dismissed, worst first, filtered.
    list_issues,
    DO_READ,
    |call| {
        // A filter it cannot read is refused before anything is read.
        let request = IssuesRequest::read(&call.body)?;
        issues(
            &call.service,
            &call.pool,
            &call.scope()?,
            &request,
            call.now,
        )
        .await
    }
);

route!(
    /// `POST /data-observability/issues/dismiss`: hides the issues named, each while the same
    /// problem goes on.
    dismiss_issues,
    DO_OPERATE,
    |call| {
        let issues = issues_named(&call.body)?;
        dismiss(&call.service, &call.pool, &call.scope()?, &issues, call.now).await
    }
);

route!(
    /// `POST /data-observability/issues/restore`: shows the issues named again.
    restore_issues,
    DO_OPERATE,
    |call| {
        let issues = issues_named(&call.body)?;
        restore(&call.service, &call.pool, &call.scope()?, &issues, call.now).await
    }
);

route!(
    /// `POST /data-observability/quality`: how the project's data alerts did.
    read_quality,
    DO_READ,
    |call| { quality(&call.pool, call.project_id, call.now).await }
);

route!(
    /// `POST /data-observability/checks/health`: how each of some checks stands now, for a list
    /// of them.
    read_check_health,
    DO_READ,
    |call| {
        let Some(given) = call.body.get("dataCheckIds").and_then(Value::as_array) else {
            return Err(DbError::BadData(
                "Name the checks: dataCheckIds.".to_string(),
            ));
        };
        let ids: BTreeSet<Uuid> = given
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.len() > MAX_CHECK_HEALTH_IDS {
            return Err(DbError::BadData(format!(
                "Ask for at most {MAX_CHECK_HEALTH_IDS} checks at a time."
            )));
        }
        if ids.is_empty() {
            return Ok(json!({ "checks": {} }));
        }
        let ids: Vec<Uuid> = ids.into_iter().collect();
        let checks = health_of_checks(&call.service, &call.scope()?, &ids).await?;
        Ok(json!({ "checks": checks }))
    }
);

route!(
    /// `POST /data-observability/checks/:id/run-now`.
    run_check_now,
    DO_OPERATE,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataChecks)
            .await?;
        let id = call.path_id("Not found.")?;
        assert_can_change_check(&call.service, call.project_id, id, &call.props).await?;
        let store: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "DataCheck" SET "nextRunAt" = $3, "updatedAt" = now()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               RETURNING "dataStoreId""#,
        )
        .bind(id)
        .bind(call.project_id)
        .bind(call.now)
        .fetch_optional(&call.pool)
        .await
        .map_err(db)?;
        let Some(store) = store else {
            return Err(DbError::BadData(CHECK_NOT_FOUND.to_string()));
        };
        call.collect_stores(&[store]).await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/checks/:id/alert`: the check's alert, made, changed or removed
    /// as the check says.
    sync_check_alert,
    DO_OPERATE_BY_KEY,
    |call| {
        let id = call.path_id("Not found.")?;
        assert_can_change_check(&call.service, call.project_id, id, &call.props).await?;
        call.set_up(RecordKind::Check, id).await
    }
);

route!(
    /// `POST /data-observability/alerts/:id/explanation`: why a data alert most likely happened,
    /// and what depends on it, scoped to what the caller may read.
    explain_alert,
    DO_READ,
    |call| {
        let alert_id = call.path_id("Not found.")?;
        assert_can_read_alert(&call.service, call.project_id, alert_id, &call.props).await?;
        let scope = call.scope()?;
        let explanation = read_alert_explanation(
            &call.service,
            &call.pool,
            call.clickhouse.as_ref(),
            &scope,
            alert_id,
            call.now,
        )
        .await?;
        Ok(json!({
            "explanation": explanation.map(|item| item.to_json()),
        }))
    }
);

route!(
    /// `POST /data-observability/alerts/:id/feedback`: what the caller says of a data alert - it
    /// was useful, expected, or not an issue, and whether its likely cause was the real one - kept
    /// and acted on.
    record_alert_feedback,
    DO_OPERATE,
    |call| {
        let alert_id = call.path_id("Not found.")?;
        record_feedback(
            &call.service,
            &call.pool,
            call.project_id,
            alert_id,
            &AlertFeedback::of_body(&call.body),
            &call.props,
            call.now,
        )
        .await?;
        Ok(json!({}))
    }
);

/// Verifies the caller may update `product_id` within `project_id`: both the `DataProduct` row
/// itself (enforcing table update permissions, blocks, and any labelled `monitorId` /
/// `serviceLevelObjectiveId`) and every live `DataAsset` linked to the product through
/// `DataProductDataAsset` (enforcing `DataAsset`'s `DataStoreLabel` and owner scope).
async fn assert_can_change_product(call: &Call, product_id: Uuid) -> Result<(), DbError> {
    const NOT_FOUND: &str = "Data product not found.";
    let found = call
        .service
        .find_one_updatable_by_id(
            table("DataProduct")?,
            product_id,
            &query([("_id", json!(true)), ("projectId", json!(true))]),
            &call.props,
        )
        .await?;
    let is_of_project =
        found.as_ref().and_then(|rec| row::id(rec, "projectId")) == Some(call.project_id);
    if !is_of_project {
        return Err(DbError::BadData(NOT_FOUND.to_string()));
    }
    if call.props.is_root || call.props.is_master_admin {
        return Ok(());
    }
    let asset_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT l."dataAssetId"
           FROM "DataProductDataAsset" l
           INNER JOIN "DataAsset" a ON a."_id" = l."dataAssetId"
           WHERE l."dataProductId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(product_id)
    .bind(call.project_id)
    .fetch_all(&call.pool)
    .await
    .map_err(db)?;
    let asset_table = table("DataAsset")?;
    for chunk in asset_ids.chunks(500) {
        let update_query = query([
            ("projectId", json!(call.project_id.to_string())),
            ("_id", any_of(chunk.iter().copied())),
        ]);
        let mut update_by = UpdateBy::new(update_query, PgRow::new(), call.props.clone());
        update_by.limit = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let updatable = call
            .service
            .find_rows_and_hold_update_to_them(
                asset_table,
                &mut update_by,
                &query([("_id", json!(true))]),
            )
            .await?;
        if updatable.len() < chunk.len() {
            return Err(DbError::BadData(NOT_FOUND.to_string()));
        }
    }
    Ok(())
}

route!(
    /// `POST /data-observability/reconciliations/:id/run-now`: both of its checks, at their
    /// stores' next collection, which is now.
    run_reconciliation_now,
    DO_OPERATE,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataChecks)
            .await?;
        let id = call.path_id("Not found.")?;
        let rec = call
            .service
            .find_one_updatable_by_id(
                table("DataReconciliation")?,
                id,
                &query([
                    ("_id", json!(true)),
                    ("projectId", json!(true)),
                    ("sourceDataAssetId", json!(true)),
                    ("targetDataAssetId", json!(true)),
                    ("sourceDataCheckId", json!(true)),
                    ("targetDataCheckId", json!(true)),
                ]),
                &call.props,
            )
            .await?;
        let Some(rec) = rec.filter(|rec| row::id(rec, "projectId") == Some(call.project_id)) else {
            return Err(DbError::BadData("Reconciliation not found.".to_string()));
        };
        for column in ["sourceDataAssetId", "targetDataAssetId"] {
            if let Some(asset_id) = row::id(&rec, column) {
                let asset = call
                    .service
                    .find_one_updatable_by_id(
                        table("DataAsset")?,
                        asset_id,
                        &query([("_id", json!(true)), ("projectId", json!(true))]),
                        &call.props,
                    )
                    .await?;
                if asset.as_ref().and_then(|a| row::id(a, "projectId")) != Some(call.project_id) {
                    return Err(DbError::BadData("Reconciliation not found.".to_string()));
                }
            }
        }
        let (Some(source), Some(target)) = (
            row::id(&rec, "sourceDataCheckId"),
            row::id(&rec, "targetDataCheckId"),
        ) else {
            return Err(DbError::BadData(
                "This reconciliation's checks are not set up yet: save it again to make them."
                    .to_string(),
            ));
        };
        for check_id in [source, target] {
            assert_can_change_check(&call.service, call.project_id, check_id, &call.props).await?;
        }
        let stores: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "DataCheck" SET "nextRunAt" = $3, "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
               RETURNING "dataStoreId""#,
        )
        .bind(vec![source, target])
        .bind(call.project_id)
        .bind(call.now)
        .fetch_all(&call.pool)
        .await
        .map_err(db)?;
        let stores: BTreeSet<Uuid> = stores.into_iter().collect();
        call.collect_stores(&stores.into_iter().collect::<Vec<_>>())
            .await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /data-observability/data-products/:id/badge/reset`: a new secret in the badge's
    /// link, so the old link stops showing it.
    reset_product_badge,
    DO_OPERATE,
    |call| {
        let id = call.path_id("Not found.")?;
        assert_can_change_product(&call, id).await?;
        let token = Uuid::new_v4().to_string();
        // Who reset the badge's link, and when: the entry says it changed, never what it is.
        let is_reset = call
            .service
            .update_columns_as_change_by(
                table("DataProduct")?,
                (id, call.project_id),
                query([("badgeToken", json!(token))]),
                &["badgeToken"],
                &call.props,
            )
            .await?;
        if !is_reset {
            return Err(DbError::BadData("Data product not found.".to_string()));
        }
        Ok(json!({ "badgeToken": token }))
    }
);

route!(
    /// `POST /data-observability/data-products/:id/sync`: the product's monitor and SLO, made or
    /// brought in step with it as the caller, who needs their own permission for each.
    sync_product,
    DO_OPERATE_BY_KEY,
    |call| {
        let id = call.path_id("Not found.")?;
        call.set_up(RecordKind::DataProduct, id).await
    }
);

route!(
    /// `POST /data-observability/reconciliations/:id/sync`: the reconciliation's two checks and its
    /// monitor, made or brought in step with it as the caller, then both checks run at their
    /// stores' next collections. A trial without a card is held back from data checks.
    sync_reconciliation,
    DO_OPERATE_BY_KEY,
    |call| {
        call.assert_may_use(TrialHeldBackFeature::DataChecks)
            .await?;
        let id = call.path_id("Not found.")?;
        call.set_up(RecordKind::Reconciliation, id).await
    }
);

route!(
    /// `POST /data-observability/tables/freshness`: is a table fresh, named by its `schema.table`
    /// key, its name or its ID? Read-only, so the MCP server's tool answers an agent signed in
    /// with a project API key too.
    read_table_freshness,
    DO_READ_BY_KEY,
    |call| {
        let reference = call
            .body
            .get("table")
            .and_then(Value::as_str)
            .map(str::trim);
        let Some(reference) = reference.filter(|reference| !reference.is_empty()) else {
            return Err(DbError::BadData(
                "Name the table: its schema.table key, its name, or its ID.".to_string(),
            ));
        };
        let scope = call.scope()?;
        let tables =
            answer_about_tables(&call.service, &call.pool, &scope, reference, call.now).await?;
        Ok(json!({ "tables": tables }))
    }
);

route!(
    /// `POST /data-observability/tables/sensitivity`: what a table's columns hold.
    read_table_sensitivity,
    DO_READ,
    |call| {
        let id = call.named_table().await?;
        let columns = table_sensitivity(&call.pool, call.project_id, id)
            .await
            .map_err(db)?;
        Ok(json!({ "columns": columns }))
    }
);

route!(
    /// `POST /data-observability/tables/errors`: the errors in the services that write a table,
    /// that name it.
    read_table_errors,
    DO_READ,
    |call| {
        let id = call.named_table().await?;
        table_errors(
            &call.service,
            &call.pool,
            call.clickhouse.as_ref(),
            (call.project_id, id),
            &call.props,
            call.now,
        )
        .await
    }
);

route!(
    /// `POST /data-observability/tables/dashboards`: the dashboards that read a table.
    read_table_dashboards,
    DO_READ,
    |call| {
        let id = call.named_table().await?;
        let dashboards = table_dashboards(&call.service, &call.pool, &call.scope()?, id).await?;
        Ok(json!({ "dashboards": dashboards }))
    }
);

route!(
    /// `POST /data-observability/tables/ai-apps`: the late tables an AI app reads.
    read_ai_app_tables,
    DO_READ,
    |call| {
        let tables =
            late_tables_of_ai_apps(&call.service, &call.pool, &call.scope()?, call.now).await?;
        Ok(json!({ "tables": tables }))
    }
);

route!(
    /// `POST /data-observability/spend/summary`: what the project's warehouse spends.
    read_spend,
    DO_READ,
    |call| {
        let reads_every_table = call.principal.reads_every_record_of("DataAsset");
        spend_summary(
            &call.service,
            &call.pool,
            call.project_id,
            (!reads_every_table).then_some(&call.props),
            call.now,
        )
        .await
    }
);

/// `POST /data-observability/circuit-breaker`: should a pipeline run, given the tables it reads?
/// Asked by the pipeline's own step, with a project API key. While Data Observability is switched
/// off it answers go and keeps nothing: switching a product off never stops what runs elsewhere. A
/// stop is HTTP 412 when the step asks for it, so `curl -f` fails the step.
async fn ask_circuit_breaker(
    State(state): State<SharedState>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    static GUARD: CallerGuard = DO_READ_BY_KEY;
    let call = match Call::begin(&GUARD, &state, &headers, &HashMap::new(), &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let is_off = state
        .assert_product_is_on(ProductKey::DataObservability)
        .await
        .is_err();
    let asked = async {
        let request = CircuitBreakerRequest::read(&call.body)?;
        if is_off {
            return Ok((switched_off_answer(&request, call.now), request));
        }
        let (scope, writer) = (call.scope()?, call.writer());
        let breaker = CircuitBreaker {
            service: &call.service,
            pool: &call.pool,
            scope: &scope,
            writer: writer
                .as_ref()
                .map(|writer| writer as &dyn MetricRowsWriter),
            now: call.now,
        };
        Ok((breaker.ask(&request).await?, request))
    }
    .await;
    match asked {
        Ok((answer, request)) if request.fail_with_status_code && answer["verdict"] == "stop" => {
            (StatusCode::PRECONDITION_FAILED, Json(answer)).into_response()
        }
        Ok((answer, _)) => Json(answer).into_response(),
        Err(error) => failed(error, request_id_of(&headers)),
    }
}

route!(
    /// `POST /data-observability/pipelines/:id/circuit-breaker`: how a pipeline's circuit breaker
    /// stands.
    read_circuit_breaker,
    DO_READ_BY_KEY,
    |call| {
        let id = call.path_id("Not found.")?;
        let scope = call.scope()?;
        let breaker = CircuitBreaker {
            service: &call.service,
            pool: &call.pool,
            scope: &scope,
            writer: None,
            now: call.now,
        };
        match breaker.state(id).await? {
            Some(state) => Ok(state),
            None => Err(DbError::BadData("Pipeline not found.".to_string())),
        }
    }
);

/// `GET /data-observability/data-products/:id/badge`. The badge needs no sign-in - it is
/// embedded where nobody has one - so its secret is the token in its URL. An unknown product and
/// a wrong token answer alike. It is only ever loaded through `<img>`, and the headers keep it
/// inert when opened as a page.
async fn product_badge(
    State(state): State<SharedState>,
    Path(params): Path<HashMap<String, String>>,
    Query(asked): Query<HashMap<String, String>>,
) -> Response {
    let Some(pool) = state.store.pg_pool() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            )],
            STORE_UNAVAILABLE,
        )
            .into_response();
    };
    let token = asked.get("token").map(String::as_str).unwrap_or_default();
    let id = params
        .get("id")
        .filter(|id| is_js_uuid(id) && !token.is_empty())
        .and_then(|id| Uuid::parse_str(id).ok());
    type Product = (Option<String>, Option<String>, Option<DateTime<Utc>>);
    let product: Result<Option<Product>, sqlx::Error> = match id {
        Some(id) => {
            sqlx::query_as(
                r#"SELECT "badgeToken", "status", "dataAsOf" FROM "DataProduct"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
        }
        None => Ok(None),
    };
    let product = match product {
        Ok(product) => product,
        Err(error) => {
            tracing::error!("Data Observability: could not read a data product's badge: {error}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response();
        }
    };
    let shown = product.filter(|(kept, ..)| {
        kept.as_deref()
            .filter(|kept| !kept.is_empty())
            .and_then(|kept| {
                read_stored_value(
                    kept,
                    &state.config.encryption_secret,
                    state.config.previous_encryption_secret.as_deref(),
                )
            })
            .is_some_and(|kept| timing_safe_equal(&kept, token))
    });
    let Some((_, status, data_as_of)) = shown else {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    };
    let headers = [
        (header::CONTENT_TYPE, "image/svg+xml"),
        (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; script-src 'none'; object-src 'none'",
        ),
    ]
    .map(|(name, value)| (name, HeaderValue::from_static(value)));
    (
        headers,
        render_data_product_badge(status.as_deref(), data_as_of),
    )
        .into_response()
}

/// The routes this server serves of Data Observability's databases and checks.
pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/data-observability/stores", post(list_stores))
        .route("/data-observability/stores/connect", post(connect_store))
        .route(
            "/data-observability/stores/suggestions",
            post(suggest_stores),
        )
        .route(
            "/data-observability/stores/of-database-server",
            post(list_stores_of_server),
        )
        .route("/data-observability/stores/{id}/watch", post(watch_store))
        .route(
            "/data-observability/stores/{id}/collect-now",
            post(collect_store_now),
        )
        .route(
            "/data-observability/stores/{id}/settings",
            post(store_settings),
        )
        .route("/data-observability/stores/{id}/update", post(update_store))
        .route("/data-observability/stores/{id}/remove", post(remove_store))
        .route("/data-observability/stores/{id}/delete", post(delete_store))
        .route("/data-observability/database-agents", post(database_agents))
        .route(
            "/data-observability/watched-tables",
            post(read_watched_tables),
        )
        .route(
            "/data-observability/storage-paths",
            post(list_storage_paths),
        )
        .route(
            "/data-observability/storage-paths/{id}",
            post(save_storage_paths),
        )
        .route(
            "/data-observability/bi-connections",
            post(list_bi_connections),
        )
        .route("/data-observability/attention/count", post(attention_count))
        .route(
            "/data-observability/tables/freshness",
            post(read_table_freshness),
        )
        .route(
            "/data-observability/tables/sensitivity",
            post(read_table_sensitivity),
        )
        .route("/data-observability/tables/errors", post(read_table_errors))
        .route(
            "/data-observability/tables/dashboards",
            post(read_table_dashboards),
        )
        .route(
            "/data-observability/tables/ai-apps",
            post(read_ai_app_tables),
        )
        .route("/data-observability/spend/summary", post(read_spend))
        .route(
            "/data-observability/circuit-breaker",
            post(ask_circuit_breaker),
        )
        .route(
            "/data-observability/pipelines/{id}/circuit-breaker",
            post(read_circuit_breaker),
        )
        .route("/data-observability/overview", post(read_overview))
        .route("/data-observability/issues", post(list_issues))
        .route("/data-observability/issues/dismiss", post(dismiss_issues))
        .route("/data-observability/issues/restore", post(restore_issues))
        .route("/data-observability/quality", post(read_quality))
        .route("/data-observability/checks/health", post(read_check_health))
        .route(
            "/data-observability/checks/{id}/run-now",
            post(run_check_now),
        )
        .route(
            "/data-observability/checks/{id}/alert",
            post(sync_check_alert),
        )
        .route(
            "/data-observability/alerts/{id}/explanation",
            post(explain_alert),
        )
        .route(
            "/data-observability/alerts/{id}/feedback",
            post(record_alert_feedback),
        )
        .route(
            "/data-observability/reconciliations/{id}/run-now",
            post(run_reconciliation_now),
        )
        .route(
            "/data-observability/data-products/{id}/badge",
            get(product_badge),
        )
        .route(
            "/data-observability/data-products/{id}/badge/reset",
            post(reset_product_badge),
        )
        .route(
            "/data-observability/data-products/{id}/sync",
            post(sync_product),
        )
        .route(
            "/data-observability/reconciliations/{id}/sync",
            post(sync_reconciliation),
        )
}
