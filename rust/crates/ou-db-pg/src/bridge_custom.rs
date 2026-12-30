//! Custom runtime handlers for historical TypeORM schema migrations that read
//! database state before deciding what to write.
//!
//! Every handler mirrors the exact behavior of its original TypeScript
//! migration in tag `18.7.6` so any existing OneUptime database (back to
//! `InitialMigration1717605043663`) upgrades directly in Rust with full data
//! fidelity.

mod duplicate_hosts;
mod forms_and_cases;

#[cfg(test)]
pub(crate) use duplicate_hosts::METRIC_TYPE_UNIQUE_INDEX_SQL;
pub(crate) use duplicate_hosts::{
    merge_duplicate_hosts_and_add_unique_host_identifier,
    merge_duplicate_metric_types_and_add_unique_name,
};
pub use forms_and_cases::backfill_incident_custom_field_variable_keys_on_pool;
pub(crate) use forms_and_cases::{
    backfill_incident_custom_field_variable_keys, convert_legacy_incident_forms,
    convert_security_case_value_references,
};

use crate::bridge_18x::ensure_index_online;
use crate::schema_migrations::MigrationAttemptError;
use serde::Deserialize;
use sqlx::{Executor, PgConnection, Postgres, Transaction};
use uuid::Uuid;

const LONG_STATEMENT_TIMEOUT_MS: u64 = 15 * 60 * 1_000;
const LONG_LOCK_TIMEOUT_MS: u64 = 2 * 60 * 1_000;
const LEFTOVER_DROP_LOCK_TIMEOUT_MS: u64 = 5 * 1_000;
const INVENTORY_ITEM_INLINE_INDEX_MAX_ROWS: f64 = 1_000_000.0;
const INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX: &str = "IDX_INVENTORY_ITEM_PROJECT_ENTITY_KEY";
const MAX_DUPLICATE_MERGE_ATTEMPTS: usize = 5;
const MONITOR_NETWORK_DEVICE_BACKFILL_PAGE_SIZE: i64 = 1_000;

/// Typed SQL parameter carried by static parameterized bridge statements.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum BridgeSqlParam {
    /// SQL `NULL`.
    Null,
    /// `text` / `varchar` parameter.
    Text(String),
    /// `boolean` parameter.
    Bool(bool),
    /// `bigint` / `integer` parameter.
    Int(i64),
    /// `text[]` array parameter.
    TextArray(Vec<String>),
}

/// Executes a parameterized SQL statement against either a connection or a
/// transaction.
pub(crate) async fn execute_sql_params<'e, E>(
    executor: E,
    migration: &str,
    sql: &str,
    params: &[BridgeSqlParam],
) -> Result<(), MigrationAttemptError>
where
    E: Executor<'e, Database = Postgres>,
{
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for param in params {
        query = match param {
            BridgeSqlParam::Null => query.bind(Option::<String>::None),
            BridgeSqlParam::Text(value) => query.bind(value.as_str()),
            BridgeSqlParam::Bool(value) => query.bind(*value),
            BridgeSqlParam::Int(value) => query.bind(*value),
            BridgeSqlParam::TextArray(values) => query.bind(values.as_slice()),
        };
    }
    query
        .execute(executor)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    Ok(())
}

/// Runs a statement outside a transaction with `OnlineDdl.runLongStatement`'s
/// 15-minute `statement_timeout` and 2-minute `lock_timeout`, always resetting
/// both settings back to `DEFAULT` afterwards.
pub(crate) async fn run_long_statement(
    conn: &mut PgConnection,
    migration: &str,
    sql: &str,
    params: &[BridgeSqlParam],
) -> Result<(), MigrationAttemptError> {
    let set_stmt = format!("SET statement_timeout = {LONG_STATEMENT_TIMEOUT_MS}");
    let set_lock = format!("SET lock_timeout = {LONG_LOCK_TIMEOUT_MS}");
    (&mut *conn)
        .execute(sqlx::AssertSqlSafe(set_stmt.as_str()))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &set_stmt, err))?;

    let outcome = async {
        (&mut *conn)
            .execute(sqlx::AssertSqlSafe(set_lock.as_str()))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &set_lock, err))?;
        if params.is_empty() {
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(sql))
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
            Ok(())
        } else {
            execute_sql_params(&mut *conn, migration, sql, params).await
        }
    }
    .await;

    let reset_stmt = (&mut *conn)
        .execute("SET statement_timeout = DEFAULT")
        .await;
    let reset_lock = (&mut *conn).execute("SET lock_timeout = DEFAULT").await;
    outcome?;
    reset_stmt?;
    reset_lock?;
    Ok(())
}

