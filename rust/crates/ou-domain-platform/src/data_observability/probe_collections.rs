//! A database only a customer's probe reaches, collected from that probe (the server's half of
//! Node's `DataObservabilityProbeCollect.ts`, `DataObservabilityProbeClaim.ts` and the probe's
//! routes of `ProbeIngest/DataObservability.ts`, at `9d77202ce4e`).
//!
//! Such a store names its probe, and the probe's environment variable that holds its connection
//! string, never the string. The probe is handed the stores that are due, each with all a
//! collection goes by: the checks that are due, the columns a table's change time comes from,
//! what is left out, how far back the query history is read, the tables to watch and the ones the
//! database refused. Claiming moves `nextTableHealthCollectionAt` forward in the one statement
//! that locks the stores, so no two polls get the same one, and a probe that dies holding one
//! gives it up when the claim runs out. What the probe reports is recorded as a worker's own
//! collection is, and only of a store that names it.

use crate::data_observability::check_ingest::{record_check_results, IngestStore};
use crate::data_observability::check_planner::{
    plan_due_checks, DataCheckPlan, PlannedDataCheck, MAX_FRESHNESS_READS_PER_COLLECTION,
};
use crate::data_observability::collection::TABLE_HEALTH_CLAIM_IN_MINUTES;
use crate::data_observability::database_agents::{
    record_report, store_of_report, AgentAnswer, AgentCollectContext, ACTIVE_SUBSCRIPTION_STATUSES,
    NO_DATABASE_NAMED, STORE_NOT_FOUND,
};
use crate::data_observability::dataverse_tables::read_watched_dataverse_tables;
use crate::data_observability::skipped_tables::read_skipped_tables;
use crate::data_observability::table_health::{
    query_history_lookback_in_seconds, MAX_COLUMNS_PER_COLLECTION, MAX_TABLES_PER_COLLECTION,
};
use crate::data_observability::table_health_ingest::record_failure;
use crate::data_security::kinds::provider;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::probe_variable::{is_read_by_earlier_probes, why_a_variable_is_not_read};
use ou_db_pg::data_store_kinds::{collector_engine_of_kind, DATA_OBSERVABILITY_KINDS};
use ou_domain_core::claim_set_aside::{
    claim_set_aside_statement, run_set_aside_rounds, ClaimRowSource, ClaimSetAside, SetAsideCounts,
    SET_ASIDE_FOR_MINUTES, SET_ASIDE_PER_CLAIM, SET_ASIDE_SPREAD_IN_MINUTES,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

/// The most stores one poll hands a probe.
const STORES_PER_POLL: i64 = 5;

/// A store whose tables its probe may collect now (`getTableHealthCollectableSql`): `$2` the
/// provider, `$3` the kinds, `$4` the statuses of a served project. The probe is the project's
/// own, and no Database Agent reads the store.
const IS_COLLECTABLE: &str = r#"ds."deletedAt" IS NULL
    AND ds."isTableHealthEnabled" = true
    AND ds."tableHealthDatabaseServerId" IS NULL
    AND ds."isArchived" = false
    AND ds."provider" = $2
    AND ds."kind" = ANY($3::text[])
    AND ds."probeConnectionVariable" IS NOT NULL
    AND ds."probeConnectionVariable" <> ''
    AND pr."isGlobalProbe" = false
    AND pr."projectId" = ds."projectId"
    AND pr."deletedAt" IS NULL
    AND p."deletedAt" IS NULL
    AND p."isBlocked" = false
    AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($4::text[]))
    AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($4::text[]))"#;

fn kinds() -> Vec<&'static str> {
    DATA_OBSERVABILITY_KINDS.to_vec()
}

fn statuses() -> Vec<&'static str> {
    ACTIVE_SUBSCRIPTION_STATUSES.to_vec()
}

/// A store claimed for its probe.
#[derive(Debug)]
struct ClaimedStore {
    ingest: IngestStore,
    connection_variable: String,
    exclusions: Option<Value>,
    collected_at: Option<DateTime<Utc>>,
    skipped_tables: Option<Value>,
    watched_tables: Option<Value>,
}

impl<'r> FromRow<'r, PgRow> for ClaimedStore {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            ingest: IngestStore {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                kind: row.try_get("kind")?,
            },
            connection_variable: row.try_get("probeConnectionVariable")?,
            exclusions: row.try_get("scanExclusions")?,
            collected_at: row.try_get("tableHealthCollectedAt")?,
            skipped_tables: row.try_get("tableHealthSkippedTables")?,
            watched_tables: row.try_get("watchedTables")?,
        })
    }
}

