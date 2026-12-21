//! Custom runtime handlers for historical TypeORM schema migrations that read
//! database state before deciding what to write.
//!
//! Every handler mirrors the exact behavior of its original TypeScript
//! migration in tag `18.7.6` so any existing OneUptime database (back to
//! `InitialMigration1717605043663`) upgrades directly in Rust with full data
//! fidelity.

use crate::bridge_18x::ensure_index_online;
use crate::schema_migrations::MigrationAttemptError;
use crate::PgError;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::{Connection, Executor, PgConnection, Postgres, Row, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const LONG_STATEMENT_TIMEOUT_MS: u64 = 15 * 60 * 1_000;
const LONG_LOCK_TIMEOUT_MS: u64 = 2 * 60 * 1_000;
const LEFTOVER_DROP_LOCK_TIMEOUT_MS: u64 = 5 * 1_000;
const INVENTORY_ITEM_INLINE_INDEX_MAX_ROWS: f64 = 1_000_000.0;
const INVENTORY_ITEM_PROJECT_ENTITY_KEY_INDEX: &str = "IDX_INVENTORY_ITEM_PROJECT_ENTITY_KEY";
const CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH: usize = 64;
const CUSTOM_FIELD_VARIABLE_KEY_FALLBACK: &str = "field";
const CUSTOM_FIELD_BACKFILL_BATCH_SIZE: usize = 500;
const FORM_FIELD_LABEL_MAX_LENGTH: usize = 200;
const FORM_FIELD_HELP_TEXT_MAX_LENGTH: usize = 1000;
const MAX_DUPLICATE_MERGE_ATTEMPTS: usize = 5;
const MAX_TWIN_RECURSION_DEPTH: usize = 4;
const LIVE_ROWS_ONLY_PREDICATE: &str = r#"("deletedAt" IS NULL)"#;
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
// 4. AddIncidentCustomFieldCreateAndNotificationSettings1795800000000
// ============================================================================

fn transliterate_special_letter(ch: char) -> Option<&'static str> {
    match ch {
        'ß' | 'ẞ' => Some("ss"),
        'æ' | 'Æ' => Some("ae"),
        'œ' | 'Œ' => Some("oe"),
        'ø' | 'Ø' => Some("o"),
        'đ' | 'Đ' | 'ð' | 'Ð' => Some("d"),
        'þ' | 'Þ' => Some("th"),
        'ł' | 'Ł' => Some("l"),
        'ı' => Some("i"),
        'ħ' | 'Ħ' => Some("h"),
        'ŧ' | 'Ŧ' => Some("t"),
        'ŋ' | 'Ŋ' => Some("ng"),
        'ĸ' => Some("k"),
        _ => None,
    }
}

pub(crate) fn transliterate_to_ascii(text: &str) -> String {
    let mut expanded = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(rep) = transliterate_special_letter(ch) {
            expanded.push_str(rep);
        } else {
            expanded.push(ch);
        }
    }
    expanded
        .nfkd()
        .filter(|ch| !is_combining_mark(*ch))
        .collect()
}

fn trim_key_to_length(key: &str, max_len: usize) -> String {
    let cut: String = key.chars().take(max_len).collect();
    cut.trim_end_matches('_').to_string()
}

pub(crate) fn make_custom_field_variable_key_base(name: &str) -> String {
    let ascii = transliterate_to_ascii(name);
    let mut words = String::with_capacity(ascii.len());
    let mut prev_sep = true;
    for ch in ascii.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            words.push(lower);
            prev_sep = false;
        } else if !prev_sep {
            words.push('_');
            prev_sep = true;
        }
    }
    let words = words.trim_matches('_');
    let trimmed = trim_key_to_length(words, CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
    if trimmed.is_empty() {
        CUSTOM_FIELD_VARIABLE_KEY_FALLBACK.to_string()
    } else {
        trimmed
    }
}

pub(crate) fn generate_custom_field_variable_key(name: &str, taken: &HashSet<String>) -> String {
    let base = make_custom_field_variable_key_base(name);
    if !taken.contains(&base) {
        return base;
    }
    for suffix in 2..=(taken.len() + 2) {
        let ending = format!("_{suffix}");
        let max_prefix = CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH.saturating_sub(ending.len());
        let candidate = format!("{}{}", trim_key_to_length(&base, max_prefix), ending);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!(
        "{CUSTOM_FIELD_VARIABLE_KEY_FALLBACK}_{}",
        taken.len().saturating_add(2)
    )
}

/// Backfills missing `"IncidentCustomField"."variableKey"` values directly on a
/// live [`sqlx::PgPool`] (used by both the historical schema migration
/// `AddIncidentCustomFieldCreateAndNotificationSettings1795800000000` and the
/// pre-17.0.0 data migration `BackfillIncidentCustomFieldVariableKeys`).
pub async fn backfill_incident_custom_field_variable_keys_on_pool(
    pool: &sqlx::PgPool,
    migration: &str,
) -> Result<(), crate::PgError> {
    let mut tx = pool.begin().await?;
    backfill_incident_custom_field_variable_keys(&mut tx, migration)
        .await
        .map_err(|err| err.error)?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn backfill_incident_custom_field_variable_keys(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let rows: Vec<(Uuid, Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "name", "variableKey"
             FROM "IncidentCustomField"
         ORDER BY "projectId" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut taken_by_project: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for (_, project_id, _, variable_key) in &rows {
        let entry = taken_by_project.entry(*project_id).or_default();
        if let Some(key) = variable_key.as_deref().filter(|k| !k.is_empty()) {
            entry.insert(key.to_string());
        }
    }

    let mut assignments: Vec<(Uuid, String)> = Vec::new();
    for (id, project_id, name, variable_key) in rows {
        if variable_key.as_deref().is_some_and(|k| !k.is_empty()) {
            continue;
        }
        let taken = taken_by_project.entry(project_id).or_default();
        let generated = generate_custom_field_variable_key(name.as_deref().unwrap_or(""), taken);
        taken.insert(generated.clone());
        assignments.push((id, generated));
    }

    let update_sql = r#"UPDATE "IncidentCustomField" AS "field"
        SET "variableKey" = "keys"."variableKey"
       FROM UNNEST($1::uuid[], $2::varchar[]) AS "keys"("_id", "variableKey")
      WHERE "field"."_id" = "keys"."_id" AND "field"."variableKey" IS NULL"#;

    for chunk in assignments.chunks(CUSTOM_FIELD_BACKFILL_BATCH_SIZE) {
        let ids: Vec<Uuid> = chunk.iter().map(|(id, _)| *id).collect();
        let keys: Vec<&str> = chunk.iter().map(|(_, k)| k.as_str()).collect();
        sqlx::query(update_sql)
            .bind(&ids)
            .bind(&keys)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, update_sql, err))?;
    }

    Ok(())
}

// ============================================================================
// 5. MigrateIncidentFormsToForms1797400000000
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct LegacyIncidentFormInput {
    pub description_setting: Option<String>,
    pub allow_reporter_to_choose_severity: bool,
    pub incident_severity_id: Option<Uuid>,
    pub incident_template_id: Option<Uuid>,
    pub custom_field_settings: Option<serde_json::Value>,
    pub is_reporter_details_required: Option<bool>,
}

#[derive(Debug, Clone)]
pub(crate) struct LegacyIncidentCustomFieldInput {
    pub id: Uuid,
    pub name: Option<String>,
    pub description: Option<String>,
    pub variable_key: Option<String>,
    pub sort_order: Option<i32>,
}

fn read_custom_field_settings(
    value: Option<&serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let Some(val) = value else {
        return serde_json::Map::new();
    };
    match val {
        serde_json::Value::Object(map) => map.clone(),
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|parsed| parsed.as_object().cloned())
            .unwrap_or_default(),
        _ => serde_json::Map::new(),
    }
}

pub(crate) fn convert_legacy_incident_form<F>(
    form: &LegacyIncidentFormInput,
    custom_fields: &[LegacyIncidentCustomFieldInput],
    mut generate_id: F,
) -> (serde_json::Value, serde_json::Value)
where
    F: FnMut() -> String,
{
    let mut fields: Vec<serde_json::Value> = Vec::new();

    // 1. Title — always asked, required.
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "TargetField",
        "label": "Title",
        "helpText": "A short summary of what is wrong.",
        "isRequired": true,
        "targetField": "title",
    }));

    // 2. Description — unless Hidden.
    if form.description_setting.as_deref() != Some("Hidden") {
        fields.push(serde_json::json!({
            "id": generate_id(),
            "source": "TargetField",
            "label": "Description",
            "helpText": "What happened, who is affected and what you have tried.",
            "isRequired": form.description_setting.as_deref() == Some("Required"),
            "targetField": "description",
        }));
    }

    // 3. Severity — when reporter could choose one.
    if form.allow_reporter_to_choose_severity {
        fields.push(serde_json::json!({
            "id": generate_id(),
            "source": "TargetField",
            "label": "Severity",
            "isRequired": false,
            "targetField": "incidentSeverityId",
        }));
    }

    // 4. Custom fields listed as Required or Optional, ordered by (sortOrder, _id).
    let settings = read_custom_field_settings(form.custom_field_settings.as_ref());
    let mut asked: Vec<(&LegacyIncidentCustomFieldInput, bool)> = custom_fields
        .iter()
        .filter_map(|cf| {
            let key = cf.variable_key.as_deref()?;
            let name = cf.name.as_deref().filter(|n| !n.is_empty())?;
            let _ = name;
            let setting = settings.get(key)?.as_str()?;
            if setting == "Required" || setting == "Optional" {
                Some((cf, setting == "Required"))
            } else {
                None
            }
        })
        .collect();

    asked.sort_by(|(a, _), (b, _)| {
        let ord_a = a.sort_order.map(i64::from).unwrap_or(i64::MAX);
        let ord_b = b.sort_order.map(i64::from).unwrap_or(i64::MAX);
        ord_a
            .cmp(&ord_b)
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });

    for (cf, is_required) in asked {
        let label: String = cf
            .name
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(FORM_FIELD_LABEL_MAX_LENGTH)
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_string(), serde_json::Value::String(generate_id()));
        obj.insert(
            "source".to_string(),
            serde_json::Value::String("TargetCustomField".to_string()),
        );
        obj.insert("label".to_string(), serde_json::Value::String(label));
        obj.insert(
            "isRequired".to_string(),
            serde_json::Value::Bool(is_required),
        );
        obj.insert(
            "customFieldId".to_string(),
            serde_json::Value::String(cf.id.to_string().to_lowercase()),
        );
        if let Some(desc) = cf
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            let help: String = desc.chars().take(FORM_FIELD_HELP_TEXT_MAX_LENGTH).collect();
            obj.insert("helpText".to_string(), serde_json::Value::String(help));
        }
        fields.push(serde_json::Value::Object(obj));
    }

    // 5. Submitter Name & Email.
    let reporter_required = form.is_reporter_details_required != Some(false);
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "Submitter",
        "label": "Your Name",
        "isRequired": reporter_required,
        "submitterField": "Name",
    }));
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "Submitter",
        "label": "Your Email",
        "isRequired": reporter_required,
        "submitterField": "Email",
    }));

    // On Submit targetSettings.
    let mut target_settings = serde_json::Map::new();
    if let Some(sev_id) = form.incident_severity_id {
        target_settings.insert(
            "incidentSeverityId".to_string(),
            serde_json::Value::String(sev_id.to_string().to_lowercase()),
        );
    }
    if let Some(tpl_id) = form.incident_template_id {
        target_settings.insert(
            "incidentTemplateId".to_string(),
            serde_json::Value::String(tpl_id.to_string().to_lowercase()),
        );
    }

    (
        serde_json::Value::Array(fields),
        serde_json::Value::Object(target_settings),
    )
}