/// Checks whether a table exists in the `public` schema.
pub(crate) async fn public_table_exists<'e, E>(
    executor: E,
    table_name: &str,
) -> Result<bool, MigrationAttemptError>
where
    E: Executor<'e, Database = Postgres>,
{
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
            SELECT FROM information_schema.tables \
            WHERE table_schema = 'public' AND table_name = $1 \
         )",
    )
    .bind(table_name)
    .fetch_one(executor)
    .await?;
    Ok(exists)
}

/// `KeepOnCallTimelineHistory1799750000000`: drops `constraint_name` on
/// `table` unless it already has `confdeltype = keep_on_delete` (e.g. `'n'`
/// for `ON DELETE SET NULL`).
pub(crate) async fn drop_constraint_unless_on_delete(
    conn: &mut PgConnection,
    migration: &str,
    table: &str,
    constraint_name: &str,
    keep_on_delete: &str,
) -> Result<(), MigrationAttemptError> {
    let on_delete: Option<String> = sqlx::query_scalar(
        "SELECT constraint_row.confdeltype::text \
           FROM pg_constraint constraint_row \
          WHERE constraint_row.conname = $1 \
            AND constraint_row.conrelid = to_regclass($2)",
    )
    .bind(constraint_name)
    .bind(table)
    .fetch_optional(&mut *conn)
    .await?;

    if on_delete.as_deref() == Some(keep_on_delete) {
        return Ok(());
    }

    let escaped = constraint_name.replace('"', "\"\"");
    let sql = format!("ALTER TABLE {table} DROP CONSTRAINT IF EXISTS \"{escaped}\"");
    (&mut *conn)
        .execute(sqlx::AssertSqlSafe(sql.as_str()))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BestEffortIndexState {
    Missing,
    Valid,
    Building,
    Invalid,
}

async fn get_best_effort_index_state(
    conn: &mut PgConnection,
    table: &str,
    index_name: &str,
) -> Result<BestEffortIndexState, MigrationAttemptError> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        "SELECT x.indisvalid, \
                EXISTS ( \
                    SELECT 1 FROM pg_stat_progress_create_index p \
                    WHERE p.datname = current_database() \
                      AND (p.index_relid = x.indexrelid OR p.index_relid IS NULL) \
                ) \
           FROM pg_index x \
           JOIN pg_class c ON c.oid = x.indexrelid \
          WHERE x.indrelid = to_regclass($1) AND c.relname = $2",
    )
    .bind(table)
    .bind(index_name)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(match row {
        None => BestEffortIndexState::Missing,
        Some((true, _)) => BestEffortIndexState::Valid,
        Some((false, true)) => BestEffortIndexState::Building,
        Some((false, false)) => BestEffortIndexState::Invalid,
    })
}

async fn drop_best_effort_leftover(
    conn: &mut PgConnection,
    migration: &str,
    quoted_name: &str,
) -> bool {
    let set_lock = format!("SET lock_timeout = {LEFTOVER_DROP_LOCK_TIMEOUT_MS}");
    if (&mut *conn)
        .execute(sqlx::AssertSqlSafe(set_lock.as_str()))
        .await
        .is_err()
    {
        return false;
    }
    let drop_sql = format!("DROP INDEX CONCURRENTLY IF EXISTS {quoted_name}");
    let res = (&mut *conn)
        .execute(sqlx::AssertSqlSafe(drop_sql.as_str()))
        .await;
    let _ = (&mut *conn).execute("SET lock_timeout = DEFAULT").await;
    match res {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(
                migration,
                index = quoted_name,
                error = %err,
                "could not drop INVALID leftover index during best-effort online build"
            );
            false
        }
    }
}