/// `claimDueTableHealthStoresForProbe`: the probe's stores that are due, the longest overdue
/// first.
async fn claim_due_stores(
    pool: &PgPool,
    probe_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<ClaimedStore>, sqlx::Error> {
    let sql = format!(
        r#"WITH "due" AS (
  SELECT ds."_id" AS "_id", ds."nextTableHealthCollectionAt" AS "dueAt"
  FROM "DataStore" ds
  INNER JOIN "Project" p ON ds."projectId" = p."_id"
  INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
  WHERE ds."scanProbeId" = $1
    AND (ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $5)
    AND {IS_COLLECTABLE}
  ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST
  LIMIT $6
  FOR NO KEY UPDATE OF ds SKIP LOCKED
),
"claimed" AS (
  UPDATE "DataStore" AS ds
  SET "nextTableHealthCollectionAt" = $7::timestamptz
  FROM "due"
  WHERE ds."_id" = "due"."_id"
  RETURNING ds."_id", ds."projectId", ds."name", ds."kind", ds."probeConnectionVariable",
            ds."scanExclusions", ds."tableHealthCollectedAt", ds."tableHealthSkippedTables",
            ds."watchedTables"
)
SELECT "claimed".*
FROM "due"
INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
ORDER BY "due"."dueAt" ASC NULLS FIRST"#
    );
    let claimed = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(probe_id)
        .bind(provider::SELF_MANAGED)
        .bind(kinds())
        .bind(statuses())
        .bind(now)
        .bind(STORES_PER_POLL)
        .bind(now + Duration::minutes(TABLE_HEALTH_CLAIM_IN_MINUTES))
        .fetch_all(pool)
        .await?;
    set_aside_unclaimable_table_health_stores(pool, probe_id, now).await;
    Ok(claimed)
}

/// Sets aside stepped-over unclaimable due stores and schedules unscheduled
/// (`nextTableHealthCollectionAt IS NULL`) stores (`DataObservabilityProbeClaim`, issue #7919).
async fn set_aside_unclaimable_table_health_stores(
    pool: &PgPool,
    probe_id: Uuid,
    now: DateTime<Utc>,
) {
    let sources = [ClaimRowSource {
        from: r#""DataStore" ds"#,
        where_sql: r#"ds."scanProbeId" = $1"#,
    }];
    let sql = claim_set_aside_statement(&ClaimSetAside {
        table: "DataStore",
        alias: "ds",
        due_column: "nextTableHealthCollectionAt",
        sources: &sources,
        joins: r#"LEFT JOIN "Project" p ON ds."projectId" = p."_id"
        LEFT JOIN "Probe" pr ON ds."scanProbeId" = pr."_id""#,
        is_probes_row: r#"ds."scanProbeId" = $1"#,
        claimable: r#"ds."deletedAt" IS NULL
          AND ds."isTableHealthEnabled" = true
          AND ds."tableHealthDatabaseServerId" IS NULL
          AND ds."isArchived" = false
          AND ds."provider" = $6
          AND ds."kind" = ANY($7::text[])
          AND ds."probeConnectionVariable" IS NOT NULL
          AND ds."probeConnectionVariable" <> ''
          AND pr."_id" IS NOT NULL
          AND pr."isGlobalProbe" = false
          AND pr."projectId" = ds."projectId"
          AND pr."deletedAt" IS NULL
          AND p."_id" IS NOT NULL
          AND p."deletedAt" IS NULL
          AND p."isBlocked" = false
          AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($8::text[]))
          AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($8::text[]))"#,
        make_unscheduled_due_when: Some("TRUE"),
    });
    let allowed_kinds = kinds();
    let allowed_statuses = statuses();
    run_set_aside_rounds("claim_due_table_health_stores", probe_id, || {
        let sql = sql.clone();
        let allowed_kinds = allowed_kinds.clone();
        let allowed_statuses = allowed_statuses.clone();
        async move {
            let (set_aside, made_due): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(probe_id)
                .bind(now)
                .bind(SET_ASIDE_PER_CLAIM)
                .bind(SET_ASIDE_FOR_MINUTES)
                .bind(SET_ASIDE_SPREAD_IN_MINUTES)
                .bind(provider::SELF_MANAGED)
                .bind(&allowed_kinds)
                .bind(&allowed_statuses)
                .fetch_one(pool)
                .await?;
            Ok(SetAsideCounts {
                set_aside,
                made_due,
            })
        }
    })
    .await;
}