pub(crate) async fn convert_legacy_incident_forms(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "updatedAt", "version", "projectId", "name",
                  "description", "isEnabled", "shareKey", "incidentSeverityId",
                  "allowReporterToChooseSeverity", "incidentTemplateId",
                  "descriptionSetting", "customFieldSettings",
                  "isReporterDetailsRequired", "successMessage", "ipWhitelist",
                  "createdByUserId"
             FROM "IncidentForm""#,
    )
    .fetch_all(&mut **tx)
    .await?;

    if rows.is_empty() {
        return Ok(());
    }

    let mut project_ids_set = BTreeSet::new();
    for row in &rows {
        let project_id: Uuid = row.try_get("projectId")?;
        project_ids_set.insert(project_id);
    }
    let project_ids: Vec<Uuid> = project_ids_set.into_iter().collect();

    let cf_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "description", "variableKey", "sortOrder"
             FROM "IncidentCustomField"
            WHERE "projectId" = ANY($1::uuid[])"#,
    )
    .bind(&project_ids)
    .fetch_all(&mut **tx)
    .await?;

    let mut custom_fields_by_project: HashMap<Uuid, Vec<LegacyIncidentCustomFieldInput>> =
        HashMap::new();
    for row in cf_rows {
        let project_id: Uuid = row.try_get("projectId")?;
        custom_fields_by_project
            .entry(project_id)
            .or_default()
            .push(LegacyIncidentCustomFieldInput {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                variable_key: row.try_get("variableKey")?,
                sort_order: row.try_get("sortOrder")?,
            });
    }

    let insert_sql = r#"INSERT INTO "Form" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "name",
            "description", "isEnabled", "shareKey", "targetType", "fields",
            "targetSettings", "successMessage", "ipWhitelist", "createdByUserId"
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'Incident', $10::jsonb, $11::jsonb, $12, $13, $14)"#;

    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        let updated_at: DateTime<Utc> = row.try_get("updatedAt")?;
        let version: i32 = row.try_get("version")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let name: String = row.try_get("name")?;
        let description: Option<String> = row.try_get("description")?;
        let is_enabled: bool = row.try_get("isEnabled")?;
        let share_key: Uuid = row.try_get("shareKey")?;
        let incident_severity_id: Option<Uuid> = row.try_get("incidentSeverityId")?;
        let allow_sev: Option<bool> = row.try_get("allowReporterToChooseSeverity")?;
        let incident_template_id: Option<Uuid> = row.try_get("incidentTemplateId")?;
        let description_setting: Option<String> = row.try_get("descriptionSetting")?;
        let custom_field_settings: Option<serde_json::Value> =
            row.try_get("customFieldSettings")?;
        let is_reporter_details_required: Option<bool> =
            row.try_get("isReporterDetailsRequired")?;
        let success_message: Option<String> = row.try_get("successMessage")?;
        let ip_whitelist: Option<String> = row.try_get("ipWhitelist")?;
        let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId")?;

        let form_input = LegacyIncidentFormInput {
            description_setting,
            allow_reporter_to_choose_severity: allow_sev.unwrap_or(false),
            incident_severity_id,
            incident_template_id,
            custom_field_settings,
            is_reporter_details_required,
        };
        let project_cfs = custom_fields_by_project
            .get(&project_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (fields_json, target_settings_json) =
            convert_legacy_incident_form(&form_input, project_cfs, || Uuid::new_v4().to_string());

        sqlx::query(insert_sql)
            .bind(id)
            .bind(created_at)
            .bind(updated_at)
            .bind(version)
            .bind(project_id)
            .bind(&name)
            .bind(&description)
            .bind(is_enabled)
            .bind(share_key)
            .bind(sqlx::types::Json(&fields_json))
            .bind(sqlx::types::Json(&target_settings_json))
            .bind(&success_message)
            .bind(&ip_whitelist)
            .bind(created_by_user_id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, insert_sql, err))?;
    }

    Ok(())
}

// ============================================================================
// 6. MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000
//    (DuplicateRowMerge + ExceptionTwinMerge + ExceptionTakeIn)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ColumnsTakenTogetherSpec {
    columns: &'static [&'static str],
    where_sql: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct HostMergeSpec {
    table: &'static str,
    latest_of: &'static [&'static str],
    index_name: &'static str,
    index_quoted: &'static str,
    index_sql: &'static str,
}

const HOST_ID_COLUMNS_WITHOUT_FK: &[(&str, &str)] = &[
    ("ResourceAiAgent", "resourceId"),
    ("AutoRemediationSuggestion", "resourceId"),
    ("RecommendationDismissal", "resourceId"),
    ("RunnerJob", "resourceId"),
    ("InventoryItem", "resourceId"),
    ("TelemetryException", "primaryEntityId"),
    ("TelemetryUsageBilling", "primaryEntityId"),
];

const REPORTED_BY_EVERY_HOST_AGENT: &[&str] = &[
    "lastSeenAt",
    "otelCollectorStatus",
    "agentVersion",
    "osType",
    "osVersion",
];

const HOST_LATEST_OF: &[&str] = &[
    "lastSeenAt",
    "otelCollectorStatus",
    "agentVersion",
    "osType",
    "osVersion",
    "hostId",
    "hostArch",
    "hostType",
    "hostIpAddresses",
    "cpuCores",
    "totalMemoryBytes",
    "processCount",
    "containerRuntime",
    "dockerHostId",
    "kubernetesClusterId",
    "proxmoxClusterId",
    "deploymentEnvironment",
    "runtimeName",
    "runtimeVersion",
    "cloudProvider",
    "cloudPlatform",
    "cloudRegion",
    "cloudAccountId",
    "collectorInstanceUid",
    "collectorLastContactAt",
    "collectorRegisteredAt",
    "collectorConfigId",
    "collectorConfigVersionId",
    "collectorConfigHash",
    "collectorConfigStatus",
    "collectorConfigError",
    "collectorFailedConfigHash",
    "isCollectorHealthy",
    "collectorHealthError",
    "collectorHostFeatures",
];

const HOST_SET_BY_A_PERSON: &[&str] = &[
    "description",
    "retainTelemetryDataForDays",
    "telemetryRetentionConfig",
];

const HOST_TAKEN_TOGETHER: &[ColumnsTakenTogetherSpec] = &[
    ColumnsTakenTogetherSpec {
        columns: &["isArchived", "archivedAt", "archivedByUserId"],
        where_sql: r#"member."isArchived" IS NOT TRUE"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &[
            "isAiInvestigationEnabled",
            "aiRemediationMode",
            "aiCommandAllowlist",
            "aiAccessConfiguredAt",
        ],
        where_sql: r#"member."aiAccessConfiguredAt" IS NOT NULL"#,
    },
];

const HOST_MERGE_SPECS: &[HostMergeSpec] = &[
    HostMergeSpec {
        table: "DockerHost",
        latest_of: REPORTED_BY_EVERY_HOST_AGENT,
        index_name: "IDX_docker_host_project_lower_host_identifier",
        index_quoted: r#""IDX_docker_host_project_lower_host_identifier""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_docker_host_project_lower_host_identifier" ON "DockerHost" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
    },
    HostMergeSpec {
        table: "PodmanHost",
        latest_of: REPORTED_BY_EVERY_HOST_AGENT,
        index_name: "IDX_podman_host_project_lower_host_identifier",
        index_quoted: r#""IDX_podman_host_project_lower_host_identifier""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_podman_host_project_lower_host_identifier" ON "PodmanHost" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
    },
    HostMergeSpec {
        table: "Host",
        latest_of: HOST_LATEST_OF,
        index_name: "IDX_host_project_lower_host_identifier",
        index_quoted: r#""IDX_host_project_lower_host_identifier""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_host_project_lower_host_identifier" ON "Host" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
    },
];

const EXCEPTION_KEPT_OR_FIRST_OF: &[&str] = &[
    "message",
    "stackTrace",
    "exceptionType",
    "environment",
    "primaryEntityType",
    "aiClassification",
    "aiFixDeclinedAt",
];