/// `AddLlmLogProjectCreatedAtIndex1798300000000`: builds an optional index
/// online with 15-minute build and 2-minute lock bounds; on timeout or build
/// failure, drops any INVALID leftover and logs a warning instead of failing
/// the migration.
pub(crate) async fn create_index_best_effort(
    conn: &mut PgConnection,
    migration: &str,
    table: &str,
    name: &str,
    quoted_name: &str,
    sql: &str,
) -> Result<(), MigrationAttemptError> {
    match get_best_effort_index_state(conn, table, name).await? {
        BestEffortIndexState::Valid => return Ok(()),
        BestEffortIndexState::Building => {
            tracing::warn!(
                migration,
                index = name,
                "index is still being built by another session; leaving it to finish"
            );
            return Ok(());
        }
        BestEffortIndexState::Invalid => {
            if !drop_best_effort_leftover(conn, migration, quoted_name).await {
                tracing::warn!(
                    migration,
                    index = name,
                    "INVALID index leftover could not be dropped; skipping best-effort build"
                );
                return Ok(());
            }
        }
        BestEffortIndexState::Missing => {}
    }

    let build_result = run_long_statement(conn, migration, sql, &[]).await;
    if build_result.is_ok() {
        return Ok(());
    }
    let err = match build_result {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };

    // If the connection itself broke, propagate the error so the migration retries.
    let after = get_best_effort_index_state(conn, table, name).await?;
    if after == BestEffortIndexState::Valid {
        return Ok(());
    }
    if after == BestEffortIndexState::Invalid {
        let _ = drop_best_effort_leftover(conn, migration, quoted_name).await;
    }
    tracing::warn!(
        migration,
        index = name,
        error = %err.error,
        "best-effort online index build did not finish; continuing without failing migration"
    );
    Ok(())
}

// ============================================================================
// 1. MigrationName1767979448478 — Move TelemetryService to Service
// ============================================================================