/// When the next store of the probe is due after `after` (`getNextTableHealthCollectionDueAt`):
/// what a probe that was handed nothing is told, so that it asks again then.
pub async fn next_collection_due_at(
    pool: &PgPool,
    probe_id: Uuid,
    after: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let sql = format!(
        r#"SELECT MIN(ds."nextTableHealthCollectionAt")
FROM "DataStore" ds
INNER JOIN "Project" p ON ds."projectId" = p."_id"
INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
WHERE ds."scanProbeId" = $1
    AND ds."nextTableHealthCollectionAt" > $5
    AND {IS_COLLECTABLE}"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(probe_id)
        .bind(provider::SELF_MANAGED)
        .bind(kinds())
        .bind(statuses())
        .bind(after)
        .fetch_one(pool)
        .await
}

/// The stores of the probe that are due, claimed for it, each as the work its collector reads. A
/// check that cannot run is answered here with its reason, and a store whose variable no probe
/// reads is told so on its page.
pub async fn hand_out_work_to_probe(
    ctx: &AgentCollectContext<'_>,
    probe_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<Value>, String> {
    let claimed = claim_due_stores(ctx.pool, probe_id, now)
        .await
        .map_err(|error| error.to_string())?;
    let mut work = Vec::with_capacity(claimed.len());
    for store in &claimed {
        match work_of(ctx, store, now).await {
            Ok(item) => work.extend(item),
            // It is due again when its claim runs out; the probe gets the others now.
            Err(error) => tracing::error!(
                "Data Observability: what probe {probe_id} is to read of store {} could not be put together: {error}",
                store.ingest.id
            ),
        }
    }
    Ok(work)
}

/// One claimed store as work (`buildProbeCollectWork`); none when no probe could do it.
async fn work_of(
    ctx: &AgentCollectContext<'_>,
    store: &ClaimedStore,
    now: DateTime<Utc>,
) -> Result<Option<Value>, String> {
    let failed = |error: sqlx::Error| error.to_string();
    let Some(engine) = collector_engine_of_kind(Some(&store.ingest.kind)) else {
        return Ok(None);
    };
    let plan = plan_due_checks(
        ctx.pool,
        ctx.service,
        ctx.cache,
        store.ingest.id,
        engine,
        now,
    )
    .await
    .map_err(failed)?;
    if !plan.refused.is_empty() {
        record_check_results(ctx.pool, ctx.writer, &store.ingest, &plan.refused, now).await?;
    }
    let variable = &store.connection_variable;
    if !is_read_by_earlier_probes(variable) {
        let why = why_a_variable_is_not_read(variable);
        record_failure(ctx.pool, store.ingest.id, &why)
            .await
            .map_err(failed)?;
        return Ok(None);
    }
    Ok(Some(wire_work(store, engine, &plan, now)))
}

/// Work as the probe reads it (`DataObservabilityProbeStoreWork`).
fn wire_work(
    store: &ClaimedStore,
    engine: &str,
    plan: &DataCheckPlan,
    now: DateTime<Utc>,
) -> Value {
    let exclusions: Vec<&str> = store
        .exclusions
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let freshness_reads: Vec<Value> = plan
        .freshness_reads
        .iter()
        .take(MAX_FRESHNESS_READS_PER_COLLECTION)
        .map(|read| {
            with_limits(
                json!({ "tableKey": read.table_key, "sql": read.sql, "params": read.params }),
                plan.freshness_max_bytes_scanned,
            )
        })
        .collect();
    let mut work = json!({
        "dataStoreId": store.ingest.id.to_string(),
        "engine": engine,
        "probeConnectionVariable": store.connection_variable,
        "maxTables": MAX_TABLES_PER_COLLECTION,
        "maxColumns": MAX_COLUMNS_PER_COLLECTION,
        "exclusions": exclusions,
        "checks": plan.planned.iter().map(wire_check).collect::<Vec<_>>(),
        "freshnessReads": freshness_reads,
        "waitWhenBusy": plan.wait_when_busy,
        "queryHistoryLookbackInSeconds": query_history_lookback_in_seconds(store.collected_at, now),
    });
    if let Some(skipped) = read_skipped_tables(store.skipped_tables.as_ref(), now) {
        work["skippedTables"] = skipped.to_json();
    }
    let watched = read_watched_dataverse_tables(store.watched_tables.as_ref());
    if !watched.is_empty() {
        work["watchedTables"] = json!(watched);
    }
    work
}

/// A check as the probe reads it (`PlannedDataCheck`).
fn wire_check(check: &PlannedDataCheck) -> Value {
    let mut item = with_limits(
        json!({
            "checkId": check.check_id,
            "type": check.check_type,
            "isSegmented": check.is_segmented,
            "sql": check.sql,
            "params": check.params,
        }),
        check.max_bytes_scanned,
    );
    if let Some(sample) = &check.sample {
        let masked: Map<String, Value> = sample
            .masked_columns
            .iter()
            .map(|(column, data_type)| (column.clone(), json!(data_type)))
            .collect();
        item["sample"] =
            json!({ "sql": sample.sql, "params": sample.params, "maskedColumns": masked });
    }
    item
}

fn with_limits(mut item: Value, max_bytes_scanned: Option<u64>) -> Value {
    if let Some(bytes) = max_bytes_scanned {
        item["limits"] = json!({ "maxBytesScanned": bytes });
    }
    item
}

/// What a probe reports of a store it collected, recorded as a worker's own collection is. The
/// answer is a refusal when the report names no store of this probe, or holds no collection.
pub async fn accept_probe_result(
    ctx: &AgentCollectContext<'_>,
    probe_id: Uuid,
    report: &Value,
) -> Result<AgentAnswer, String> {
    let Some(store_id) = store_of_report(report) else {
        return Ok(Err(NO_DATABASE_NAMED.to_string()));
    };
    let store: Option<(Uuid, Option<String>, String)> = sqlx::query_as(
        r#"SELECT "projectId", "name", "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(probe_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some((project_id, name, kind)) = store else {
        return Ok(Err(STORE_NOT_FOUND.to_string()));
    };
    let store = IngestStore {
        id: store_id,
        project_id,
        name: name.unwrap_or_default(),
        kind,
    };
    record_report(ctx, &store, report, &format!("probe {probe_id}"), |_| true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::check_planner::{PlannedFreshnessRead, PlannedSample};

    fn store(kind: &str) -> ClaimedStore {
        ClaimedStore {
            ingest: IngestStore {
                id: Uuid::nil(),
                project_id: Uuid::nil(),
                name: "Shop".to_string(),
                kind: kind.to_string(),
            },
            connection_variable: "ORDERS_DB".to_string(),
            exclusions: None,
            collected_at: None,
            skipped_tables: None,
            watched_tables: None,
        }
    }

    #[test]
    fn work_says_only_what_there_is_to_say() {
        let work = wire_work(
            &store("PostgreSQL"),
            "postgresql",
            &DataCheckPlan::default(),
            DateTime::UNIX_EPOCH,
        );
        assert_eq!(
            work,
            json!({
                "dataStoreId": "00000000-0000-0000-0000-000000000000",
                "engine": "postgresql",
                "probeConnectionVariable": "ORDERS_DB",
                "maxTables": 5_000,
                "maxColumns": 200_000,
                "exclusions": [],
                "checks": [],
                "freshnessReads": [],
                "waitWhenBusy": false,
                "queryHistoryLookbackInSeconds": 7 * 24 * 60 * 60,
            })
        );
    }

    #[test]
    fn checks_and_freshness_reads_carry_what_they_may_scan() {
        let check = PlannedDataCheck {
            check_id: "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d".to_string(),
            check_type: "NotNull".to_string(),
            is_segmented: true,
            sql: "SELECT 1".to_string(),
            params: vec!["eu".to_string()],
            max_bytes_scanned: Some(1_024),
            sample: Some(PlannedSample {
                sql: "SELECT 2".to_string(),
                params: Vec::new(),
                masked_columns: [("email".to_string(), "email-address".to_string())]
                    .into_iter()
                    .collect(),
            }),
        };
        let plan = DataCheckPlan {
            planned: vec![check],
            freshness_reads: vec![PlannedFreshnessRead {
                table_key: "shop.orders".to_string(),
                sql: None,
                params: Vec::new(),
            }],
            wait_when_busy: true,
            freshness_max_bytes_scanned: Some(2_048),
            ..DataCheckPlan::default()
        };
        let work = wire_work(
            &store("Google BigQuery Dataset"),
            "bigquery",
            &plan,
            DateTime::UNIX_EPOCH,
        );
        assert_eq!(
            work["checks"],
            json!([{
                "checkId": "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d",
                "type": "NotNull",
                "isSegmented": true,
                "sql": "SELECT 1",
                "params": ["eu"],
                "limits": { "maxBytesScanned": 1_024 },
                "sample": {
                    "sql": "SELECT 2",
                    "params": [],
                    "maskedColumns": { "email": "email-address" },
                },
            }])
        );
        assert_eq!(
            work["freshnessReads"],
            json!([{
                "tableKey": "shop.orders",
                "sql": null,
                "params": [],
                "limits": { "maxBytesScanned": 2_048 },
            }])
        );
        assert_eq!(work["waitWhenBusy"], json!(true));
    }
}