const EXCEPTION_TAKEN_TOGETHER: &[ColumnsTakenTogetherSpec] = &[
    ColumnsTakenTogetherSpec {
        columns: &[
            "isArchived",
            "markedAsArchivedAt",
            "markedAsArchivedByUserId",
        ],
        where_sql: r#"member."isArchived" IS NOT TRUE"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &["assignToUserId", "assignToTeamId"],
        where_sql: r#"member."assignToUserId" IS NOT NULL OR member."assignToTeamId" IS NOT NULL"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &["aiExplanation", "aiExplanationGeneratedAt"],
        where_sql: r#"member."aiExplanation" IS NOT NULL"#,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionTriage {
    pub is_resolved: bool,
    pub marked_as_resolved_at: Option<DateTime<Utc>>,
    pub marked_as_resolved_by_user_id: Option<Uuid>,
    pub resolved_in_release_after: Option<String>,
    pub regressed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionCopyTriage {
    pub triage: ExceptionTriage,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_seen_in_release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionErrorClass {
    pub error_class: Option<String>,
    pub error_class_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionCounts {
    pub occurance_count: i32,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    pub unhandled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ExceptionTakeIn {
    pub occurance_count: i32,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub first_seen_in_release: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_seen_in_release: String,
    pub unhandled: bool,
}

#[derive(Debug, Clone)]
struct ExceptionRow {
    id: Uuid,
    counts: ExceptionCounts,
    copy_triage: ExceptionCopyTriage,
    error_class: ExceptionErrorClass,
    merged_into_id: Option<Uuid>,
}

fn rank_error_class_source(source: Option<&str>) -> u8 {
    match source.unwrap_or("") {
        "declared" => 3,
        "manual" => 2,
        "ai" => 1,
        _ => 0,
    }
}

pub(crate) fn fold_twin_error_class(
    kept: &ExceptionErrorClass,
    twin: &ExceptionErrorClass,
) -> ExceptionErrorClass {
    if rank_error_class_source(twin.error_class_source.as_deref())
        > rank_error_class_source(kept.error_class_source.as_deref())
    {
        twin.clone()
    } else {
        kept.clone()
    }
}

fn earliest_dt(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, other) => other,
        (other, None) => other,
        (Some(x), Some(y)) => Some(if x <= y { x } else { y }),
    }
}

fn latest_dt(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, other) => other,
        (other, None) => other,
        (Some(x), Some(y)) => Some(if x >= y { x } else { y }),
    }
}

pub(crate) fn take_in(
    total: &ExceptionTakeIn,
    other: &ExceptionCounts,
    occurance_count: i32,
) -> ExceptionTakeIn {
    let mut result = total.clone();
    result.occurance_count = result
        .occurance_count
        .saturating_add(occurance_count.max(0));
    result.first_seen_at = earliest_dt(result.first_seen_at, other.first_seen_at);
    if let Some(ref rel) = other.first_seen_in_release {
        if !rel.is_empty()
            && result.first_seen_at == other.first_seen_at
            && other.first_seen_at.is_some()
        {
            result.first_seen_in_release = rel.clone();
        }
    }
    result.last_seen_at = latest_dt(result.last_seen_at, other.last_seen_at);
    if let Some(ref rel) = other.last_seen_in_release {
        if !rel.is_empty()
            && result.last_seen_at == other.last_seen_at
            && other.last_seen_at.is_some()
        {
            result.last_seen_in_release = rel.clone();
        }
    }
    result.unhandled = result.unhandled || other.unhandled;
    result
}

fn resolved_time_of(copy: &ExceptionCopyTriage) -> Option<DateTime<Utc>> {
    copy.triage.marked_as_resolved_at.or(copy.last_seen_at)
}

pub(crate) fn reopens_resolution(
    resolved: &ExceptionCopyTriage,
    seen_at: Option<DateTime<Utc>>,
    seen_in_release: Option<&str>,
) -> bool {
    let Some(seen_at) = seen_at else {
        return false;
    };
    if let Some(resolved_at) = resolved_time_of(resolved) {
        if seen_at <= resolved_at {
            return false;
        }
    }
    let release_after = resolved
        .triage
        .resolved_in_release_after
        .as_deref()
        .unwrap_or("");
    if release_after.is_empty() {
        return true;
    }
    let release = seen_in_release.unwrap_or("");
    !release.is_empty() && release != release_after
}

type ReopenTimestamps = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);
type UniqueIndexRow = (String, Vec<String>, bool, Option<String>, bool);

fn came_back_at(
    resolved: &ExceptionCopyTriage,
    reopened_by: &[ReopenTimestamps],
) -> Option<DateTime<Utc>> {
    let resolved_at = resolved_time_of(resolved);
    let mut came_back: Option<DateTime<Utc>> = None;
    for &(regressed_at, last_seen_at) in reopened_by {
        let known = match (regressed_at, resolved_at) {
            (Some(reg), None) => Some(reg),
            (Some(reg), Some(res)) if reg > res => Some(reg),
            _ => last_seen_at,
        };
        if let Some(ts) = known {
            if came_back.is_none_or(|cur| ts < cur) {
                came_back = Some(ts);
            }
        }
    }
    came_back
}

pub(crate) fn fold_twin_triage(
    kept: &ExceptionCopyTriage,
    twin: &ExceptionCopyTriage,
) -> ExceptionTriage {
    let copies = [kept, twin];
    let resolved: Vec<&ExceptionCopyTriage> = copies
        .iter()
        .copied()
        .filter(|c| c.triage.is_resolved)
        .collect();

    if resolved.is_empty() {
        let mut out = kept.triage.clone();
        out.regressed_at = latest_dt(kept.triage.regressed_at, twin.triage.regressed_at);
        return out;
    }

    let mut last_resolved = resolved[0];
    for candidate in resolved.iter().skip(1).copied() {
        let cand_time = resolved_time_of(candidate);
        let last_time = resolved_time_of(last_resolved);
        let is_newer = match (cand_time, last_time) {
            (Some(c), Some(l)) => c > l,
            (Some(_), None) => true,
            _ => false,
        };
        if is_newer {
            last_resolved = candidate;
        }
    }

    let reopened_by: Vec<ReopenTimestamps> = copies
        .iter()
        .filter(|c| {
            reopens_resolution(
                last_resolved,
                c.last_seen_at,
                c.last_seen_in_release.as_deref(),
            )
        })
        .map(|c| (c.triage.regressed_at, c.last_seen_at))
        .collect();

    if reopened_by.is_empty() {
        return last_resolved.triage.clone();
    }

    ExceptionTriage {
        is_resolved: false,
        marked_as_resolved_at: None,
        marked_as_resolved_by_user_id: None,
        resolved_in_release_after: None,
        regressed_at: came_back_at(last_resolved, &reopened_by),
    }
}

pub(crate) fn reopened_by_twin(
    survivor: &ExceptionCopyTriage,
    twin_last_seen_at: Option<DateTime<Utc>>,
    twin_last_seen_in_release: Option<&str>,
) -> Option<ExceptionTriage> {
    if !survivor.triage.is_resolved
        || !reopens_resolution(survivor, twin_last_seen_at, twin_last_seen_in_release)
    {
        return None;
    }
    Some(ExceptionTriage {
        is_resolved: false,
        marked_as_resolved_at: None,
        marked_as_resolved_by_user_id: None,
        resolved_in_release_after: None,
        regressed_at: came_back_at(survivor, &[(None, twin_last_seen_at)]),
    })
}

#[derive(Debug, Clone)]
struct Referrer {
    table: String,
    column: String,
}

#[derive(Debug, Clone)]
struct ReferrerUniqueIndex {
    other_columns: Vec<String>,
    is_on_live_rows_only: bool,
    nulls_are_equal: bool,
}

#[derive(Default)]
struct DuplicateMergeCatalog {
    referrers: HashMap<String, Vec<Referrer>>,
    unique_indexes: HashMap<String, Vec<ReferrerUniqueIndex>>,
    has_id_column: HashMap<String, bool>,
    columns_of_tables: HashMap<String, HashSet<String>>,
    is_telemetry_exception: HashMap<String, bool>,
    twins_taken_in: HashSet<(String, Uuid)>,
}

impl DuplicateMergeCatalog {
    async fn get_referrers(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<Vec<Referrer>, MigrationAttemptError> {
        if let Some(known) = self.referrers.get(table) {
            return Ok(known.clone());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.conrelid::regclass::text, quote_ident(a.attname) \
               FROM pg_constraint c \
               JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1] \
              WHERE c.contype = 'f' \
                AND c.confrelid = to_regclass($1) \
                AND array_length(c.conkey, 1) = 1 \
              ORDER BY 1, 2",
        )
        .bind(table)
        .fetch_all(&mut **tx)
        .await?;
        let out: Vec<Referrer> = rows
            .into_iter()
            .map(|(t, col)| Referrer {
                table: t,
                column: col,
            })
            .collect();
        self.referrers.insert(table.to_string(), out.clone());
        Ok(out)
    }