pub(crate) async fn migrate_telemetry_service_to_service(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let run_stmt = |sql: &'static str| sql;
    for sql in [
        run_stmt(
            r#"ALTER TABLE "TelemetryException" DROP CONSTRAINT IF EXISTS "FK_6470c69cb5f53c5899c0483df5f""#,
        ),
        run_stmt(
            r#"ALTER TABLE "TelemetryUsageBilling" DROP CONSTRAINT IF EXISTS "FK_91333210492e5d2f334231468a7""#,
        ),
        run_stmt(r#"DROP INDEX IF EXISTS "public"."IDX_6470c69cb5f53c5899c0483df5""#),
        run_stmt(r#"DROP INDEX IF EXISTS "public"."IDX_91333210492e5d2f334231468a""#),
        run_stmt(
            r#"ALTER TABLE "Service" ADD COLUMN IF NOT EXISTS "retainTelemetryDataForDays" integer DEFAULT '15'"#,
        ),
    ] {
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    if public_table_exists(&mut **tx, "TelemetryService").await? {
        let sql = r#"INSERT INTO "Service" (
                "_id", "createdAt", "updatedAt", "deletedAt", "version",
                "projectId", "name", "slug", "description", "createdByUserId",
                "deletedByUserId", "serviceColor", "retainTelemetryDataForDays"
            )
            SELECT
                "_id", "createdAt", "updatedAt", "deletedAt", "version",
                "projectId", "name", "slug", "description", "createdByUserId",
                "deletedByUserId", "serviceColor", "retainTelemetryDataForDays"
            FROM "TelemetryService"
            ON CONFLICT ("_id") DO NOTHING"#;
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    if public_table_exists(&mut **tx, "TelemetryServiceLabel").await? {
        let sql = r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId")
            SELECT "telemetryServiceId", "labelId"
            FROM "TelemetryServiceLabel"
            ON CONFLICT DO NOTHING"#;
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    for sql in [
        r#"ALTER TABLE "TelemetryException" RENAME COLUMN "telemetryServiceId" TO "serviceId""#,
        r#"ALTER TABLE "TelemetryUsageBilling" RENAME COLUMN "telemetryServiceId" TO "serviceId""#,
        r#"CREATE TABLE IF NOT EXISTS "MetricTypeService" ("metricTypeId" uuid NOT NULL, "serviceId" uuid NOT NULL, CONSTRAINT "PK_21b7a84eea5b71922ac5ccc92e9" PRIMARY KEY ("metricTypeId", "serviceId"))"#,
        r#"CREATE INDEX IF NOT EXISTS "IDX_e6b6e365ad502b487cb63d2891" ON "MetricTypeService" ("metricTypeId") "#,
        r#"CREATE INDEX IF NOT EXISTS "IDX_c67839207ff53f33eb22648b56" ON "MetricTypeService" ("serviceId") "#,
    ] {
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    if public_table_exists(&mut **tx, "MetricTypeTelemetryService").await? {
        let sql = r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId")
            SELECT "metricTypeId", "telemetryServiceId"
            FROM "MetricTypeTelemetryService"
            ON CONFLICT DO NOTHING"#;
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    for sql in [
        r#"CREATE INDEX IF NOT EXISTS "IDX_08a0cfa9f184257b1e57da4cf5" ON "TelemetryException" ("serviceId") "#,
        r#"CREATE INDEX IF NOT EXISTS "IDX_b9f49cd8318a35757fc843ee90" ON "TelemetryUsageBilling" ("serviceId") "#,
        r#"ALTER TABLE "TelemetryException" ADD CONSTRAINT "FK_08a0cfa9f184257b1e57da4cf50" FOREIGN KEY ("serviceId") REFERENCES "Service"("_id") ON DELETE CASCADE ON UPDATE NO ACTION"#,
        r#"ALTER TABLE "TelemetryUsageBilling" ADD CONSTRAINT "FK_b9f49cd8318a35757fc843ee900" FOREIGN KEY ("serviceId") REFERENCES "Service"("_id") ON DELETE CASCADE ON UPDATE NO ACTION"#,
        r#"ALTER TABLE "MetricTypeService" ADD CONSTRAINT "FK_e6b6e365ad502b487cb63d28913" FOREIGN KEY ("metricTypeId") REFERENCES "MetricType"("_id") ON DELETE CASCADE ON UPDATE CASCADE"#,
        r#"ALTER TABLE "MetricTypeService" ADD CONSTRAINT "FK_c67839207ff53f33eb22648b567" FOREIGN KEY ("serviceId") REFERENCES "Service"("_id") ON DELETE CASCADE ON UPDATE CASCADE"#,
    ] {
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    Ok(())
}

// ============================================================================
// 2. MigrationName1779879993421 — Dedupe TelemetryException fingerprint
// ============================================================================

pub(crate) async fn dedupe_telemetry_exception_fingerprint(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    for sql in [
        r#"DROP INDEX IF EXISTS "public"."IDX_telemetry_exception_project_service_fingerprint""#,
        r#"ALTER TABLE "OnCallDutyPolicyScheduleLayer" ALTER COLUMN "rotation" SET DEFAULT '{"_type":"Recurring","value":{"intervalType":"Day","intervalCount":{"_type":"PositiveNumber","value":1}}}'"#,
        r#"ALTER TABLE "OnCallDutyPolicyScheduleLayer" ALTER COLUMN "restrictionTimes" SET DEFAULT '{"_type":"RestrictionTimes","value":{"restictionType":"None","dayRestrictionTimes":null,"weeklyRestrictionTimes":[]}}'"#,
    ] {
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
    }

    let duplicate_keys: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT "projectId", "serviceId", "fingerprint"
             FROM "TelemetryException"
            WHERE "projectId" IS NOT NULL
              AND "serviceId" IS NOT NULL
              AND "fingerprint" IS NOT NULL
         GROUP BY "projectId", "serviceId", "fingerprint"
           HAVING COUNT(*) > 1"#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let delete_sql = r#"DELETE FROM "TelemetryException"
        WHERE "projectId" = $1
          AND "serviceId" = $2
          AND "fingerprint" = $3
          AND "_id" <> (
            SELECT "_id" FROM "TelemetryException"
            WHERE "projectId" = $1
              AND "serviceId" = $2
              AND "fingerprint" = $3
            ORDER BY "lastSeenAt" DESC NULLS LAST, "_id" DESC
            LIMIT 1
          )"#;

    for (project_id, service_id, fingerprint) in duplicate_keys {
        sqlx::query(delete_sql)
            .bind(project_id)
            .bind(service_id)
            .bind(&fingerprint)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, delete_sql, err))?;
    }

    let create_idx = r#"CREATE UNIQUE INDEX IF NOT EXISTS "IDX_1f55d43a0b73e883bb226158c7" ON "TelemetryException" ("projectId", "serviceId", "fingerprint") "#;
    (&mut **tx)
        .execute(sqlx::AssertSqlSafe(create_idx))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, create_idx, err))?;
    Ok(())
}

// ============================================================================
// 3. AddInventoryItemProjectEntityKeyIndex1795200000000
// ============================================================================

pub(crate) async fn add_inventory_item_project_entity_key_index(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    (&mut **tx)
        .execute("SET LOCAL statement_timeout = DEFAULT")
        .await?;
    (&mut **tx).execute("SET LOCAL lock_timeout = '5s'").await?;

    let existing: Vec<bool> = sqlx::query_scalar(
        "SELECT x.indisvalid \
           FROM pg_index x \
           JOIN pg_class c ON c.oid = x.indexrelid \
           JOIN pg_namespace n ON n.oid = c.relnamespace \
          WHERE c.relname = $1 AND n.nspname = current_schema()",
    )
    .bind(INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX)
    .fetch_all(&mut **tx)
    .await?;

    if existing.iter().any(|is_valid| *is_valid) {
        return Ok(());
    }

    if !existing.is_empty() {
        let building: Option<i32> = sqlx::query_scalar(
            "SELECT 1 \
               FROM pg_stat_progress_create_index p \
               JOIN pg_class c ON c.oid = p.index_relid \
               JOIN pg_namespace n ON n.oid = c.relnamespace \
              WHERE c.relname = $1 AND n.nspname = current_schema() \
              LIMIT 1",
        )
        .bind(INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX)
        .fetch_optional(&mut **tx)
        .await?;

        if building.is_some() {
            tracing::warn!(
                migration,
                index = INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX,
                "online build of InventoryItem index is in progress; leaving it to finish"
            );
            return Ok(());
        }

        let drop_sql =
            format!(r#"DROP INDEX IF EXISTS "{INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX}""#);
        (&mut **tx)
            .execute(sqlx::AssertSqlSafe(drop_sql.as_str()))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &drop_sql, err))?;
    }

    let stats: Option<(Option<f64>, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT c.reltuples::float8, c.relpages::float8, \
                (pg_relation_size(c.oid) / current_setting('block_size')::int)::float8 \
           FROM pg_class c \
           JOIN pg_namespace n ON n.oid = c.relnamespace \
          WHERE c.relname = 'InventoryItem' AND n.nspname = current_schema()",
    )
    .fetch_optional(&mut **tx)
    .await?;

    let estimated_rows = match stats {
        Some((Some(reltuples), Some(relpages), Some(pages)))
            if reltuples.is_finite()
                && reltuples >= 0.0
                && relpages.is_finite()
                && pages.is_finite()
                && (relpages > 0.0 || pages == 0.0) =>
        {
            if relpages > 0.0 {
                reltuples.max((reltuples / relpages) * pages)
            } else {
                reltuples
            }
        }
        _ => {
            let count: i32 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::int FROM (SELECT 1 FROM "InventoryItem" LIMIT $1) bounded"#,
            )
            .bind(1_000_001_i64)
            .fetch_one(&mut **tx)
            .await?;
            f64::from(count)
        }
    };

    if estimated_rows > INVENTORY_ITEM_INLINE_INDEX_MAX_ROWS {
        tracing::warn!(
            migration,
            estimated_rows = estimated_rows.round(),
            index = INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX,
            "InventoryItem exceeds inline index build limit; skipping inline build"
        );
        return Ok(());
    }

    let create_sql = format!(
        r#"CREATE INDEX IF NOT EXISTS "{INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX}" ON "InventoryItem" ("projectId", "entityKey")"#
    );
    (&mut **tx)
        .execute(sqlx::AssertSqlSafe(create_sql.as_str()))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &create_sql, err))?;
    Ok(())
}

// ============================================================================
// 8. BackfillMonitorNetworkDevice1809163100000
// ============================================================================

pub(crate) async fn backfill_monitor_network_device(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let page_sql = r#"WITH "page" AS (
        SELECT "Monitor"."_id", "Monitor"."projectId", "Monitor"."monitorSteps"
          FROM "Monitor"
         WHERE "Monitor"."monitorType" = 'Network Device'
           AND "Monitor"."deletedAt" IS NULL
           AND "Monitor"."projectId" IS NOT NULL
           AND ($1::uuid IS NULL OR "Monitor"."_id" > $1::uuid)
      ORDER BY "Monitor"."_id"
         LIMIT 1000
      ), "written" AS (
        INSERT INTO "MonitorNetworkDevice" ("projectId", "monitorId", "networkDeviceId", "version")
        SELECT "page"."projectId", "page"."_id", device_id, 1
          FROM "page"
    CROSS JOIN LATERAL "monitor_network_device_ids_1809163000000"("page"."monitorSteps") AS device_id
        ON CONFLICT ("monitorId", "networkDeviceId") DO NOTHING
        RETURNING 1
      )
      SELECT
        (SELECT "_id" FROM "page" ORDER BY "_id" DESC LIMIT 1) AS "lastId",
        (SELECT count(*) FROM "page")::bigint AS "monitors""#;

    let mut after: Option<Uuid> = None;
    loop {
        let (last_id, monitors): (Option<Uuid>, i64) = sqlx::query_as(page_sql)
            .bind(after)
            .fetch_one(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, page_sql, err))?;

        let Some(next_id) = last_id else {
            return Ok(());
        };
        if Some(next_id) == after || monitors < MONITOR_NETWORK_DEVICE_BACKFILL_PAGE_SIZE {
            return Ok(());
        }
        after = Some(next_id);
    }
}