    async fn get_columns_without_fk(
        tx: &mut Transaction<'_, Postgres>,
        entries: &[(&str, &str)],
    ) -> Result<Vec<Referrer>, MigrationAttemptError> {
        let mut out = Vec::new();
        for &(table, col) in entries {
            let quoted = format!("\"{table}\"");
            let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT to_regclass($1)::text, \
                        (SELECT quote_ident(a.attname) \
                           FROM pg_attribute a \
                          WHERE a.attrelid = to_regclass($1) \
                            AND a.attname = $2 \
                            AND NOT a.attisdropped)",
            )
            .bind(&quoted)
            .bind(col)
            .fetch_optional(&mut **tx)
            .await?;
            if let Some((Some(t), Some(c))) = row {
                out.push(Referrer {
                    table: t,
                    column: c,
                });
            }
        }
        Ok(out)
    }

    async fn get_unique_indexes(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        referrer: &Referrer,
    ) -> Result<Vec<ReferrerUniqueIndex>, MigrationAttemptError> {
        let key = format!("{}.{}", referrer.table, referrer.column);
        if let Some(known) = self.unique_indexes.get(&key) {
            return Ok(known.clone());
        }
        let rows: Vec<UniqueIndexRow> = sqlx::query_as(
            "SELECT i.indexrelid::regclass::text, \
                    ARRAY( \
                      SELECT quote_ident(a.attname) \
                        FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position) \
                        JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
                       ORDER BY k.position \
                    ), \
                    i.indexprs IS NOT NULL, \
                    pg_get_expr(i.indpred, i.indrelid), \
                    COALESCE((to_jsonb(i) ->> 'indnullsnotdistinct')::boolean, false) \
               FROM pg_index i \
              WHERE i.indrelid = to_regclass($1) AND i.indisunique",
        )
        .bind(&referrer.table)
        .fetch_all(&mut **tx)
        .await?;

        let mut indexes = Vec::new();
        for (name, cols, has_exprs, predicate, nulls_are_equal) in rows {
            if !cols.iter().any(|c| c == &referrer.column) {
                continue;
            }
            if has_exprs
                || predicate
                    .as_deref()
                    .is_some_and(|p| p != LIVE_ROWS_ONLY_PREDICATE)
            {
                return Err(MigrationAttemptError {
                    error: PgError::MigrationStatement {
                        migration: "MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000"
                            .to_string(),
                        statement: format!("{}.{}", referrer.table, referrer.column),
                        reason: format!(
                            "DuplicateRowMerge cannot interpret unique index {name} (expression or predicate {predicate:?})"
                        ),
                    },
                    is_lock_contention: false,
                });
            }
            indexes.push(ReferrerUniqueIndex {
                other_columns: cols.into_iter().filter(|c| c != &referrer.column).collect(),
                is_on_live_rows_only: predicate.as_deref() == Some(LIVE_ROWS_ONLY_PREDICATE),
                nulls_are_equal,
            });
        }
        self.unique_indexes.insert(key, indexes.clone());
        Ok(indexes)
    }

    async fn has_id_column(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<bool, MigrationAttemptError> {
        if let Some(&known) = self.has_id_column.get(table) {
            return Ok(known);
        }
        let has_id: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM pg_attribute a \
                WHERE a.attrelid = to_regclass($1) \
                  AND a.attname = '_id' \
                  AND NOT a.attisdropped \
             )",
        )
        .bind(table)
        .fetch_one(&mut **tx)
        .await?;
        self.has_id_column.insert(table.to_string(), has_id);
        Ok(has_id)
    }

    async fn get_columns(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<HashSet<String>, MigrationAttemptError> {
        if let Some(known) = self.columns_of_tables.get(table) {
            return Ok(known.clone());
        }
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT a.attname::text \
               FROM pg_attribute a \
              WHERE a.attrelid = to_regclass($1) \
                AND a.attnum > 0 \
                AND NOT a.attisdropped",
        )
        .bind(table)
        .fetch_all(&mut **tx)
        .await?;
        let set: HashSet<String> = names.into_iter().collect();
        self.columns_of_tables
            .insert(table.to_string(), set.clone());
        Ok(set)
    }

    async fn is_telemetry_exception_table(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<bool, MigrationAttemptError> {
        if let Some(&known) = self.is_telemetry_exception.get(table) {
            return Ok(known);
        }
        let name: Option<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class c WHERE c.oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_optional(&mut **tx)
        .await?;
        let is_exc = name.as_deref() == Some("TelemetryException");
        self.is_telemetry_exception
            .insert(table.to_string(), is_exc);
        Ok(is_exc)
    }
}

struct TakeOverColumnsSpec<'a> {
    table: &'a str,
    kept_id: Uuid,
    member_ids: &'a [Uuid],
    latest_of: &'a [&'a str],
    kept_or_first_of: &'a [&'a str],
    taken_together: &'a [ColumnsTakenTogetherSpec],
    latest_by: &'a str,
}

async fn take_over_columns(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    spec: &TakeOverColumnsSpec<'_>,
) -> Result<(), MigrationAttemptError> {
    let table = spec.table;
    let kept_id = spec.kept_id;
    let member_ids = spec.member_ids;
    let latest_by = spec.latest_by;
    let seen_last_first = format!(
        r#"ORDER BY member."{latest_by}" DESC NULLS LAST, member."createdAt" ASC, member."_id" ASC"#
    );

    for together in spec.taken_together {
        if together.columns.is_empty() {
            continue;
        }
        let set_clause = together
            .columns
            .iter()
            .map(|c| format!(r#""{c}" = source."{c}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {table} kept \
                SET {set_clause} \
               FROM ( \
                 SELECT member.* FROM {table} member \
                  WHERE member.\"_id\" = ANY($2::uuid[]) AND ({where_sql}) \
                  {seen_last_first} \
                  LIMIT 1 \
               ) source \
              WHERE kept.\"_id\" = $1 \
                AND NOT EXISTS ( \
                  SELECT 1 FROM {table} member \
                   WHERE member.\"_id\" = $1 AND ({where_sql}) \
                )",
            where_sql = together.where_sql,
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(kept_id)
            .bind(member_ids)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    }

    let mut assignments = Vec::new();
    for &col in spec.latest_of {
        let newest = format!(
            r#"(SELECT member."{col}" FROM {table} member WHERE member."_id" = ANY($2::uuid[]) AND member."{col}" IS NOT NULL {seen_last_first} LIMIT 1)"#
        );
        assignments.push(format!(r#""{col}" = COALESCE({newest}, kept."{col}")"#));
    }
    for &col in spec.kept_or_first_of {
        let newest = format!(
            r#"(SELECT member."{col}" FROM {table} member WHERE member."_id" = ANY($2::uuid[]) AND member."{col}" IS NOT NULL {seen_last_first} LIMIT 1)"#
        );
        assignments.push(format!(r#""{col}" = COALESCE(kept."{col}", {newest})"#));
    }

    if assignments.is_empty() {
        return Ok(());
    }

    let sql = format!(
        "UPDATE {table} kept SET {} WHERE kept.\"_id\" = $1",
        assignments.join(", ")
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(kept_id)
        .bind(member_ids)
        .execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

async fn write_exception_triage(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    columns: &HashSet<String>,
    exception_id: Uuid,
    triage: &ExceptionTriage,
) -> Result<(), MigrationAttemptError> {
    let mut set_parts = Vec::new();
    let mut param_idx = 0usize;
    let has_resolved = columns.contains("isResolved");
    let has_resolved_at = columns.contains("markedAsResolvedAt");
    let has_resolved_by = columns.contains("markedAsResolvedByUserId");
    let has_release_after = columns.contains("resolvedInReleaseAfter");
    let has_regressed = columns.contains("regressedAt");

    if has_resolved {
        param_idx += 1;
        set_parts.push(format!(r#""isResolved" = ${param_idx}::boolean"#));
    }
    if has_resolved_at {
        param_idx += 1;
        set_parts.push(format!(
            r#""markedAsResolvedAt" = ${param_idx}::timestamptz"#
        ));
    }
    if has_resolved_by {
        param_idx += 1;
        set_parts.push(format!(
            r#""markedAsResolvedByUserId" = ${param_idx}::uuid"#
        ));
    }
    if has_release_after {
        param_idx += 1;
        set_parts.push(format!(r#""resolvedInReleaseAfter" = ${param_idx}::text"#));
    }
    if has_regressed {
        param_idx += 1;
        set_parts.push(format!(r#""regressedAt" = ${param_idx}::timestamptz"#));
    }
    if set_parts.is_empty() {
        return Ok(());
    }
    param_idx += 1;
    let sql = format!(
        r#"UPDATE {table} SET {}, "updatedAt" = now() WHERE "_id" = ${param_idx}::uuid"#,
        set_parts.join(", ")
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    if has_resolved {
        q = q.bind(triage.is_resolved);
    }
    if has_resolved_at {
        q = q.bind(triage.marked_as_resolved_at);
    }
    if has_resolved_by {
        q = q.bind(triage.marked_as_resolved_by_user_id);
    }
    if has_release_after {
        q = q.bind(triage.resolved_in_release_after.as_deref());
    }
    if has_regressed {
        q = q.bind(triage.regressed_at);
    }
    q = q.bind(exception_id);
    q.execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

async fn apply_exception_take_in(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    exception_id: Uuid,
    taken: &ExceptionTakeIn,
) -> Result<(), MigrationAttemptError> {
    let sql = format!(
        r#"UPDATE {table} SET
              "occuranceCount" = COALESCE("occuranceCount", 0) + $1,
              "firstSeenInRelease" = CASE
                WHEN $2::text <> '' AND ("firstSeenAt" IS NULL OR $3::timestamptz < "firstSeenAt") THEN $2::text
                ELSE "firstSeenInRelease" END,
              "lastSeenInRelease" = CASE
                WHEN $4::text <> '' AND ("lastSeenAt" IS NULL OR $5::timestamptz > "lastSeenAt") THEN $4::text
                ELSE "lastSeenInRelease" END,
              "firstSeenAt" = LEAST("firstSeenAt", $3::timestamptz),
              "lastSeenAt" = GREATEST("lastSeenAt", $5::timestamptz),
              "unhandled" = COALESCE("unhandled", false) OR $6::boolean,
              "updatedAt" = now()
            WHERE "_id" = $7"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(taken.occurance_count)
        .bind(&taken.first_seen_in_release)
        .bind(taken.first_seen_at)
        .bind(&taken.last_seen_in_release)
        .bind(taken.last_seen_at)
        .bind(taken.unhandled)
        .bind(exception_id)
        .execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

async fn take_in_exception_twin(
    catalog: &mut DuplicateMergeCatalog,
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    twin_id: Uuid,
    kept_id: Uuid,
) -> Result<(), MigrationAttemptError> {
    if !catalog.twins_taken_in.insert((table.to_string(), twin_id)) {
        return Ok(());
    }
    let columns = catalog.get_columns(tx, table).await?;

    if columns.contains("lastSeenAt") && columns.contains("createdAt") {
        let kept_or_first: Vec<&str> = EXCEPTION_KEPT_OR_FIRST_OF
            .iter()
            .copied()
            .filter(|c| columns.contains(*c))
            .collect();
        let taken_together: Vec<ColumnsTakenTogetherSpec> = EXCEPTION_TAKEN_TOGETHER
            .iter()
            .copied()
            .filter(|t| t.columns.iter().all(|c| columns.contains(*c)))
            .collect();
        take_over_columns(
            tx,
            migration,
            &TakeOverColumnsSpec {
                table,
                kept_id,
                member_ids: &[kept_id, twin_id],
                latest_of: &[],
                kept_or_first_of: &kept_or_first,
                taken_together: &taken_together,
                latest_by: "lastSeenAt",
            },
        )
        .await?;
    }

    let col_expr = |name: &str, expr: &str, empty: &str| -> String {
        if columns.contains(name) {
            expr.to_string()
        } else {
            format!(r#"{empty} AS "{name}""#)
        }
    };
    let has_merges = columns.contains("mergedIntoTelemetryExceptionId");
    let select_list = [
        r#""_id" AS "id""#.to_string(),
        r#"COALESCE("occuranceCount", 0)::int AS "occuranceCount""#.to_string(),
        col_expr("firstSeenAt", r#""firstSeenAt""#, "NULL::timestamptz"),
        col_expr("lastSeenAt", r#""lastSeenAt""#, "NULL::timestamptz"),
        col_expr(
            "firstSeenInRelease",
            r#""firstSeenInRelease""#,
            "NULL::text",
        ),
        col_expr("lastSeenInRelease", r#""lastSeenInRelease""#, "NULL::text"),
        col_expr(
            "unhandled",
            r#"COALESCE("unhandled", false) AS "unhandled""#,
            "false",
        ),
        col_expr(
            "isResolved",
            r#"COALESCE("isResolved", false) AS "isResolved""#,
            "false",
        ),
        col_expr(
            "markedAsResolvedAt",
            r#""markedAsResolvedAt""#,
            "NULL::timestamptz",
        ),
        col_expr(
            "markedAsResolvedByUserId",
            r#""markedAsResolvedByUserId""#,
            "NULL::uuid",
        ),
        col_expr(
            "resolvedInReleaseAfter",
            r#""resolvedInReleaseAfter""#,
            "NULL::text",
        ),
        col_expr("regressedAt", r#""regressedAt""#, "NULL::timestamptz"),
        col_expr("errorClass", r#""errorClass""#, "NULL::text"),
        col_expr("errorClassSource", r#""errorClassSource""#, "NULL::text"),
        if has_merges {
            r#""mergedIntoTelemetryExceptionId" AS "mergedIntoId""#.to_string()
        } else {
            r#"NULL::uuid AS "mergedIntoId""#.to_string()
        },
    ]
    .join(", ");

    let lock_sql = if has_merges {
        format!(
            r#"SELECT {select_list} FROM {table}
                WHERE "_id" = ANY($1::uuid[])
                   OR "_id" IN (SELECT "mergedIntoTelemetryExceptionId" FROM {table} WHERE "_id" = ANY($1::uuid[]))
                   OR "mergedIntoTelemetryExceptionId" = $2::uuid
                ORDER BY "projectId", "primaryEntityId", "fingerprint"
                FOR UPDATE"#
        )
    } else {
        format!(
            r#"SELECT {select_list} FROM {table}
                WHERE "_id" = ANY($1::uuid[])
                ORDER BY "projectId", "primaryEntityId", "fingerprint"
                FOR UPDATE"#
        )
    };
    let pair_ids = [kept_id, twin_id];
    let pg_rows = if has_merges {
        sqlx::query(sqlx::AssertSqlSafe(lock_sql.as_str()))
            .bind(&pair_ids[..])
            .bind(twin_id)
            .fetch_all(&mut **tx)
            .await
    } else {
        sqlx::query(sqlx::AssertSqlSafe(lock_sql.as_str()))
            .bind(&pair_ids[..])
            .fetch_all(&mut **tx)
            .await
    }
    .map_err(|err| MigrationAttemptError::of_statement(migration, &lock_sql, err))?;

    let mut rows = Vec::with_capacity(pg_rows.len());
    for row in pg_rows {
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let last_seen_in_release: Option<String> = row.try_get("lastSeenInRelease")?;
        rows.push(ExceptionRow {
            id: row.try_get("id")?,
            counts: ExceptionCounts {
                occurance_count: row.try_get("occuranceCount")?,
                first_seen_at: row.try_get("firstSeenAt")?,
                last_seen_at,
                first_seen_in_release: row.try_get("firstSeenInRelease")?,
                last_seen_in_release: last_seen_in_release.clone(),
                unhandled: row.try_get("unhandled")?,
            },
            copy_triage: ExceptionCopyTriage {
                triage: ExceptionTriage {
                    is_resolved: row.try_get("isResolved")?,
                    marked_as_resolved_at: row.try_get("markedAsResolvedAt")?,
                    marked_as_resolved_by_user_id: row.try_get("markedAsResolvedByUserId")?,
                    resolved_in_release_after: row.try_get("resolvedInReleaseAfter")?,
                    regressed_at: row.try_get("regressedAt")?,
                },
                last_seen_at,
                last_seen_in_release,
            },
            error_class: ExceptionErrorClass {
                error_class: row.try_get("errorClass")?,
                error_class_source: row.try_get("errorClassSource")?,
            },
            merged_into_id: row.try_get("mergedIntoId")?,
        });
    }

    let Some(kept) = rows.iter().find(|r| r.id == kept_id).cloned() else {
        return Ok(());
    };
    let Some(dropped) = rows.iter().find(|r| r.id == twin_id).cloned() else {
        return Ok(());
    };

    let kept_was_merged_into_twin = has_merges && kept.merged_into_id == Some(dropped.id);
    let survivor = if has_merges && !kept_was_merged_into_twin {
        kept.merged_into_id
            .and_then(|sid| rows.iter().find(|r| r.id == sid).cloned())
    } else {
        None
    };
    let twin_survivor = if has_merges {
        dropped
            .merged_into_id
            .and_then(|sid| rows.iter().find(|r| r.id == sid).cloned())
    } else {
        None
    };
    let members: Vec<&ExceptionRow> = if has_merges {
        rows.iter()
            .filter(|r| r.merged_into_id == Some(dropped.id) && r.id != kept.id)
            .collect()
    } else {
        Vec::new()
    };

    let members_count: i32 = members
        .iter()
        .fold(0_i32, |acc, r| acc.saturating_add(r.counts.occurance_count));
    let own_count = dropped
        .counts
        .occurance_count
        .saturating_sub(members_count)
        .saturating_sub(if kept_was_merged_into_twin {
            kept.counts.occurance_count
        } else {
            0
        })
        .max(0);
    let group_count = own_count.saturating_add(members_count);

    if kept_was_merged_into_twin {
        let mut extra = String::new();
        if columns.contains("mergedAt") {
            extra.push_str(r#", "mergedAt" = NULL"#);
        }
        if columns.contains("mergedByUserId") {
            extra.push_str(r#", "mergedByUserId" = NULL"#);
        }
        let sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = NULL{extra}, "updatedAt" = now() WHERE "_id" = $1::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(kept.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    }

    if dropped.merged_into_id.is_some() {
        if let Some(ref ts) = twin_survivor {
            let take_back_sql = format!(
                r#"UPDATE {table} SET "occuranceCount" = GREATEST(0, COALESCE("occuranceCount", 0) - $1), "updatedAt" = now() WHERE "_id" = $2"#
            );
            sqlx::query(sqlx::AssertSqlSafe(take_back_sql.as_str()))
                .bind(dropped.counts.occurance_count.max(0))
                .bind(ts.id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, &take_back_sql, err)
                })?;
        }
        let clear_sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = NULL, "updatedAt" = now() WHERE "_id" = $1::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(clear_sql.as_str()))
            .bind(dropped.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &clear_sql, err))?;
    }

    let kept_take = take_in(
        &ExceptionTakeIn::default(),
        &dropped.counts,
        if survivor.is_some() {
            own_count
        } else {
            group_count
        },
    );
    apply_exception_take_in(tx, migration, table, kept.id, &kept_take).await?;

    if let Some(ref surv) = survivor {
        let surv_take = take_in(&ExceptionTakeIn::default(), &dropped.counts, group_count);
        apply_exception_take_in(tx, migration, table, surv.id, &surv_take).await?;
    }

    if !members.is_empty() {
        let target_id = survivor.as_ref().map(|s| s.id).unwrap_or(kept.id);
        let reparent_sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = $1::uuid, "updatedAt" = now() WHERE "mergedIntoTelemetryExceptionId" = $2::uuid AND "_id" <> $3::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(reparent_sql.as_str()))
            .bind(target_id)
            .bind(dropped.id)
            .bind(kept.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &reparent_sql, err))?;
    }

    let kept_triage = fold_twin_triage(&kept.copy_triage, &dropped.copy_triage);
    if kept_triage != kept.copy_triage.triage {
        write_exception_triage(tx, migration, table, &columns, kept.id, &kept_triage).await?;
    }

    if let Some(ref surv) = survivor {
        if let Some(surv_triage) = reopened_by_twin(
            &surv.copy_triage,
            dropped.copy_triage.last_seen_at,
            dropped.copy_triage.last_seen_in_release.as_deref(),
        ) {
            write_exception_triage(tx, migration, table, &columns, surv.id, &surv_triage).await?;
        }
    }

    let folded_class = fold_twin_error_class(&kept.error_class, &dropped.error_class);
    if columns.contains("errorClass")
        && columns.contains("errorClassSource")
        && folded_class != kept.error_class
    {
        let cls_sql = format!(
            r#"UPDATE {table} SET "errorClass" = $1::text, "errorClassSource" = $2::text, "updatedAt" = now() WHERE "_id" = $3::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(cls_sql.as_str()))
            .bind(folded_class.error_class.as_deref())
            .bind(folded_class.error_class_source.as_deref())
            .bind(kept.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &cls_sql, err))?;
    }

    Ok(())
}

enum MoveRefTask {
    RunList {
        referrers: Vec<Referrer>,
        from_id: Uuid,
        to_id: Uuid,
        depth: usize,
    },
    ProcessReferrer {
        referrer: Referrer,
        from_id: Uuid,
        to_id: Uuid,
        depth: usize,
    },
    TakeInAndRecurse {
        table: String,
        is_exc: bool,
        twin_referrers: Vec<Referrer>,
        twin_id: Uuid,
        kept_id: Uuid,
        next_depth: usize,
    },
    DeleteConflicts {
        table: String,
        matches: String,
        from_id: Uuid,
        to_id: Uuid,
    },
    UpdateReferrer {
        referrer: Referrer,
        from_id: Uuid,
        to_id: Uuid,
    },
}

async fn move_references(
    catalog: &mut DuplicateMergeCatalog,
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    referrers: Vec<Referrer>,
    from_id: Uuid,
    to_id: Uuid,
    depth: usize,
) -> Result<(), MigrationAttemptError> {
    let mut stack = vec![MoveRefTask::RunList {
        referrers,
        from_id,
        to_id,
        depth,
    }];

    while let Some(task) = stack.pop() {
        match task {
            MoveRefTask::RunList {
                referrers,
                from_id,
                to_id,
                depth,
            } => {
                for referrer in referrers.into_iter().rev() {
                    stack.push(MoveRefTask::ProcessReferrer {
                        referrer,
                        from_id,
                        to_id,
                        depth,
                    });
                }
            }
            MoveRefTask::ProcessReferrer {
                referrer,
                from_id,
                to_id,
                depth,
            } => {
                let unique_indexes = catalog.get_unique_indexes(tx, &referrer).await?;
                stack.push(MoveRefTask::UpdateReferrer {
                    referrer: referrer.clone(),
                    from_id,
                    to_id,
                });

                let mut index_tasks = Vec::new();
                for index in unique_indexes {
                    let mut conditions: Vec<String> = vec![
                        format!("twin.{} = $1", referrer.column),
                        format!("kept.{} = $2", referrer.column),
                    ];
                    for col in &index.other_columns {
                        if index.nulls_are_equal {
                            conditions.push(format!("kept.{col} IS NOT DISTINCT FROM twin.{col}"));
                        } else {
                            conditions.push(format!("kept.{col} = twin.{col}"));
                        }
                    }
                    if index.is_on_live_rows_only {
                        conditions.push(r#"twin."deletedAt" IS NULL"#.to_string());
                        conditions.push(r#"kept."deletedAt" IS NULL"#.to_string());
                    }
                    let matches = conditions.join(" AND ");

                    let has_id = catalog.has_id_column(tx, &referrer.table).await?;
                    let twin_referrers = if depth + 1 < MAX_TWIN_RECURSION_DEPTH && has_id {
                        catalog.get_referrers(tx, &referrer.table).await?
                    } else {
                        Vec::new()
                    };
                    let is_exc = has_id
                        && catalog
                            .is_telemetry_exception_table(tx, &referrer.table)
                            .await?;

                    let mut sub_tasks = Vec::new();
                    if !twin_referrers.is_empty() || is_exc {
                        let pair_sql = format!(
                            r#"SELECT twin."_id", kept."_id" FROM {t} twin, {t} kept WHERE {matches}"#,
                            t = referrer.table
                        );
                        let pairs: Vec<(Uuid, Uuid)> =
                            sqlx::query_as(sqlx::AssertSqlSafe(pair_sql.as_str()))
                                .bind(from_id)
                                .bind(to_id)
                                .fetch_all(&mut **tx)
                                .await
                                .map_err(|err| {
                                    MigrationAttemptError::of_statement(migration, &pair_sql, err)
                                })?;

                        for (twin_id, kept_id) in pairs {
                            sub_tasks.push(MoveRefTask::TakeInAndRecurse {
                                table: referrer.table.clone(),
                                is_exc,
                                twin_referrers: twin_referrers.clone(),
                                twin_id,
                                kept_id,
                                next_depth: depth + 1,
                            });
                        }
                    }
                    sub_tasks.push(MoveRefTask::DeleteConflicts {
                        table: referrer.table.clone(),
                        matches,
                        from_id,
                        to_id,
                    });
                    index_tasks.push(sub_tasks);
                }

                for sub_tasks in index_tasks.into_iter().rev() {
                    for sub_task in sub_tasks.into_iter().rev() {
                        stack.push(sub_task);
                    }
                }
            }
            MoveRefTask::TakeInAndRecurse {
                table,
                is_exc,
                twin_referrers,
                twin_id,
                kept_id,
                next_depth,
            } => {
                if is_exc {
                    take_in_exception_twin(catalog, tx, migration, &table, twin_id, kept_id)
                        .await?;
                }
                if !twin_referrers.is_empty() {
                    stack.push(MoveRefTask::RunList {
                        referrers: twin_referrers,
                        from_id: twin_id,
                        to_id: kept_id,
                        depth: next_depth,
                    });
                }
            }
            MoveRefTask::DeleteConflicts {
                table,
                matches,
                from_id,
                to_id,
            } => {
                let drop_sql =
                    format!("DELETE FROM {table} twin USING {table} kept WHERE {matches}");
                sqlx::query(sqlx::AssertSqlSafe(drop_sql.as_str()))
                    .bind(from_id)
                    .bind(to_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &drop_sql, err)
                    })?;
            }
            MoveRefTask::UpdateReferrer {
                referrer,
                from_id,
                to_id,
            } => {
                let update_sql = format!(
                    "UPDATE {t} SET {c} = $2 WHERE {c} = $1",
                    t = referrer.table,
                    c = referrer.column
                );
                sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(from_id)
                    .bind(to_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &update_sql, err)
                    })?;
            }
        }
    }
    Ok(())
}

async fn merge_duplicate_host_table(
    conn: &mut PgConnection,
    migration: &str,
    spec: &HostMergeSpec,
) -> Result<(), MigrationAttemptError> {
    let find_sql = format!(
        r#"SELECT "_id", "keptId"
             FROM (
               SELECT "_id", "createdAt",
                      first_value("_id") OVER (
                        PARTITION BY "projectId", LOWER("hostIdentifier")
                        ORDER BY "createdAt" ASC, "_id" ASC
                      ) AS "keptId"
                 FROM "{table}"
                WHERE "deletedAt" IS NULL
             ) grouped
            WHERE "_id" <> "keptId"
            ORDER BY "keptId", "createdAt" ASC, "_id" ASC"#,
        table = spec.table
    );
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(find_sql.as_str()))
        .fetch_all(&mut *conn)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &find_sql, err))?;

    if rows.is_empty() {
        return Ok(());
    }

    let mut groups: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for (dup_id, kept_id) in rows {
        groups.entry(kept_id).or_default().push(dup_id);
    }

    let quoted_table = format!("\"{}\"", spec.table);
    let mut catalog = DuplicateMergeCatalog::default();

    for (kept_id, dup_ids) in groups {
        let mut tx = conn.begin().await?;
        let mut referrers = catalog.get_referrers(&mut tx, &quoted_table).await?;
        referrers.extend(
            DuplicateMergeCatalog::get_columns_without_fk(&mut tx, HOST_ID_COLUMNS_WITHOUT_FK)
                .await?,
        );

        let mut member_ids = Vec::with_capacity(dup_ids.len() + 1);
        member_ids.push(kept_id);
        member_ids.extend_from_slice(&dup_ids);

        take_over_columns(
            &mut tx,
            migration,
            &TakeOverColumnsSpec {
                table: &quoted_table,
                kept_id,
                member_ids: &member_ids,
                latest_of: spec.latest_of,
                kept_or_first_of: HOST_SET_BY_A_PERSON,
                taken_together: HOST_TAKEN_TOGETHER,
                latest_by: "lastSeenAt",
            },
        )
        .await?;

        for &dup_id in &dup_ids {
            move_references(
                &mut catalog,
                &mut tx,
                migration,
                referrers.clone(),
                dup_id,
                kept_id,
                0,
            )
            .await?;
        }

        let delete_sql = format!(r#"DELETE FROM {quoted_table} WHERE "_id" = ANY($1::uuid[])"#);
        sqlx::query(sqlx::AssertSqlSafe(delete_sql.as_str()))
            .bind(&dup_ids)
            .execute(&mut *tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &delete_sql, err))?;

        tx.commit().await?;
    }

    Ok(())
}

pub(crate) async fn merge_duplicate_hosts_and_add_unique_host_identifier(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    for spec in HOST_MERGE_SPECS {
        for attempt in 1..=MAX_DUPLICATE_MERGE_ATTEMPTS {
            merge_duplicate_host_table(conn, migration, spec).await?;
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
                    let is_unique = matches!(
                        &err.error,
                        PgError::MigrationStatement { reason, .. } if reason.contains("23505")
                    );
                    if is_unique && attempt < MAX_DUPLICATE_MERGE_ATTEMPTS {
                        tracing::warn!(
                            table = spec.table,
                            attempt = attempt + 1,
                            max_attempts = MAX_DUPLICATE_MERGE_ATTEMPTS,
                            "duplicate host created while building unique index; merging again"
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

// ============================================================================
// 7. AddSecurityCasePrioritiesAndStatuses1807200000000 — JSON value conversion
// ============================================================================

#[derive(Debug, Clone, Default)]
pub(crate) struct SecurityCaseLegacyValueIds {
    pub priorities: HashMap<String, String>,
    pub statuses: HashMap<String, String>,
}

pub(crate) fn convert_playbook_steps(
    steps: &serde_json::Value,
    ids: &SecurityCaseLegacyValueIds,
) -> (serde_json::Value, bool) {
    let Some(arr) = steps.as_array() else {
        return (steps.clone(), false);
    };
    let mut changed = false;
    let mut out = Vec::with_capacity(arr.len());
    for step in arr {
        let Some(step_obj) = step.as_object() else {
            out.push(step.clone());
            continue;
        };
        let Some(cfg_obj) = step_obj
            .get("config")
            .and_then(serde_json::Value::as_object)
        else {
            out.push(step.clone());
            continue;
        };
        let action = step_obj.get("action").and_then(serde_json::Value::as_str);
        let mut config = cfg_obj.clone();
        let mut step_changed = false;

        if action == Some("Set Case Priority") && config.contains_key("priority") {
            let mapped = config
                .remove("priority")
                .and_then(|v| v.as_str().and_then(|s| ids.priorities.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert("priorityId".to_string(), serde_json::Value::String(id));
            }
            step_changed = true;
        }
        if action == Some("Set Case Status") && config.contains_key("status") {
            let mapped = config
                .remove("status")
                .and_then(|v| v.as_str().and_then(|s| ids.statuses.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert("statusId".to_string(), serde_json::Value::String(id));
            }
            step_changed = true;
        }
        if action == Some("Check Threat Intel") && config.contains_key("raisePriorityTo") {
            let mapped = config
                .remove("raisePriorityTo")
                .and_then(|v| v.as_str().and_then(|s| ids.priorities.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert(
                    "raisePriorityToId".to_string(),
                    serde_json::Value::String(id),
                );
            }
            step_changed = true;
        }

        if step_changed {
            changed = true;
            let mut updated_step = step_obj.clone();
            updated_step.insert("config".to_string(), serde_json::Value::Object(config));
            out.push(serde_json::Value::Object(updated_step));
        } else {
            out.push(step.clone());
        }
    }
    if changed {
        (serde_json::Value::Array(out), true)
    } else {
        (steps.clone(), false)
    }
}

pub(crate) fn convert_notification_rule(
    rule: &serde_json::Value,
    ids: &SecurityCaseLegacyValueIds,
) -> (serde_json::Value, bool) {
    let Some(rule_obj) = rule.as_object() else {
        return (rule.clone(), false);
    };
    let Some(filters) = rule_obj
        .get("filters")
        .and_then(serde_json::Value::as_array)
    else {
        return (rule.clone(), false);
    };
    let mut changed = false;
    let mut out_filters = Vec::with_capacity(filters.len());
    for filter in filters {
        let Some(f_obj) = filter.as_object() else {
            out_filters.push(filter.clone());
            continue;
        };
        let map = match f_obj.get("checkOn").and_then(serde_json::Value::as_str) {
            Some("Security Case Priority") => &ids.priorities,
            Some("Security Case Status") => &ids.statuses,
            _ => {
                out_filters.push(filter.clone());
                continue;
            }
        };
        match f_obj.get("value") {
            Some(serde_json::Value::Array(items)) => {
                changed = true;
                let mapped: Vec<serde_json::Value> = items
                    .iter()
                    .filter_map(|item| item.as_str().and_then(|s| map.get(s)))
                    .map(|id| serde_json::Value::String(id.clone()))
                    .collect();
                let mut updated = f_obj.clone();
                updated.insert("value".to_string(), serde_json::Value::Array(mapped));
                out_filters.push(serde_json::Value::Object(updated));
            }
            Some(serde_json::Value::String(text)) => {
                changed = true;
                let mapped = map.get(text.as_str()).cloned().unwrap_or_default();
                let mut updated = f_obj.clone();
                updated.insert("value".to_string(), serde_json::Value::String(mapped));
                out_filters.push(serde_json::Value::Object(updated));
            }
            _ => out_filters.push(filter.clone()),
        }
    }
    if changed {
        let mut updated = rule_obj.clone();
        updated.insert("filters".to_string(), serde_json::Value::Array(out_filters));
        (serde_json::Value::Object(updated), true)
    } else {
        (rule.clone(), false)
    }
}

pub(crate) fn convert_case_list_view(
    query: Option<&serde_json::Value>,
    sort: Option<&serde_json::Value>,
    ids: &SecurityCaseLegacyValueIds,
) -> (Option<serde_json::Value>, Option<serde_json::Value>, bool) {
    let mut changed = false;
    let mut out_query = query.cloned();
    let mut out_sort = sort.cloned();

    let mappings: [(&str, &str, &HashMap<String, String>); 2] = [
        ("priority", "securityCasePriorityId", &ids.priorities),
        ("status", "securityCaseStatusId", &ids.statuses),
    ];

    if let Some(serde_json::Value::Object(q_obj)) = query {
        let mut next = q_obj.clone();
        for (from, to, map) in &mappings {
            let Some(value) = next.remove(*from) else {
                continue;
            };
            changed = true;
            match value {
                serde_json::Value::String(text) => {
                    if let Some(id) = map.get(&text) {
                        next.insert((*to).to_string(), serde_json::Value::String(id.clone()));
                    }
                }
                serde_json::Value::Object(mut inner) => {
                    if let Some(items) = inner.get("value").and_then(serde_json::Value::as_array) {
                        let mapped: Vec<serde_json::Value> = items
                            .iter()
                            .filter_map(|item| item.as_str().and_then(|s| map.get(s)))
                            .map(|id| serde_json::Value::String(id.clone()))
                            .collect();
                        if !mapped.is_empty() {
                            inner.insert("value".to_string(), serde_json::Value::Array(mapped));
                            next.insert((*to).to_string(), serde_json::Value::Object(inner));
                        }
                    }
                }
                _ => {}
            }
        }
        out_query = Some(serde_json::Value::Object(next));
    }

    if let Some(serde_json::Value::Object(s_obj)) = sort {
        let mut next = s_obj.clone();
        for (from, _, _) in &mappings {
            if next.remove(*from).is_some() {
                changed = true;
            }
        }
        out_sort = Some(serde_json::Value::Object(next));
    }

    (out_query, out_sort, changed)
}

async fn load_project_security_case_ids(
    tx: &mut Transaction<'_, Postgres>,
    cache: &mut HashMap<Uuid, SecurityCaseLegacyValueIds>,
    project_id: Uuid,
) -> Result<SecurityCaseLegacyValueIds, MigrationAttemptError> {
    if let Some(known) = cache.get(&project_id) {
        return Ok(known.clone());
    }

    let mut ids = SecurityCaseLegacyValueIds::default();
    let prio_rows: Vec<(Uuid, bool, bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isCriticalPriority", "isHighPriority", "isMediumPriority",
                  "isLowPriority", "isInformationalPriority"
             FROM "SecurityCasePriority"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    for (id, crit, high, med, low, info) in prio_rows {
        let id_str = id.to_string();
        if crit && !ids.priorities.contains_key("Critical") {
            ids.priorities
                .insert("Critical".to_string(), id_str.clone());
        }
        if high && !ids.priorities.contains_key("High") {
            ids.priorities.insert("High".to_string(), id_str.clone());
        }
        if med && !ids.priorities.contains_key("Medium") {
            ids.priorities.insert("Medium".to_string(), id_str.clone());
        }
        if low && !ids.priorities.contains_key("Low") {
            ids.priorities.insert("Low".to_string(), id_str.clone());
        }
        if info && !ids.priorities.contains_key("Informational") {
            ids.priorities.insert("Informational".to_string(), id_str);
        }
    }

    let status_rows: Vec<(Uuid, bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
             FROM "SecurityCaseStatus"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    for (id, is_new, is_ack, is_cont, is_closed) in status_rows {
        let id_str = id.to_string();
        if is_new && !ids.statuses.contains_key("New") {
            ids.statuses.insert("New".to_string(), id_str.clone());
        }
        if is_ack && !ids.statuses.contains_key("Investigating") {
            ids.statuses
                .insert("Investigating".to_string(), id_str.clone());
        }
        if is_cont && !ids.statuses.contains_key("Contained") {
            ids.statuses.insert("Contained".to_string(), id_str.clone());
        }
        if is_closed && !ids.statuses.contains_key("Closed") {
            ids.statuses.insert("Closed".to_string(), id_str);
        }
    }

    cache.insert(project_id, ids.clone());
    Ok(ids)
}

pub(crate) async fn convert_security_case_value_references(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let mut cache: HashMap<Uuid, SecurityCaseLegacyValueIds> = HashMap::new();

    for table in ["SecurityPlaybook", "SecurityPlaybookRun"] {
        let select_sql = format!(
            r#"SELECT "_id", "projectId", "steps"
                 FROM "{table}"
                WHERE "steps" IS NOT NULL
                  AND ("steps"::text LIKE '%Set Case Priority%'
                    OR "steps"::text LIKE '%Set Case Status%'
                    OR "steps"::text LIKE '%Check Threat Intel%')"#
        );
        let rows: Vec<(Uuid, Uuid, serde_json::Value)> =
            sqlx::query_as(sqlx::AssertSqlSafe(select_sql.as_str()))
                .fetch_all(&mut **tx)
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &select_sql, err))?;

        let update_sql = format!(r#"UPDATE "{table}" SET "steps" = $1::jsonb WHERE "_id" = $2"#);
        for (id, project_id, steps) in rows {
            let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
            let (converted, changed) = convert_playbook_steps(&steps, &ids);
            if changed {
                sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(sqlx::types::Json(&converted))
                    .bind(id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &update_sql, err)
                    })?;
            }
        }
    }

    let rules: Vec<(Uuid, Uuid, serde_json::Value)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "notificationRule"
             FROM "WorkspaceNotificationRule"
            WHERE "eventType" = 'Security Case' AND "notificationRule" IS NOT NULL"#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let update_rule_sql =
        r#"UPDATE "WorkspaceNotificationRule" SET "notificationRule" = $1::jsonb WHERE "_id" = $2"#;
    for (id, project_id, rule) in rules {
        let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
        let (converted, changed) = convert_notification_rule(&rule, &ids);
        if changed {
            sqlx::query(update_rule_sql)
                .bind(sqlx::types::Json(&converted))
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, update_rule_sql, err)
                })?;
        }
    }

    let table_ids = ["security-cases-table"];
    let views: Vec<(
        Uuid,
        Uuid,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
    )> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "query", "sort"
                 FROM "TableView"
                WHERE "tableId" = ANY($1)"#,
    )
    .bind(&table_ids[..])
    .fetch_all(&mut **tx)
    .await?;

    let update_view_sql =
        r#"UPDATE "TableView" SET "query" = $1::jsonb, "sort" = $2::jsonb WHERE "_id" = $3"#;
    for (id, project_id, query, sort) in views {
        let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
        let (new_query, new_sort, changed) =
            convert_case_list_view(query.as_ref(), sort.as_ref(), &ids);
        if changed {
            sqlx::query(update_view_sql)
                .bind(sqlx::types::Json(
                    new_query.unwrap_or(serde_json::Value::Null),
                ))
                .bind(sqlx::types::Json(
                    new_sort.unwrap_or(serde_json::Value::Null),
                ))
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, update_view_sql, err)
                })?;
        }
    }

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
                    let is_unique = matches!(
                        &err.error,
                        PgError::MigrationStatement { reason, .. } if reason.contains("23505")
                    );
                    if is_unique && attempt < MAX_DUPLICATE_MERGE_ATTEMPTS {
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
    use chrono::TimeZone;

    #[test]
    fn custom_field_variable_keys_transliterate_and_dedupe_like_ts() {
        assert_eq!(
            make_custom_field_variable_key_base("Expected Resolution"),
            "expected_resolution"
        );
        assert_eq!(
            make_custom_field_variable_key_base("  Café — Größe (EU) "),
            "cafe_grosse_eu"
        );
        assert_eq!(
            make_custom_field_variable_key_base("Æther Øresund Þór Łódź"),
            "aether_oresund_thor_lodz"
        );
        assert_eq!(make_custom_field_variable_key_base("!!!"), "field");
        assert_eq!(make_custom_field_variable_key_base("影响"), "field");

        let mut taken = HashSet::new();
        let k1 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k1, "impact");
        taken.insert(k1);
        let k2 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k2, "impact_2");
        taken.insert(k2);
        let k3 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k3, "impact_3");

        // Long names trim cleanly with room for _2 without dangling underscore.
        let long_name = format!("{}_end", "a".repeat(62));
        let mut taken_long = HashSet::new();
        let first_long = generate_custom_field_variable_key(&long_name, &taken_long);
        assert!(first_long.len() <= CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
        assert!(!first_long.ends_with('_'));
        taken_long.insert(first_long);
        let second_long = generate_custom_field_variable_key(&long_name, &taken_long);
        assert!(second_long.len() <= CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
        assert!(second_long.ends_with("_2"));
    }

    #[test]
    fn legacy_incident_form_conversion_preserves_order_and_settings() {
        let sev_id = Uuid::nil();
        let tpl_id = Uuid::from_u128(1);
        let cf1 = Uuid::from_u128(10);
        let cf2 = Uuid::from_u128(20);
        let cf3 = Uuid::from_u128(30);
        let form = LegacyIncidentFormInput {
            description_setting: Some("Required".to_string()),
            allow_reporter_to_choose_severity: true,
            incident_severity_id: Some(sev_id),
            incident_template_id: Some(tpl_id),
            custom_field_settings: Some(serde_json::json!({
                "region": "Required",
                "customer": "Optional",
                "hidden_field": "Hidden"
            })),
            is_reporter_details_required: Some(false),
        };
        let custom_fields = vec![
            LegacyIncidentCustomFieldInput {
                id: cf2,
                name: Some("Customer".to_string()),
                description: Some("  Who is affected  ".to_string()),
                variable_key: Some("customer".to_string()),
                sort_order: None,
            },
            LegacyIncidentCustomFieldInput {
                id: cf1,
                name: Some("Region".to_string()),
                description: None,
                variable_key: Some("region".to_string()),
                sort_order: Some(1),
            },
            LegacyIncidentCustomFieldInput {
                id: cf3,
                name: Some("Hidden".to_string()),
                description: None,
                variable_key: Some("hidden_field".to_string()),
                sort_order: Some(0),
            },
        ];

        let mut seq = 0usize;
        let (fields, target_settings) = convert_legacy_incident_form(&form, &custom_fields, || {
            seq += 1;
            format!("f-{seq}")
        });
        let arr = fields.as_array().cloned().unwrap_or_default();
        assert_eq!(arr.len(), 7);
        assert_eq!(arr[0]["targetField"], "title");
        assert_eq!(arr[0]["isRequired"], true);
        assert_eq!(arr[1]["targetField"], "description");
        assert_eq!(arr[1]["isRequired"], true);
        assert_eq!(arr[2]["targetField"], "incidentSeverityId");
        assert_eq!(arr[2]["isRequired"], false);
        assert_eq!(arr[3]["label"], "Region");
        assert_eq!(arr[3]["isRequired"], true);
        assert_eq!(arr[4]["label"], "Customer");
        assert_eq!(arr[4]["helpText"], "Who is affected");
        assert_eq!(arr[4]["isRequired"], false);
        assert_eq!(arr[5]["submitterField"], "Name");
        assert_eq!(arr[5]["isRequired"], false);
        assert_eq!(arr[6]["submitterField"], "Email");
        assert_eq!(arr[6]["isRequired"], false);
        assert_eq!(target_settings["incidentSeverityId"], sev_id.to_string());
        assert_eq!(target_settings["incidentTemplateId"], tpl_id.to_string());
    }

    #[test]
    fn security_case_json_converters_rewrite_priorities_and_statuses() {
        let mut ids = SecurityCaseLegacyValueIds::default();
        ids.priorities.insert("High".into(), "p-high".into());
        ids.priorities.insert("Critical".into(), "p-crit".into());
        ids.statuses.insert("Contained".into(), "s-cont".into());

        let steps = serde_json::json!([
            {"action": "Set Case Priority", "config": {"priority": "High"}},
            {"action": "Set Case Status", "config": {"status": "Contained", "verdict": "TruePositive"}},
            {"action": "Check Threat Intel", "config": {"raisePriorityTo": "Critical"}}
        ]);
        let (steps_out, changed) = convert_playbook_steps(&steps, &ids);
        assert!(changed);
        assert_eq!(steps_out[0]["config"]["priorityId"], "p-high");
        assert!(steps_out[0]["config"].get("priority").is_none());
        assert_eq!(steps_out[1]["config"]["statusId"], "s-cont");
        assert_eq!(steps_out[1]["config"]["verdict"], "TruePositive");
        assert_eq!(steps_out[2]["config"]["raisePriorityToId"], "p-crit");

        let rule = serde_json::json!({
            "filters": [
                {"checkOn": "Security Case Priority", "value": ["High", "Unknown"]},
                {"checkOn": "Security Case Status", "value": "Contained"}
            ]
        });
        let (rule_out, rule_changed) = convert_notification_rule(&rule, &ids);
        assert!(rule_changed);
        assert_eq!(
            rule_out["filters"][0]["value"],
            serde_json::json!(["p-high"])
        );
        assert_eq!(rule_out["filters"][1]["value"], "s-cont");

        let query = serde_json::json!({
            "priority": "High",
            "status": {"_type": "Includes", "value": ["Contained", "Nope"]}
        });
        let sort = serde_json::json!({"priority": "ASC", "createdAt": "DESC"});
        let (q_out, s_out, v_changed) = convert_case_list_view(Some(&query), Some(&sort), &ids);
        assert!(v_changed);
        assert_eq!(
            q_out.as_ref().and_then(|v| v.get("securityCasePriorityId")),
            Some(&serde_json::json!("p-high"))
        );
        assert_eq!(
            q_out
                .as_ref()
                .and_then(|v| v.get("securityCaseStatusId"))
                .and_then(|v| v.get("value")),
            Some(&serde_json::json!(["s-cont"]))
        );
        assert_eq!(s_out, Some(serde_json::json!({"createdAt": "DESC"})));
    }

    #[test]
    fn exception_twin_triage_error_class_and_take_in_match_ts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let t1 = Utc
            .with_ymd_and_hms(2026, 1, 1, 10, 0, 0)
            .single()
            .ok_or("t1")?;
        let t2 = Utc
            .with_ymd_and_hms(2026, 1, 1, 11, 0, 0)
            .single()
            .ok_or("t2")?;
        let t3 = Utc
            .with_ymd_and_hms(2026, 1, 1, 12, 0, 0)
            .single()
            .ok_or("t3")?;

        // Stronger error class source wins; kept wins ties.
        let kept_cls = ExceptionErrorClass {
            error_class: Some("timeout".into()),
            error_class_source: Some("ai".into()),
        };
        let twin_cls = ExceptionErrorClass {
            error_class: Some("network".into()),
            error_class_source: Some("manual".into()),
        };
        assert_eq!(fold_twin_error_class(&kept_cls, &twin_cls), twin_cls);
        assert_eq!(fold_twin_error_class(&twin_cls, &kept_cls), twin_cls);

        // Resolved kept copy is reopened when twin was seen after resolution.
        let kept_triage = ExceptionCopyTriage {
            triage: ExceptionTriage {
                is_resolved: true,
                marked_as_resolved_at: Some(t2),
                marked_as_resolved_by_user_id: Some(Uuid::nil()),
                resolved_in_release_after: Some("1.0.0".into()),
                regressed_at: None,
            },
            last_seen_at: Some(t1),
            last_seen_in_release: Some("1.0.0".into()),
        };
        let twin_triage = ExceptionCopyTriage {
            triage: ExceptionTriage {
                is_resolved: false,
                marked_as_resolved_at: None,
                marked_as_resolved_by_user_id: None,
                resolved_in_release_after: None,
                regressed_at: None,
            },
            last_seen_at: Some(t3),
            last_seen_in_release: Some("1.1.0".into()),
        };
        let folded = fold_twin_triage(&kept_triage, &twin_triage);
        assert!(!folded.is_resolved);
        assert_eq!(folded.regressed_at, Some(t3));

        // Same release does NOT reopen a resolve-in-next-release exception.
        let twin_same_rel = ExceptionCopyTriage {
            last_seen_in_release: Some("1.0.0".into()),
            ..twin_triage.clone()
        };
        let stayed = fold_twin_triage(&kept_triage, &twin_same_rel);
        assert!(stayed.is_resolved);
        assert_eq!(stayed.marked_as_resolved_at, Some(t2));

        // take_in merges counts, earliest/latest timestamps & releases, and unhandled flag.
        let taken = take_in(
            &ExceptionTakeIn {
                occurance_count: 5,
                first_seen_at: Some(t2),
                first_seen_in_release: "1.1.0".into(),
                last_seen_at: Some(t2),
                last_seen_in_release: "1.1.0".into(),
                unhandled: false,
            },
            &ExceptionCounts {
                occurance_count: 3,
                first_seen_at: Some(t1),
                last_seen_at: Some(t3),
                first_seen_in_release: Some("1.0.0".into()),
                last_seen_in_release: Some("1.2.0".into()),
                unhandled: true,
            },
            3,
        );
        assert_eq!(taken.occurance_count, 8);
        assert_eq!(taken.first_seen_at, Some(t1));
        assert_eq!(taken.first_seen_in_release, "1.0.0");
        assert_eq!(taken.last_seen_at, Some(t3));
        assert_eq!(taken.last_seen_in_release, "1.2.0");
        assert!(taken.unhandled);
        Ok(())
    }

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