// ============================================================================
// 9. RemoveSampleProject1809180800000
// ============================================================================

async fn has_column(
    conn: &mut PgConnection,
    table: &str,
    column: &str,
) -> Result<bool, MigrationAttemptError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
           SELECT 1 FROM information_schema.columns \
            WHERE table_schema = current_schema() \
              AND table_name = $1 \
              AND column_name = $2 \
         )",
    )
    .bind(table)
    .bind(column)
    .fetch_one(&mut *conn)
    .await?;
    Ok(exists)
}

async fn run_long_delete_by_id(
    conn: &mut PgConnection,
    migration: &str,
    sql: &str,
    id: Uuid,
) -> Result<(), MigrationAttemptError> {
    let set_stmt = format!("SET statement_timeout = {LONG_STATEMENT_TIMEOUT_MS}");
    let set_lock = format!("SET lock_timeout = {LONG_LOCK_TIMEOUT_MS}");
    (&mut *conn)
        .execute(sqlx::AssertSqlSafe(set_stmt.as_str()))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &set_stmt, err))?;

    let outcome: Result<(), MigrationAttemptError> = async {
        (&mut *conn)
            .execute(sqlx::AssertSqlSafe(set_lock.as_str()))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &set_lock, err))?;
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
        Ok(())
    }
    .await;

    let reset_stmt = (&mut *conn)
        .execute("SET statement_timeout = DEFAULT")
        .await;
    let reset_lock = (&mut *conn).execute("SET lock_timeout = DEFAULT").await;
    outcome?;
    reset_stmt?;
    reset_lock?;
    Ok(())
}

pub(crate) async fn remove_sample_project(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let people: Vec<Uuid> = if has_column(conn, "User", "sampleProjectId").await? {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE "sampleProjectId" IS NOT NULL ORDER BY "_id""#,
        )
        .fetch_all(&mut *conn)
        .await?
    } else {
        Vec::new()
    };

    let samples: Vec<Uuid> = if has_column(conn, "Project", "isSampleProject").await? {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project" WHERE "isSampleProject" = true ORDER BY "_id""#,
        )
        .fetch_all(&mut *conn)
        .await?
    } else {
        Vec::new()
    };

    for person_id in people {
        run_long_delete_by_id(
            conn,
            migration,
            r#"DELETE FROM "User" WHERE "_id" = $1 AND "sampleProjectId" IS NOT NULL"#,
            person_id,
        )
        .await?;
    }

    for sample_id in samples {
        run_long_delete_by_id(
            conn,
            migration,
            r#"DELETE FROM "Project" WHERE "_id" = $1 AND "isSampleProject" = true"#,
            sample_id,
        )
        .await?;
    }

    Ok(())
}

// ============================================================================
// 10. MakeEscalationRuleRespondersUnique1809187100000
// ============================================================================

struct ResponderUniqueSpec {
    table: &'static str,
    columns: &'static [&'static str],
    index_name: &'static str,
    index_quoted: &'static str,
    index_sql: &'static str,
}

const RESPONDER_UNIQUE_SPECS: &[ResponderUniqueSpec] = &[
    ResponderUniqueSpec {
        table: "OnCallDutyPolicyEscalationRuleSchedule",
        columns: &[
            "onCallDutyPolicyEscalationRuleId",
            "onCallDutyPolicyScheduleId",
            "pageNextInRotation",
        ],
        index_name: "IDX_OnCallDutyPolicyEscalationRuleSchedule_rule_schedule",
        index_quoted: r#""IDX_OnCallDutyPolicyEscalationRuleSchedule_rule_schedule""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_OnCallDutyPolicyEscalationRuleSchedule_rule_schedule" ON "OnCallDutyPolicyEscalationRuleSchedule" ("onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "pageNextInRotation") WHERE "deletedAt" IS NULL"#,
    },
    ResponderUniqueSpec {
        table: "OnCallDutyPolicyEscalationRuleTeam",
        columns: &["onCallDutyPolicyEscalationRuleId", "teamId"],
        index_name: "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team",
        index_quoted: r#""IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team" ON "OnCallDutyPolicyEscalationRuleTeam" ("onCallDutyPolicyEscalationRuleId", "teamId") WHERE "deletedAt" IS NULL"#,
    },
    ResponderUniqueSpec {
        table: "OnCallDutyPolicyEscalationRuleUser",
        columns: &["onCallDutyPolicyEscalationRuleId", "userId"],
        index_name: "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user",
        index_quoted: r#""IDX_OnCallDutyPolicyEscalationRuleUser_rule_user""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user" ON "OnCallDutyPolicyEscalationRuleUser" ("onCallDutyPolicyEscalationRuleId", "userId") WHERE "deletedAt" IS NULL"#,
    },
];

pub(crate) async fn make_escalation_rule_responders_unique(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    for spec in RESPONDER_UNIQUE_SPECS {
        let cols = spec
            .columns
            .iter()
            .map(|c| format!(r#""{c}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let resp_cols = spec
            .columns
            .iter()
            .map(|c| format!(r#"responder."{c}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let named = spec
            .columns
            .iter()
            .map(|c| format!(r#""{c}" IS NOT NULL"#))
            .collect::<Vec<_>>()
            .join(" AND ");
        let soft_delete_sql = format!(
            r#"WITH "duplicated" AS (
                SELECT {cols}
                  FROM "{table}"
                 WHERE "deletedAt" IS NULL AND {named}
              GROUP BY {cols}
                HAVING COUNT(*) > 1
              ),
              "ranked" AS (
                SELECT responder."_id",
                       ROW_NUMBER() OVER (
                         PARTITION BY {resp_cols}
                         ORDER BY responder."createdAt" ASC, responder."_id" ASC
                       ) AS "place"
                  FROM "{table}" responder
            INNER JOIN "duplicated" USING ({cols})
                 WHERE responder."deletedAt" IS NULL
              )
              UPDATE "{table}" newer
                 SET "deletedAt" = now()
                FROM "ranked"
               WHERE newer."_id" = "ranked"."_id" AND "ranked"."place" > 1"#,
            table = spec.table
        );

        for attempt in 1..=MAX_DUPLICATE_MERGE_ATTEMPTS {
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(soft_delete_sql.as_str()))
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, &soft_delete_sql, err)
                })?;

            match ensure_index_online(
                conn,
                migration,
                spec.index_name,
                spec.index_quoted,
                spec.index_sql,
            )
            .await
            {
                Ok(()) => break,
                Err(err) => {
                    if err.is_unique_violation && attempt < MAX_DUPLICATE_MERGE_ATTEMPTS {
                        tracing::warn!(
                            table = spec.table,
                            attempt = attempt + 1,
                            max_attempts = MAX_DUPLICATE_MERGE_ATTEMPTS,
                            "duplicate escalation responder added during index build; retrying"
                        );
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_sql_param_deserializes_all_variants() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::from_str::<BridgeSqlParam>(r#"{"type":"null"}"#)?,
            BridgeSqlParam::Null
        );
        assert_eq!(
            serde_json::from_str::<BridgeSqlParam>(r#"{"type":"text","value":"abc"}"#)?,
            BridgeSqlParam::Text("abc".into())
        );
        assert_eq!(
            serde_json::from_str::<BridgeSqlParam>(r#"{"type":"bool","value":true}"#)?,
            BridgeSqlParam::Bool(true)
        );
        assert_eq!(
            serde_json::from_str::<BridgeSqlParam>(r#"{"type":"int","value":42}"#)?,
            BridgeSqlParam::Int(42)
        );
        assert_eq!(
            serde_json::from_str::<BridgeSqlParam>(r#"{"type":"textArray","value":["a","b"]}"#)?,
            BridgeSqlParam::TextArray(vec!["a".into(), "b".into()])
        );
        Ok(())
    }
}
